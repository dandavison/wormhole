use std::convert::Infallible;
use std::thread;

use crate::handlers;
use crate::handlers::{batch, dashboard, describe, doctor, jira, messages, project};
use crate::project_path::ProjectPath;
use crate::projects;
use crate::projects::Mutation;
use crate::ps;
use hyper::{header, Body, Method, Request, Response, StatusCode};
use url::form_urlencoded;

#[derive(Clone, Debug)]
pub enum Application {
    Editor,
    Terminal,
}

impl Application {
    pub fn as_str(&self) -> &'static str {
        match self {
            Application::Editor => "editor",
            Application::Terminal => "terminal",
        }
    }
}

/// Where to land when switching projects.
///
/// - `Editor` / `Terminal`: open both editor and terminal, focus the named app
/// - `TerminalOnly`: open terminal only, focus terminal
/// - `Background`: open terminal only, no focus change
#[derive(Clone, Debug, PartialEq)]
pub enum LandIn {
    Editor,
    TerminalOnly,
    Background,
}

impl From<Application> for LandIn {
    fn from(app: Application) -> Self {
        match app {
            Application::Editor => LandIn::Editor,
            Application::Terminal => LandIn::TerminalOnly,
        }
    }
}

pub fn parse_land_in(s: Option<&String>) -> Option<LandIn> {
    s.and_then(|v| match v.as_str() {
        "terminal" | "terminal-only" => Some(LandIn::TerminalOnly),
        "editor" => Some(LandIn::Editor),
        "none" => Some(LandIn::Background),
        _ => None,
    })
}

#[derive(Debug)]
pub struct QueryParams {
    pub land_in: Option<LandIn>,
    pub line: Option<usize>,
    pub home_project: Option<String>,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub sync: bool,
    pub pwd: Option<String>,
    pub active: bool,
    pub current: Option<String>,
    pub completed: Option<usize>,
    pub dry_run: bool,
    pub run: Option<usize>,
    pub offset: Option<u64>,
    pub project: Option<String>,
    pub role: Option<String>,
    pub wait: Option<u64>,
    pub since: Option<String>,
    pub github_ref: Option<String>,
    pub tasks: bool,
    pub with_editor: bool,
    pub remove: bool,
    pub prune: bool,
    pub cmd: Option<String>,
    pub pid: Option<u32>,
    pub cwd: Option<String>,
    pub reuse: Option<String>,
    pub message: Option<String>,
    /// `land-in=github-pr`: go to the file's line in the project's PR on GitHub rather than
    /// opening the file locally.
    pub github_pr: bool,
}

pub async fn service(req: Request<Body>) -> Result<Response<Body>, Infallible> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path = uri.path().to_string();

    if method == Method::OPTIONS {
        return Ok(cors_response(Response::new(Body::from(""))));
    }

    if path == "/favicon.ico" {
        return Ok(Response::new(Body::from("")));
    }

    let params = QueryParams::from_query(uri.query());
    let response = route(req, &method, &path, &params).await;
    ps!(
        "{} {} {} {:?}",
        response.status().as_u16(),
        method,
        uri,
        params
    );
    Ok(response)
}

async fn route(
    req: Request<Body>,
    method: &Method,
    path: &str,
    params: &QueryParams,
) -> Response<Body> {
    match path {
        "/project/current/poll" => {
            let wait = parse_prefer_wait(&req);
            project::poll_current(params.current.as_deref(), wait).await
        }
        "/project/current/editor" => project::focus_current_editor(),
        "/project/current/terminal" => project::focus_current_terminal(),
        "/project/debug" => project::debug_projects(),
        "/project/worktrees" => project::list_worktrees(),
        "/project/describe" => {
            require_post_async(method, || async { describe::describe(req).await }).await
        }
        "/project/list" => project::list_projects(params.active, params.tasks, params.with_editor),
        "/project/neighbors" => project::neighbors(params.active),
        "/project/next" => {
            project::navigate(crate::ring::Direction::Next, params);
            Response::new(Body::from(""))
        }
        "/project/pin" => require_post(method, || {
            thread::spawn(project::pin_current);
            Response::new(Body::from("Pinning current state..."))
        }),
        "/project/previous" => {
            project::navigate(crate::ring::Direction::Previous, params);
            Response::new(Body::from(""))
        }
        "/project/close" => {
            let remove = params.remove;
            require_post_async(
                method,
                || async move { project::close_many(req, remove).await },
            )
            .await
        }
        "/project/refresh" => require_post(method, || {
            project::refresh_all();
            Response::new(Body::from(""))
        }),
        "/project/refresh-tasks" => require_post(method, || {
            projects::refresh_tasks();
            Response::new(Body::from(""))
        }),
        "/project/create-from-review-requests" => require_post(method, || {
            match crate::task::create_review_tasks(params.dry_run) {
                Ok(result) => Response::builder()
                    .header("Content-Type", "application/json")
                    .body(Body::from(serde_json::to_string_pretty(&result).unwrap()))
                    .unwrap(),
                Err(e) => Response::builder()
                    .status(hyper::StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from(e))
                    .unwrap(),
            }
        }),
        "/project/create-from-github-ref" => cors_response(require_post(method, || {
            let ref_str = match params.github_ref {
                Some(ref r) => r.as_str(),
                None => {
                    return Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .body(Body::from("Missing 'ref' query parameter"))
                        .unwrap();
                }
            };
            let github_ref = match crate::github::parse_github_ref(ref_str) {
                Some(r) => r,
                None => {
                    return Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .body(Body::from(format!(
                            "Cannot parse GitHub ref '{}'. Expected: PR/issue URL or owner/repo#N",
                            ref_str
                        )))
                        .unwrap();
                }
            };
            match crate::task::create_github_ref_task(
                &github_ref,
                params.home_project.as_deref(),
                params.dry_run,
            ) {
                Ok(result) => Response::builder()
                    .header("Content-Type", "application/json")
                    .body(Body::from(serde_json::to_string_pretty(&result).unwrap()))
                    .unwrap(),
                Err(e) => Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from(e))
                    .unwrap(),
            }
        })),
        "/doctor/conform" => require_post(method, || doctor::conform(params.dry_run)),
        "/doctor/persisted-data" => doctor::persisted_data(),
        "/doctor/editor-windows" => doctor::list_editor_windows(),
        "/doctor/close-editor-windows" => {
            require_post_async(method, || async { doctor::close_editor_windows(req).await }).await
        }
        "/editor" => Response::new(Body::from(crate::config::editor().name())),
        "/terminal" => Response::new(Body::from(crate::config::terminal().name())),
        "/terminal/toggle" => cors_response(require_post(method, || {
            let next = crate::config::toggle_terminal();
            sync_ring_after_terminal_switch(next);
            Response::builder()
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "terminal": next.name(),
                        "app": next.application_name(),
                    })
                    .to_string(),
                ))
                .unwrap()
        })),
        "/jira/sprint/list" => jira::sprint_list(),
        "/jira/sprint/show" => jira::sprint_show(),
        "/project/show" => project::show(None),
        "/batch" => match *method {
            Method::POST => batch::start_batch(req).await,
            Method::GET => batch::list_batches(),
            _ => method_not_allowed(),
        },
        "/" => dashboard::dashboard(),
        "/favicon.png" => handlers::favicon(),
        "/shell" => project::shell_env(params.pwd.as_deref()),
        "/kv" => crate::kv::list_all_kv_fresh(),
        "/terminal/pane-directories" => Response::new(Body::from(
            crate::config::terminal().visible_pane_directories().join("\n"),
        )),
        "/terminal/focus" => cors_response(require_post(method, || {
            let message = params.message.clone();
            thread::spawn(move || {
                crate::config::terminal().focus();
                if let Some(msg) = message {
                    crate::config::terminal().display_message(&msg);
                }
            });
            Response::builder()
                .header("Content-Type", "application/json")
                .body(Body::from("{}"))
                .unwrap()
        })),
        "/terminal/run" => cors_response(require_post(method, || {
            run_in_terminal(
                params.project.as_deref(),
                params.cwd.as_deref(),
                params.cmd.as_deref(),
                params.pid,
                params.reuse.as_deref(),
            )
        })),
        "/conversations/sync" => require_post(method, || {
            let projects = project_dirs_for_sync();
            let filter: Option<Vec<&str>> = params
                .project
                .as_deref()
                .map(|p| p.split(',').map(|s| s.trim()).collect());
            let since = params
                .since
                .as_deref()
                .and_then(crate::conversations::parse_since);
            let result = crate::conversations::sync(
                &projects,
                filter.as_deref(),
                since,
                params.prune,
                params.dry_run,
            );
            Response::builder()
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::to_string(&result).unwrap()))
                .unwrap()
        }),
        _ => route_with_params(req, method, path, params).await,
    }
}

async fn route_with_params(
    req: Request<Body>,
    method: &Method,
    path: &str,
    params: &QueryParams,
) -> Response<Body> {
    if let Some(rest) = path.strip_prefix("/batch/") {
        if let Some(id) = rest.strip_suffix("/cancel") {
            return require_post(method, || batch::cancel(id));
        }
        if let Some(id) = rest.strip_suffix("/output") {
            return cors_response(batch::batch_output(id, params.run, params.offset));
        }
        return cors_response(batch::batch_status(rest, &req, params.completed).await);
    }
    if let Some(name) = path.strip_prefix("/project/messages/") {
        return match *method {
            Method::GET => {
                let role = params.role.as_deref().unwrap_or("editor");
                messages::poll(name, role, params.wait).await
            }
            Method::POST => messages::publish(name, req).await,
            _ => method_not_allowed(),
        };
    }
    if path == "/project/close-all" {
        let remove = params.remove;
        return require_post_async(method, || project::close_all(remove)).await;
    }
    if let Some(name) = path.strip_prefix("/project/close/") {
        let remove = params.remove;
        return require_post_async(method, || project::close(name, remove)).await;
    }
    if let Some(name) = path.strip_prefix("/project/show/") {
        return project::show(Some(name.trim()));
    }
    if let Some(name) = path.strip_prefix("/project/refresh/") {
        return require_post(method, || project::refresh_project(name));
    }
    if let Some(name) = path.strip_prefix("/project/refresh-cache/") {
        return require_post(method, || project::refresh_task_cache(name));
    }
    if let Some(branch) = path.strip_prefix("/project/create/") {
        return project::create_task(
            branch,
            params.home_project.as_deref(),
            params.base.as_deref(),
        );
    }
    if let Some(name) = path.strip_prefix("/project/switch/") {
        return cors_response(project::switch(name, params, params.sync));
    }
    if let Some(name) = path.strip_prefix("/project/vscode/") {
        return cors_response(project::vscode_url(name));
    }
    if let Some(file_path) = path.strip_prefix("/conversations/resume") {
        let file_path = file_path.strip_prefix('/').unwrap_or(file_path);
        return require_post(method, || {
            handle_conversation_resume(&format!("/{}", file_path))
        });
    }
    if let Some(name) = path.strip_prefix("/editor/set/") {
        return require_post(method, || set_editor(name));
    }
    if let Some(name) = path.strip_prefix("/terminal/set/") {
        return cors_response(require_post(method, || set_terminal_handler(name)));
    }
    if let Some(asset_path) = path.strip_prefix("/asset/") {
        return handlers::serve_asset(asset_path);
    }
    if let Some(kv_key) = path.strip_prefix("/kv-all/") {
        if *method == Method::DELETE {
            return crate::kv::delete_value_all(kv_key);
        }
        return method_not_allowed();
    }
    if let Some(kv_path) = path.strip_prefix("/kv/") {
        return handle_kv_request(method, kv_path, req).await;
    }

    route_file_or_github(path, params)
}

fn route_file_or_github(path: &str, params: &QueryParams) -> Response<Body> {
    if params.github_pr {
        if let Some(absolute_path) = path.strip_prefix("/file/") {
            return redirect_to_github_pr(absolute_path, params.line);
        }
    }
    if let Some((Some(project_path), mutation, land_in)) =
        determine_requested_operation(path, params.line, params.land_in.clone())
    {
        thread::spawn(move || project_path.open(mutation, land_in));
        Response::builder()
            .header("Content-Type", "text/html")
            .body(Body::from(handlers::WORMHOLE_RESPONSE_HTML))
            .unwrap()
    } else {
        let redirect_to = format!(
            "https://github.com{path}#L{}?wormhole=false",
            params.line.unwrap_or(1)
        );
        ps!("Redirecting to: {}", redirect_to);
        Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, redirect_to)
            .body(Body::empty())
            .unwrap()
    }
}

fn redirect_to_github_pr(absolute_path: &str, line: Option<usize>) -> Response<Body> {
    let projects = projects::lock();
    let Some(project_path) = ProjectPath::from_absolute_path(absolute_path, line, &projects) else {
        return not_found(&format!("{absolute_path} is not in a wormhole project"));
    };
    let project = &project_path.project;
    let Some(pr_url) = crate::github::pr_url(project) else {
        return not_found(&format!(
            "No PR known for {}; `wormhole refresh` looks for one",
            project.repo_name
        ));
    };
    let (file, line) = project_path.relative_path.unwrap_or_default();
    let working_tree =
        std::fs::canonicalize(project.working_tree()).unwrap_or_else(|_| project.working_tree());
    let file = std::fs::canonicalize(&file).unwrap_or(file);
    let Ok(relative) = file.strip_prefix(&working_tree) else {
        return not_found(&format!(
            "{} is not under {}",
            file.display(),
            working_tree.display()
        ));
    };
    let redirect_to = crate::github::pr_file_line_url(&pr_url, &relative.to_string_lossy(), line);
    ps!("Redirecting to: {}", redirect_to);
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, redirect_to)
        .body(Body::empty())
        .unwrap()
}

fn not_found(message: &str) -> Response<Body> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from(message.to_string()))
        .unwrap()
}

fn determine_requested_operation(
    url_path: &str,
    line: Option<usize>,
    land_in: Option<LandIn>,
) -> Option<(Option<ProjectPath>, Mutation, Option<LandIn>)> {
    let projects = projects::lock();
    if let Some(absolute_path) = url_path.strip_prefix("/file/") {
        let p = ProjectPath::from_absolute_path(absolute_path, line, &projects);
        Some((p, Mutation::Insert, land_in))
    } else if let Some(project_path) = ProjectPath::from_github_url(url_path, line, &projects) {
        if url_path.ends_with(".md") {
            None
        } else {
            Some((Some(project_path), Mutation::Insert, Some(LandIn::Editor)))
        }
    } else {
        None
    }
}

fn method_not_allowed() -> Response<Body> {
    Response::builder()
        .status(StatusCode::METHOD_NOT_ALLOWED)
        .body(Body::from("Method not allowed"))
        .unwrap()
}

fn set_editor(name: &str) -> Response<Body> {
    match crate::editor::Editor::from_name(name) {
        Some(editor) => {
            crate::config::set_editor(editor.clone());
            crate::config::persist_editor(&editor);
            Response::new(Body::from(editor.name()))
        }
        Option::None => Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from(format!("Unknown editor: {name}")))
            .unwrap(),
    }
}

fn sync_ring_after_terminal_switch(next: crate::terminal::Terminal) {
    if matches!(next, crate::terminal::Terminal::Alacritty { tmux: true }) {
        if let Some(active) = crate::tmux::active_window_name() {
            let key = crate::project::ProjectKey::parse(&active);
            let mut store = projects::lock();
            if store.by_key(&key).is_some() {
                store.apply(Mutation::Insert, &key);
            }
        }
    }
}

fn set_terminal_handler(name: &str) -> Response<Body> {
    match crate::terminal::Terminal::from_name(name) {
        Ok(terminal) => {
            crate::config::set_terminal(terminal);
            sync_ring_after_terminal_switch(terminal);
            Response::new(Body::from(terminal.name()))
        }
        Err(msg) => Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from(msg))
            .unwrap(),
    }
}

fn require_post<F>(method: &Method, handler: F) -> Response<Body>
where
    F: FnOnce() -> Response<Body>,
{
    if *method == Method::POST {
        handler()
    } else {
        Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .body(Body::from("Method not allowed. Use POST."))
            .unwrap()
    }
}

async fn require_post_async<F, Fut>(method: &Method, handler: F) -> Response<Body>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Response<Body>>,
{
    if *method == Method::POST {
        cors_response(handler().await)
    } else {
        cors_response(
            Response::builder()
                .status(StatusCode::METHOD_NOT_ALLOWED)
                .body(Body::from("Use POST"))
                .unwrap(),
        )
    }
}

/// The key of the project a kv request is for: `project` is a project key, or
/// a path inside a project, as the CLI sends when no name is given.
fn kv_project_key(project: &str) -> crate::project::ProjectKey {
    let key = crate::project::ProjectKey::parse(project);
    let projects = crate::projects::lock();
    if projects.by_key(&key).is_some() {
        return key;
    }
    projects
        .by_path(std::path::Path::new(project))
        .map(|p| p.store_key())
        .unwrap_or(key)
}

async fn handle_kv_request(method: &Method, kv_path: &str, req: Request<Body>) -> Response<Body> {
    use crate::kv;

    let decoded: Vec<String> = kv_path
        .split('/')
        .map(|s| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .into_owned()
        })
        .collect();
    let parts: Vec<&str> = decoded.iter().map(|s| s.as_str()).collect();

    match parts.as_slice() {
        [""] => kv::list_all_kv_fresh(),
        [project] => {
            if method == Method::GET {
                let key = kv_project_key(project);
                kv::get_project_kv(&key)
            } else {
                Response::builder()
                    .status(StatusCode::METHOD_NOT_ALLOWED)
                    .body(Body::from("Method not allowed. Use GET for /kv/<project>"))
                    .unwrap()
            }
        }
        [project, kv_key] => {
            let key = kv_project_key(project);
            match *method {
                Method::GET => kv::get_value(&key, kv_key),
                Method::PUT => {
                    if *kv_key == "status" {
                        let projects = crate::projects::lock();
                        if let Some(p) = projects.by_key(&key) {
                            if p.has_jira() {
                                return Response::builder()
                                    .status(StatusCode::CONFLICT)
                                    .body(Body::from(
                                        "Cannot set status on a JIRA task: JIRA is the source of truth",
                                    ))
                                    .unwrap();
                            }
                        }
                        drop(projects);
                    }
                    let (_, body) = req.into_parts();
                    kv::set_value(&key, kv_key, body).await
                }
                Method::DELETE => kv::delete_value(&key, kv_key),
                _ => Response::builder()
                    .status(StatusCode::METHOD_NOT_ALLOWED)
                    .body(Body::from("Method not allowed. Use GET, PUT, or DELETE"))
                    .unwrap(),
            }
        }
        _ => Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("Invalid KV path format"))
            .unwrap(),
    }
}

/// Run a command in a terminal pane of a named project, in a named directory.
///
/// What to run is the caller's to decide, and so is the directory: a program
/// that files its state by directory can only be picked up where it was left,
/// and this has no way of knowing which programs those are. `?tag=` names what
/// the pane is for, so asking twice finds that pane again rather than opening
/// a second one; `?pid=` names a process already running the thing, whose pane
/// is focused instead — including one started by hand, in no pane of ours. The
/// project need not be open: it is opened the same way switching to it would.
fn run_in_terminal(
    project_key: Option<&str>,
    cwd: Option<&str>,
    cmd: Option<&str>,
    pid: Option<u32>,
    reuse: Option<&str>,
) -> Response<Body> {
    let (Some(project_key), Some(cmd)) = (project_key, cmd) else {
        return Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(Body::from("?project= and ?cmd= are required"))
            .unwrap();
    };

    let (pk, dir, command, reuse_cmd) = (
        project_key.to_string(),
        cwd.map(|s| s.to_string()),
        cmd.to_string(),
        reuse.map(|s| s.to_string()),
    );
    thread::spawn(move || {
        if let Some(ref reuse_cmd) = reuse_cmd {
            let existing = {
                let store = projects::lock();
                store.by_key(&crate::project::ProjectKey::parse(&pk))
            };
            if let Some(project) = existing {
                if crate::config::terminal().focus_pane_running(&project, reuse_cmd) {
                    crate::config::terminal().focus();
                    return;
                }
            }
        }
        if let Err(e) = project::open_project(&pk, Some(LandIn::TerminalOnly)) {
            ps!("terminal/run: {}", e);
            return;
        }
        // Something already running it wants focusing, not running again.
        if let Some(pid) = pid {
            if crate::config::terminal().focus_pane_with_pid(pid) {
                return;
            }
        }
        let project = {
            let store = projects::lock();
            store.by_key(&crate::project::ProjectKey::parse(&pk))
        };
        if let Some(project) = project {
            let dir = dir.unwrap_or_else(|| project.working_tree().to_string_lossy().to_string());
            crate::config::terminal().run_in_pane(&project, &dir, &command);
        }
    });

    Response::builder()
        .header("Content-Type", "application/json")
        .body(Body::from(
            serde_json::json!({ "project": project_key, "cwd": cwd, "cmd": cmd }).to_string(),
        ))
        .unwrap()
}

fn handle_conversation_resume(synced_file_path: &str) -> Response<Body> {
    let synced_file = std::path::Path::new(synced_file_path);

    // Parse the header to get project key and CC session UUID
    let (project_key_str, session_id_str) =
        match crate::conversations::parse_conversation_header(synced_file) {
            Some(result) => result,
            None => {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body(Body::from("Cannot parse conversation header"))
                    .unwrap();
            }
        };

    let project_key = crate::project::ProjectKey::parse(&project_key_str);

    // Verify project exists
    {
        let store = projects::lock();
        if store.by_key(&project_key).is_none() {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::from(format!("Project not found: {}", project_key)))
                .unwrap();
        }
    }

    // Focus the project's terminal, then open/reuse a tmux pane running
    // `claude -r <session>`.
    let pk = project_key_str.clone();
    let sid = session_id_str.clone();
    thread::spawn(move || {
        let project = {
            let store = projects::lock();
            store.by_key(&crate::project::ProjectKey::parse(&pk))
        };
        if let Some(project) = project {
            project
                .as_project_path()
                .open(Mutation::Insert, Some(LandIn::TerminalOnly));
            // No cwd travels with a synced conversation file, so this keeps
            // what it always did: the project's own working tree.
            let cwd = project.working_tree().to_string_lossy().to_string();
            let cmd = crate::conversations::resume_command(&sid);
            crate::config::terminal().run_in_pane(&project, &cwd, &cmd);
        }
    });

    Response::builder()
        .header("Content-Type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "session_id": session_id_str,
                "project": project_key_str,
            })
            .to_string(),
        ))
        .unwrap()
}

fn project_dirs_for_sync() -> Vec<(String, std::path::PathBuf)> {
    let store = projects::lock();
    let mut result: Vec<(String, std::path::PathBuf)> = Vec::new();
    for p in store.all() {
        let key = p.store_key().to_string();
        // Workspace file path (for Cursor matching)
        let filename = format!("{}.code-workspace", key.replace('/', "--"));
        let gitdir = crate::git::git_common_dir(&p.repo_path);
        let ws_path = gitdir.join("wormhole/workspaces").join(filename);
        result.push((key.clone(), ws_path));
        // A session belongs to the project whose working tree contains its cwd.
        // For the base project the working tree *is* the repo path; for a task
        // it is the worktree. The shared repo path is intentionally not matched
        // for tasks, so a session run in the main checkout maps to the base
        // project, never to one of its tasks.
        result.push((key, p.working_tree()));
    }
    result
}

impl QueryParams {
    pub fn from_query(query: Option<&str>) -> Self {
        let mut params = QueryParams {
            land_in: None,
            line: None,
            home_project: None,
            branch: None,
            base: None,
            sync: false,
            pwd: None,
            active: false,
            current: None,
            completed: None,
            dry_run: false,
            run: None,
            offset: None,
            project: None,
            role: None,
            wait: None,
            since: None,
            github_ref: None,
            tasks: false,
            with_editor: false,
            remove: false,
            prune: false,
            cmd: None,
            pid: None,
            cwd: None,
            reuse: None,
            message: None,
            github_pr: false,
        };
        if let Some(query) = query {
            for (key, val) in form_urlencoded::parse(query.as_bytes()) {
                match key.to_lowercase().as_str() {
                    "land-in" if val.eq_ignore_ascii_case("github-pr") => params.github_pr = true,
                    "land-in" => {
                        params.land_in = match val.to_lowercase().as_str() {
                            "terminal" | "terminal-only" => Some(LandIn::TerminalOnly),
                            "editor" => Some(LandIn::Editor),
                            "none" => Some(LandIn::Background),
                            _ => None,
                        }
                    }
                    "line" => params.line = val.parse().ok(),
                    "home-project" => params.home_project = Some(val.to_string()),
                    "branch" => params.branch = Some(val.to_string()),
                    "base" => params.base = Some(val.to_string()),
                    "sync" => params.sync = val == "true" || val == "1",
                    "pwd" => params.pwd = Some(val.to_string()),
                    "active" => params.active = val == "true" || val == "1",
                    "current" => {
                        params.current = if val.is_empty() {
                            None
                        } else {
                            Some(val.to_string())
                        }
                    }
                    "completed" => params.completed = val.parse().ok(),
                    "dry-run" => params.dry_run = val == "true" || val == "1",
                    "run" => params.run = val.parse().ok(),
                    "offset" => params.offset = val.parse().ok(),
                    "project" => params.project = Some(val.to_string()),
                    "cmd" => params.cmd = Some(val.to_string()),
                    "pid" => params.pid = val.parse().ok(),
                    "cwd" => params.cwd = Some(val.to_string()),
                    "reuse" => params.reuse = Some(val.to_string()),
                    "message" => params.message = Some(val.to_string()),
                    "role" => params.role = Some(val.to_string()),
                    "wait" => params.wait = val.parse().ok(),
                    "since" => params.since = Some(val.to_string()),
                    "ref" => params.github_ref = Some(val.to_string()),
                    "tasks" => params.tasks = val == "true" || val == "1",
                    "with-editor" => params.with_editor = val == "true" || val == "1",
                    "remove" => params.remove = val == "true" || val == "1",
                    "prune" => params.prune = val == "true" || val == "1",
                    _ => {}
                }
            }
        }
        params
    }
}

fn parse_prefer_wait(req: &Request<Body>) -> u64 {
    req.headers()
        .get("Prefer")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("wait="))
        .and_then(|s| s.parse().ok())
        .unwrap_or(30)
}

fn cors_response(response: Response<Body>) -> Response<Body> {
    let (mut parts, body) = response.into_parts();
    parts
        .headers
        .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
    parts.headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        "GET, POST, OPTIONS".parse().unwrap(),
    );
    parts.headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        "Content-Type, Prefer".parse().unwrap(),
    );
    Response::from_parts(parts, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_land_in() {
        // Grid model: a terminal pin is tmux-only; the editor row is opt-in
        // (only LandIn::Editor creates it).
        let p = |s: &str| parse_land_in(Some(&s.to_string()));
        assert_eq!(p("terminal"), Some(LandIn::TerminalOnly));
        assert_eq!(p("terminal-only"), Some(LandIn::TerminalOnly));
        assert_eq!(p("editor"), Some(LandIn::Editor));
        assert_eq!(p("none"), Some(LandIn::Background));
        assert_eq!(p("bogus"), None);
    }

    #[test]
    fn test_query_params_empty_current_is_none() {
        // Empty current= should be treated as None
        let params = QueryParams::from_query(Some("current="));
        assert!(
            params.current.is_none(),
            "Empty current= should be None, got {:?}",
            params.current
        );
    }

    #[test]
    fn test_query_params_missing_current_is_none() {
        // No current param should be None
        let params = QueryParams::from_query(Some("active=true"));
        assert!(params.current.is_none());
    }

    #[test]
    fn test_query_params_current_with_value() {
        // current=foo should be Some("foo")
        let params = QueryParams::from_query(Some("current=myproject"));
        assert_eq!(params.current, Some("myproject".to_string()));
    }
}
