// /project/* HTTP handlers.
// Handlers must do no I/O (no subprocess calls, no filesystem access).
// All data should come from in-memory caches populated by refresh_* functions.

use hyper::{Body, Request, Response, StatusCode};
use std::collections::HashSet;
use std::thread;
use std::time::{Duration, Instant};

use crate::project::{Project, ProjectKey};
use crate::project_path::ProjectPath;
use crate::projects::Mutation;
use crate::ring::Direction;
use crate::wormhole::QueryParams;
use crate::{config, hammerspoon, projects, util::debug};

/// Return JSON with current and available projects (including tasks)
/// Includes cached JIRA/PR status for tasks
/// If active=true, only returns projects with tmux windows
pub fn list_projects(active_only: bool, tasks_only: bool, with_editor: bool) -> Response<Body> {
    let mut open_projects = if active_only {
        let window_names = config::terminal().window_names();
        projects::lock()
            .open()
            .into_iter()
            .filter(|p| p.is_active(&window_names))
            .collect()
    } else {
        projects::lock().open()
    };
    if tasks_only {
        open_projects.retain(|p| p.is_task());
    }
    if with_editor {
        let editor_projects = crate::messages::lock().projects_with_role("editor");
        open_projects.retain(|p| editor_projects.contains(&p.store_key().to_string()));
    }

    let current: Vec<_> = open_projects
        .into_iter()
        .map(|project| {
            let mut obj = serde_json::json!({
                "project_key": project.store_key().to_string()
            });
            let path = project
                .worktree_path()
                .unwrap_or_else(|| project.repo_path.clone());
            obj["path"] = serde_json::json!(path);
            if !project.kv.is_empty() {
                obj["kv"] = serde_json::json!(project.kv);
            }
            if let Some(ref jira) = project.cached.jira {
                obj["jira"] = serde_json::json!(jira);
            }
            if let Some(ref pr) = project.cached.pr {
                obj["pr"] = serde_json::json!(pr);
            }
            obj
        })
        .collect();

    let mut available: Vec<String> = config::available_projects()
        .keys()
        .map(|name| name.to_string())
        .collect();
    available.extend(
        projects::lock()
            .closed_tasks()
            .into_iter()
            .map(|p| p.store_key().to_string()),
    );
    available.sort();

    let json = serde_json::json!({
        "current": current,
        "available": available,
    });

    Response::builder()
        .header("Content-Type", "application/json")
        .body(Body::from(serde_json::to_string_pretty(&json).unwrap()))
        .unwrap()
}

/// Every project's working tree, for callers that need to attribute an
/// arbitrary path to a project. A task's working tree is its worktree; a base
/// project's is its repo path. The shared repo path is never reported for a
/// task, so a path inside the main checkout maps to the base project.
/// Includes available-but-unopened projects, so attribution covers repos that
/// are not currently in the ring.
pub fn list_worktrees() -> Response<Body> {
    let mut output: Vec<serde_json::Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    {
        let store = projects::lock();
        for project in store.all() {
            let store_key = project.store_key();
            let key = store_key.to_string();
            seen.insert(key.clone());
            output.push(serde_json::json!({
                "project_key": key,
                "repo": project.repo_name.as_str(),
                "branch": project.branch.as_ref().map(|b| b.as_str()),
                "working_tree": project.working_tree(),
                "repo_path": project.repo_path,
                "visited_at": store.visited_at(&store_key),
            }));
        }
    }

    for (name, path) in config::available_projects() {
        if seen.contains(name.as_str()) {
            continue;
        }
        output.push(serde_json::json!({
            "project_key": name.as_str(),
            "repo": name.as_str(),
            "branch": serde_json::Value::Null,
            "working_tree": path,
            "repo_path": path,
            "visited_at": serde_json::Value::Null,
        }));
    }

    Response::builder()
        .header("Content-Type", "application/json")
        .body(Body::from(serde_json::to_string_pretty(&output).unwrap()))
        .unwrap()
}

pub fn debug_projects() -> Response<Body> {
    let projects = projects::lock();

    let output: Vec<serde_json::Value> = projects
        .all()
        .iter()
        .enumerate()
        .map(|(i, project)| {
            serde_json::json!({
                "index": i,
                "project_key": project.store_key().to_string(),
                "path": project.repo_path.display().to_string(),
            })
        })
        .collect();

    Response::builder()
        .header("Content-Type", "application/json")
        .body(Body::from(serde_json::to_string_pretty(&output).unwrap()))
        .unwrap()
}

/// The projects lock is not held while closing windows or removing the
/// worktree, since those can be slow and every other request needs the lock.
/// A task whose worktree could not be removed stays in the store.
fn close_project(name: &str, remove: bool) -> Result<(), String> {
    let p =
        resolve(&projects::lock(), name).ok_or_else(|| format!("Project '{}' not found", name))?;
    config::terminal().close(&p);
    config::editor().close(&p);
    if remove && p.is_task() {
        crate::serve_web::manager().stop(&p.store_key().to_string());
        if let Some(worktree_path) = p.worktree_path() {
            crate::git::remove_worktree(&p.repo_path, &worktree_path)
                .map_err(|e| format!("Failed to remove worktree of {}: {}", name, e))?;
        }
        crate::kv::delete_kv_file(&p);
    }
    let mut projects = projects::lock();
    if remove {
        projects.remove(&p.store_key());
    } else if p.is_task() {
        projects.remove_from_ring(&p.store_key());
    }
    projects.print();
    Ok(())
}

/// Close every project in `keys`, going on past failures, and return the
/// failures.
fn close_projects(keys: &[String], remove: bool) -> Result<(), String> {
    let successor = rotate_past_current_if_closing(keys);
    let mut errors = Vec::new();
    for key in keys {
        if let Err(e) = close_project(key, remove) {
            errors.push(e);
        }
        thread::sleep(Duration::from_millis(200));
    }
    if let Some(project_path) = successor {
        project_path.open_with_options(Mutation::None, None);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// Run `close` off the async runtime, since closing does I/O, and respond once
/// it is done: with its failures, if any.
async fn respond_when_closed(
    close: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Response<Body> {
    let result = tokio::task::spawn_blocking(close)
        .await
        .unwrap_or_else(|e| Err(format!("close failed: {}", e)));
    match result {
        Ok(()) => Response::new(Body::from("")),
        Err(e) => Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Body::from(e))
            .unwrap(),
    }
}

/// When the current project is being closed, make the ring's next active
/// project current and return it so that the caller can show it. Otherwise
/// tmux shows its last-selected window, which is in general not the ring's
/// current project, and the switcher highlights the wrong project.
fn rotate_past_current_if_closing(names: &[String]) -> Option<ProjectPath> {
    let (closing, current): (HashSet<String>, _) = {
        let projects = projects::lock();
        (
            names
                .iter()
                .filter_map(|name| resolve(&projects, name))
                .map(|p| p.store_key().to_string())
                .collect(),
            projects.current().map(|p| p.store_key().to_string()),
        )
    };
    if !current.is_some_and(|key| closing.contains(&key)) {
        return None;
    }
    let remaining: HashSet<String> = config::terminal().window_names()
        .into_iter()
        .filter(|w| !closing.contains(w))
        .collect();
    projects::lock()
        .step(Direction::Previous, |key| {
            remaining.contains(&key.to_string())
        })
        .map(|p| p.as_project_path())
}

fn resolve(projects: &projects::Projects, name: &str) -> Option<Project> {
    projects
        .by_key(&ProjectKey::parse(name))
        .or_else(|| projects.by_path(std::path::Path::new(name)))
}

fn close_all_projects(remove: bool) -> Result<(), String> {
    let keys: Vec<_> = {
        let projects = projects::lock();
        let window_names = config::terminal().window_names();
        projects
            .open()
            .into_iter()
            .filter(|p| p.is_active(&window_names))
            .map(|p| p.store_key().to_string())
            .collect()
    };
    close_projects(&keys, remove)
}

/// Refresh all in-memory data from external sources (fs, github)
pub fn refresh_all() {
    // Re-read the active editor from wormhole.toml
    crate::config::reload_editor();

    // Rescan repo remotes (available projects may have changed)
    crate::task::invalidate_github_repo_map();

    // Refresh tasks from filesystem
    projects::refresh_tasks();

    // Reload KV data from disk
    {
        let mut projects = projects::lock();
        crate::kv::load_kv_data(&mut projects);
    }

    // Refresh cached JIRA/PR status for all tasks (parallel via rayon)
    projects::refresh_cache();

    if debug() {
        let projects = projects::lock();
        projects.print();
    }
}

pub fn pin_current() {
    let key = projects::lock().current().map(|p| p.store_key());
    if let Some(key) = key {
        let app = hammerspoon::current_application();
        crate::kv::set_value_sync(&key, "land-in", app.as_str());
        hammerspoon::alert("📌");
        if debug() {
            crate::ps!("Pinned {}: land-in={}", key, app.as_str());
        }
    }
}

pub fn neighbors(active: bool) -> Response<Body> {
    let projects = projects::lock();
    let ring: Vec<serde_json::Value> = if active {
        let window_names = config::terminal().window_names();
        projects
            .all()
            .into_iter()
            .filter(|p| p.is_active(&window_names))
            .map(|p| serde_json::json!({ "project_key": p.store_key().to_string() }))
            .collect()
    } else {
        projects
            .all()
            .iter()
            .map(|p| serde_json::json!({ "project_key": p.store_key().to_string() }))
            .collect()
    };
    let json = serde_json::json!({ "ring": ring });
    Response::new(Body::from(json.to_string()))
}

pub fn shell_env(pwd: Option<&str>) -> Response<Body> {
    let shell_code = pwd
        .map(|pwd| {
            let path = std::path::Path::new(pwd);
            let projects = projects::lock();
            projects
                .by_path(path)
                .map(|p| crate::terminal::shell_env_code(&p))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    Response::new(Body::from(shell_code))
}

pub fn navigate(direction: Direction, params: &QueryParams) {
    let active_keys: Option<HashSet<String>> = params
        .active
        .then(|| config::terminal().window_names().into_iter().collect());
    let is_eligible = |key: &ProjectKey| {
        active_keys
            .as_ref()
            .is_none_or(|a| a.contains(&key.to_string()))
    };
    let project = projects::lock().step(direction, is_eligible);
    if let Some(project_path) = project.map(|p| p.as_project_path()) {
        let land_in = params.land_in.clone();
        thread::spawn(move || project_path.open_with_options(Mutation::None, land_in));
    }
}

/// Focus (or open) the current project's editor — the grid's upper-row cell for
/// the current column. Bound to ctrl+cmd+up in the Hammerspoon switcher.
pub fn focus_current_editor() -> Response<Body> {
    focus_current(crate::wormhole::LandIn::Editor)
}

/// Focus the current project's terminal — the grid's lower-row cell. Bound to
/// ctrl+cmd+down in the Hammerspoon switcher.
pub fn focus_current_terminal() -> Response<Body> {
    focus_current(crate::wormhole::LandIn::TerminalOnly)
}

fn focus_current(land_in: crate::wormhole::LandIn) -> Response<Body> {
    let project_path = projects::lock().current().map(|p| p.as_project_path());
    if let Some(pp) = project_path {
        thread::spawn(move || pp.open_with_options(Mutation::None, Some(land_in)));
    }
    Response::new(Body::from(""))
}

pub async fn close(name: &str, remove: bool) -> Response<Body> {
    let names = [name.trim().to_string()];
    respond_when_closed(move || close_projects(&names, remove)).await
}

pub async fn close_many(req: Request<Body>, remove: bool) -> Response<Body> {
    let body_bytes = match hyper::body::to_bytes(req.into_body()).await {
        Ok(b) => b,
        Err(e) => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::from(format!("Failed to read body: {}", e)))
                .unwrap();
        }
    };
    #[derive(serde::Deserialize)]
    struct CloseManyRequest {
        names: Vec<String>,
    }
    let request: CloseManyRequest = match serde_json::from_slice(&body_bytes) {
        Ok(r) => r,
        Err(e) => {
            return Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::from(format!("Invalid JSON: {}", e)))
                .unwrap();
        }
    };
    let names: Vec<String> = request.names.iter().map(|n| n.trim().to_string()).collect();
    respond_when_closed(move || close_projects(&names, remove)).await
}

pub async fn close_all(remove: bool) -> Response<Body> {
    respond_when_closed(move || close_all_projects(remove)).await
}

pub fn show(name: Option<&str>) -> Response<Body> {
    let info = match name.filter(|s| !s.is_empty()) {
        Some(n) => crate::status::get_info_by_name(n),
        None => crate::status::get_current_info(),
    };
    match info {
        Some(info) => {
            let json = serde_json::to_string_pretty(&info).unwrap_or_default();
            Response::builder()
                .header("Content-Type", "application/json")
                .body(Body::from(json))
                .unwrap()
        }
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("Project not found"))
            .unwrap(),
    }
}

/// Refresh cached JIRA/PR status for a single task, without touching every other task's cache.
pub fn refresh_task_cache(name: &str) -> Response<Body> {
    let key = ProjectKey::parse(name.trim());
    projects::refresh_cache_for_keys(&[key]);
    Response::new(Body::from("OK"))
}

pub fn refresh_project(name: &str) -> Response<Body> {
    let key = ProjectKey::parse(name.trim());
    let mut projects = projects::lock();
    if let Some(project) = projects.get_mut(&key) {
        crate::github::refresh_github_info(project);
        let json = serde_json::json!({
            "project_key": project.store_key().to_string(),
            "github_pr": project.cached.github_pr,
            "github_repo": project.cached.github_repo,
        });
        Response::builder()
            .header("Content-Type", "application/json")
            .body(Body::from(serde_json::to_string_pretty(&json).unwrap()))
            .unwrap()
    } else {
        Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from(format!("Project '{}' not found", key)))
            .unwrap()
    }
}

pub fn create_task(
    name_or_branch: &str,
    home_project: Option<&str>,
    base: Option<&str>,
) -> Response<Body> {
    let name_or_branch = name_or_branch.trim();
    let (repo, branch) = match home_project {
        Some(r) => (r.to_string(), name_or_branch.to_string()),
        None => match resolve_project_key(name_or_branch) {
            Ok(key) => match key.as_task() {
                Some((r, b)) => (r.to_string(), b.to_string()),
                None => {
                    return Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .body(Body::from(
                            "Expected repo:branch (or :branch with default project), or pass home-project query param",
                        ))
                        .unwrap();
                }
            },
            Err(e) => {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body(Body::from(e))
                    .unwrap();
            }
        },
    };
    match crate::task::create_task_with_base(&repo, &branch, base) {
        Ok(task) => {
            let json = serde_json::json!({
                "project_key": task.store_key().to_string(),
                "repo": task.repo_name.as_str(),
                "branch": task.branch.as_ref().map(|b| b.as_str()),
                "path": task.working_tree(),
            });
            Response::builder()
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string_pretty(&json).unwrap()))
                .unwrap()
        }
        Err(e) => Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from(e))
            .unwrap(),
    }
}

pub fn switch(name_or_path: &str, params: &QueryParams, sync: bool) -> Response<Body> {
    let name_or_path = name_or_path.trim().to_string();
    let repo = params.home_project.clone();
    let branch = params.branch.clone();
    let land_in = params.land_in.clone();

    let do_switch = move || -> Result<(), String> {
        if let (Some(repo), Some(branch)) = (repo.as_ref(), branch.as_ref()) {
            return crate::task::open_task(repo, branch, land_in);
        }
        open_project(&name_or_path, land_in)
    };

    if sync {
        match do_switch() {
            Ok(()) => Response::new(Body::from("ok")),
            Err(e) => Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .body(Body::from(e))
                .unwrap(),
        }
    } else {
        thread::spawn(move || {
            if let Err(e) = do_switch() {
                crate::util::error(&e);
            }
        });
        Response::builder()
            .header("Content-Type", "text/html")
            .body(Body::from(super::WORMHOLE_RESPONSE_HTML))
            .unwrap()
    }
}

pub fn vscode_url(name: &str) -> Response<Body> {
    let key = ProjectKey::parse(name.trim());
    let result = {
        let projects = projects::lock();
        projects
            .by_key(&key)
            .map(|p| (p.repo_name.to_string(), p.repo_path.clone()))
    };

    match result {
        Some((project_name, project_path)) => {
            match crate::serve_web::manager().get_or_start(&project_name, &project_path) {
                Ok(port) => {
                    let folder_encoded = super::url_encode(&project_path.to_string_lossy());
                    let url = format!("http://localhost:{}/?folder={}", port, folder_encoded);
                    Response::builder()
                        .header("Content-Type", "application/json")
                        .body(Body::from(serde_json::json!({ "url": url }).to_string()))
                        .unwrap()
                }
                Err(e) => Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from(format!("Failed to start VSCode server: {}", e)))
                    .unwrap(),
            }
        }
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from(format!("Project '{}' not found", key)))
            .unwrap(),
    }
}

/// Open a project or task by name, creating the worktree if it is a task that
/// does not exist yet. A project need not already be in the ring: that is the
/// point, since most of them are not.
pub fn open_project(
    name_or_path: &str,
    land_in: Option<crate::wormhole::LandIn>,
) -> Result<(), String> {
    let key = resolve_project_key(name_or_path)?;
    if let Some((repo, branch)) = key.as_task() {
        return crate::task::open_task(repo, branch, land_in);
    }
    let project_path = {
        let mut projects = projects::lock();
        resolve_project(&mut projects, name_or_path)?
    };
    match project_path {
        Some(pp) => {
            pp.project.checked_working_tree()?;
            pp.open_with_options(Mutation::Insert, land_in);
            Ok(())
        }
        None => Err(format!("Project '{}' not found", name_or_path)),
    }
}

fn resolve_project_key(name: &str) -> Result<ProjectKey, String> {
    let key = ProjectKey::parse(name);
    let Some(("", branch)) = key.as_task() else {
        return Ok(key);
    };
    if branch.is_empty() {
        return Err("Branch name cannot be empty".to_string());
    }

    let mut matches = crate::task::tasks_for_branch(branch);
    match matches.len() {
        0 => config::default_project()
            .map(|repo| ProjectKey::task(repo, branch))
            .ok_or_else(|| {
                format!(
                    "No existing task has branch '{branch}' and WORMHOLE_DEFAULT_PROJECT is not set"
                )
            }),
        1 => Ok(matches.pop().unwrap()),
        _ => {
            matches.sort_by_key(|key| key.to_string());
            Err(format!(
                "Task branch '{branch}' is ambiguous; use one of: {}",
                matches
                    .into_iter()
                    .map(|key| key.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    }
}

fn resolve_project(
    projects: &mut projects::Projects,
    name_or_path: &str,
) -> Result<Option<ProjectPath>, String> {
    let key = ProjectKey::parse(name_or_path);
    if let Some(project) = projects.by_key(&key) {
        Ok(Some(project.as_project_path()))
    } else if name_or_path.starts_with('/') {
        let path = std::path::PathBuf::from(name_or_path);
        let root = match crate::git::toplevel(&path) {
            Some(root) => root,
            None => {
                if let Some(project) = projects.by_path(&path) {
                    return Ok(Some(project.as_project_path()));
                }
                return Err(format!("'{}' is not a git repository", path.display()));
            }
        };
        if let Some(project) = projects.by_working_tree(&root) {
            return Ok(Some(project.as_project_path()));
        }
        let name = config::canonical_project_name_avoiding(&root, |n| {
            projects.by_key(&ProjectKey::project(n)).is_some()
        });
        let key = ProjectKey::project(name.as_str());
        projects.add(&root, name)?;
        Ok(projects.by_key(&key).map(|p| p.as_project_path()))
    } else if let Some((name, path)) = config::resolve_project_name(name_or_path) {
        let key = ProjectKey::project(name.as_str());
        if projects.by_key(&key).is_none() {
            projects.add(&path, name)?;
        }
        Ok(projects.by_key(&key).map(|p| p.as_project_path()))
    } else {
        Ok(None)
    }
}

/// Generic long-poll helper: waits until predicate returns true or timeout.
/// Returns true if predicate became true, false if timeout.
/// Pass `None` for timeout to wait indefinitely.
pub async fn poll_until<F>(
    mut predicate: F,
    mut rx: tokio::sync::watch::Receiver<u64>,
    timeout: Option<Duration>,
) -> bool
where
    F: FnMut() -> bool,
{
    if predicate() {
        return true;
    }

    let deadline = timeout.map(|t| Instant::now() + t);

    loop {
        if let Some(dl) = deadline {
            let remaining = dl.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match tokio::time::timeout(remaining, rx.changed()).await {
                Ok(Ok(())) => {
                    if predicate() {
                        return true;
                    }
                }
                _ => return false,
            }
        } else {
            match rx.changed().await {
                Ok(()) => {
                    if predicate() {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
    }
}

/// Long-poll endpoint for current project changes.
pub async fn poll_current(client_current: Option<&str>, timeout_secs: u64) -> Response<Body> {
    let client_current = client_current.map(|s| s.to_string());
    let changed = poll_until(
        || {
            let server_current = projects::lock()
                .current()
                .map(|p| p.store_key().to_string());
            match (&client_current, &server_current) {
                (None, None) => false,
                (Some(c), Some(s)) => c != s,
                _ => true,
            }
        },
        projects::subscribe_to_changes(),
        Some(Duration::from_secs(timeout_secs)),
    )
    .await;

    let server_current = projects::lock()
        .current()
        .map(|p| p.store_key().to_string());
    poll_current_response(server_current, changed, timeout_secs)
}

fn poll_current_response(current: Option<String>, changed: bool, wait: u64) -> Response<Body> {
    let json = serde_json::json!({
        "current": current,
        "changed": changed
    });
    Response::builder()
        .header("Content-Type", "application/json")
        .header("Preference-Applied", format!("wait={}", wait))
        .body(Body::from(json.to_string()))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use tempfile::TempDir;

    fn git_init(path: &Path) {
        std::fs::create_dir_all(path).unwrap();
        let output = Command::new("git")
            .args(["init"])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(output.status.success(), "git init failed in {:?}", path);
    }

    fn canonical(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap()
    }

    /// Run `f` against the project store and remove any projects added during `f`
    /// before returning, keeping tests isolated and keeping assertions outside the lock.
    fn with_clean_projects<T>(f: impl FnOnce(&mut projects::Projects) -> T) -> T {
        let mut projects = projects::lock();
        let before: HashSet<ProjectKey> = projects.keys().into_iter().collect();
        let result = f(&mut projects);
        let added: Vec<ProjectKey> = projects
            .keys()
            .into_iter()
            .filter(|k| !before.contains(k))
            .collect();
        for key in added {
            projects.remove(&key);
        }
        result
    }

    #[test]
    fn nested_git_repo_opens_as_its_own_project_when_parent_is_registered() {
        let temp = TempDir::new().unwrap();
        let parent = temp.path().join("wh-test-parent");
        let nested = parent.join("wh-test-nested");
        git_init(&parent);
        git_init(&nested);

        let resolved = with_clean_projects(|projects| {
            resolve_project(projects, parent.to_str().unwrap()).unwrap();
            resolve_project(projects, nested.to_str().unwrap())
        })
        .unwrap()
        .expect("nested repo should resolve");

        assert_eq!(resolved.project.repo_path, canonical(&nested));
        assert_eq!(resolved.project.repo_name.as_str(), "wh-test-nested");
    }

    #[test]
    fn subdir_of_nested_git_repo_opens_nested_repo_root() {
        let temp = TempDir::new().unwrap();
        let parent = temp.path().join("wh-test-parent");
        let nested = parent.join("wh-test-nested");
        let subdir = nested.join("src").join("sub");
        git_init(&parent);
        git_init(&nested);
        std::fs::create_dir_all(&subdir).unwrap();

        let resolved = with_clean_projects(|projects| {
            resolve_project(projects, parent.to_str().unwrap()).unwrap();
            resolve_project(projects, subdir.to_str().unwrap())
        })
        .unwrap()
        .expect("subdir of nested repo should resolve");

        assert_eq!(resolved.project.repo_path, canonical(&nested));
        assert_eq!(resolved.project.repo_name.as_str(), "wh-test-nested");
    }

    #[test]
    fn subdir_of_unregistered_git_repo_opens_repo_root() {
        let temp = TempDir::new().unwrap();
        let repo = temp.path().join("wh-test-repo");
        let subdir = repo.join("src").join("deep");
        git_init(&repo);
        std::fs::create_dir_all(&subdir).unwrap();

        let resolved =
            with_clean_projects(|projects| resolve_project(projects, subdir.to_str().unwrap()))
                .unwrap()
                .expect("subdir of git repo should resolve");

        assert_eq!(resolved.project.repo_path, canonical(&repo));
        assert_eq!(resolved.project.repo_name.as_str(), "wh-test-repo");
    }

    #[test]
    fn same_basename_as_registered_dynamic_project_disambiguates_instead_of_reusing() {
        let temp = TempDir::new().unwrap();
        let first = temp.path().join("group-a").join("wh-test-clash");
        let second = temp.path().join("group-b").join("wh-test-clash");
        git_init(&first);
        git_init(&second);

        let (first_resolved, second_resolved) = with_clean_projects(|projects| {
            let first_resolved = resolve_project(projects, first.to_str().unwrap())
                .unwrap()
                .unwrap();
            let second_resolved = resolve_project(projects, second.to_str().unwrap())
                .unwrap()
                .unwrap();
            (first_resolved, second_resolved)
        });

        assert_eq!(first_resolved.project.repo_path, canonical(&first));
        assert_eq!(second_resolved.project.repo_path, canonical(&second));
        assert_ne!(
            first_resolved.project.repo_name,
            second_resolved.project.repo_name
        );
    }

    #[test]
    fn plain_subdir_of_registered_repo_resolves_to_that_repo() {
        let temp = TempDir::new().unwrap();
        let repo = temp.path().join("wh-test-plain-parent");
        let subdir = repo.join("src");
        git_init(&repo);
        std::fs::create_dir_all(&subdir).unwrap();

        let resolved = with_clean_projects(|projects| {
            resolve_project(projects, repo.to_str().unwrap()).unwrap();
            resolve_project(projects, subdir.to_str().unwrap())
        })
        .unwrap()
        .expect("subdir of registered repo should resolve");

        assert_eq!(resolved.project.repo_path, canonical(&repo));
    }

    #[test]
    fn non_git_directory_returns_error() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("wh-test-not-a-repo");
        std::fs::create_dir_all(&dir).unwrap();

        let result =
            with_clean_projects(|projects| resolve_project(projects, dir.to_str().unwrap()));

        assert!(result.is_err());
    }
}
