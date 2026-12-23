use crate::config::CanonicalName;
use crate::project::{BranchName, Cached, Project, ProjectKey};
use crate::ring::{Direction, Ring};
use crate::util::execute_command;
use crate::{config, git, ps};
use lazy_static::lazy_static;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use tokio::sync::watch;

/*
    - All known projects (including tasks) are stored in a HashMap.
    - The ring (see ring.rs) holds keys that reference the HashMap, in ring
      order and in most-recently-used order.
*/

struct ProjectsStore {
    all: HashMap<ProjectKey, Project>,
    ring: Ring,
}

lazy_static! {
    static ref PROJECTS_STORE: Mutex<ProjectsStore> = Mutex::new(ProjectsStore {
        all: HashMap::new(),
        ring: Ring::default(),
    });
    static ref STATE_VERSION: (watch::Sender<u64>, watch::Receiver<u64>) = watch::channel(0);
}

/// Notify that project state has changed, waking any waiting poll requests.
pub fn notify_state_change() {
    STATE_VERSION.0.send_modify(|v| *v = v.wrapping_add(1));
}

/// Subscribe to state change notifications.
pub fn subscribe_to_changes() -> watch::Receiver<u64> {
    STATE_VERSION.1.clone()
}

pub struct Projects<'a>(MutexGuard<'a, ProjectsStore>);

pub fn lock<'a>() -> Projects<'a> {
    Projects(PROJECTS_STORE.lock().unwrap())
}

#[derive(Debug, Clone, Copy)]
pub enum Mutation {
    None,
    Insert,
}

impl<'a> Projects<'a> {
    pub fn all(&self) -> Vec<&Project> {
        self.0
            .ring
            .iter()
            .filter_map(|k| self.0.all.get(k))
            .collect()
    }

    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut Project> {
        self.0.all.values_mut()
    }

    pub fn keys(&self) -> Vec<ProjectKey> {
        self.0.ring.iter().cloned().collect()
    }

    pub fn visited_at(&self, key: &ProjectKey) -> Option<u64> {
        self.0.ring.visited_at(key)
    }

    pub fn previous(&self) -> Option<Project> {
        self.0.ring.get(1).and_then(|k| self.0.all.get(k)).cloned()
    }

    pub fn current(&self) -> Option<Project> {
        self.0.ring.front().and_then(|k| self.0.all.get(k)).cloned()
    }

    pub fn next(&self) -> Option<Project> {
        self.0.ring.back().and_then(|k| self.0.all.get(k)).cloned()
    }

    pub fn apply(&mut self, mutation: Mutation, key: &ProjectKey) {
        match mutation {
            Mutation::None => return,
            Mutation::Insert => self.0.ring.bring_to_front(key),
        };
        notify_state_change();
    }

    /// See `Ring::step`.
    pub fn step(
        &mut self,
        direction: Direction,
        is_eligible: impl Fn(&ProjectKey) -> bool,
    ) -> Option<Project> {
        let key = self.0.ring.step(direction, is_eligible)?;
        notify_state_change();
        self.0.all.get(&key).cloned()
    }

    /// Most recently used first.
    pub fn open(&self) -> Vec<Project> {
        let terminal_windows = config::terminal().window_names();
        self.0
            .ring
            .recent()
            .filter_map(|k| self.0.all.get(k))
            .filter(|p| {
                // Tasks always appear, projects only if they have terminal windows
                p.is_task() || terminal_windows.contains(&p.store_key().to_string())
            })
            .cloned()
            .collect()
    }

    /// Tasks that have been closed: no longer in the ring, but still known
    /// because their worktree exists, hence still selectable.
    pub fn closed_tasks(&self) -> Vec<&Project> {
        self.0
            .all
            .iter()
            .filter(|(key, project)| project.is_task() && !self.0.ring.contains(key))
            .map(|(_, project)| project)
            .collect()
    }

    pub fn add(&mut self, path: &Path, name: CanonicalName) -> Result<(), String> {
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if Some(path.as_path()) == dirs::home_dir().as_deref() {
            return Err("Cannot add home directory as a project".to_string());
        }
        if !git::is_git_repo(&path) {
            return Err(format!("'{}' is not a git repository", path.display()));
        }
        let key = ProjectKey::project(name.as_str());
        if !self.0.all.contains_key(&key) {
            ps!("projects::add");
            self.0.all.insert(
                key.clone(),
                Project {
                    repo_name: name,
                    repo_path: path,
                    branch: None,
                    kv: HashMap::new(),
                    cached: Cached::default(),
                },
            );
            self.0.ring.push_front(key);
            notify_state_change();
        }
        Ok(())
    }

    pub fn add_project(&mut self, project: Project) {
        self.insert_project(project, true);
    }

    /// Register a project in the store and ring without displacing `current()`.
    pub fn add_project_background(&mut self, project: Project) {
        self.insert_project(project, false);
    }

    fn insert_project(&mut self, project: Project, front: bool) {
        if Some(project.repo_path.as_path()) == dirs::home_dir().as_deref() {
            return;
        }
        let key = project.store_key();
        let mut changed = false;
        if !self.0.all.contains_key(&key) {
            ps!("projects::add_project");
            self.0.all.insert(key.clone(), project);
            changed = true;
        }
        if !self.0.ring.contains(&key) {
            if front {
                self.0.ring.push_front(key);
            } else {
                self.0.ring.push_back(key);
            }
            changed = true;
        }
        if changed {
            notify_state_change();
        }
    }

    pub fn remove(&mut self, key: &ProjectKey) -> bool {
        if self.0.all.remove(key).is_some() {
            self.0.ring.retain(|k| k != key);
            notify_state_change();
            true
        } else {
            false
        }
    }

    pub fn remove_from_ring(&mut self, key: &ProjectKey) {
        if self.0.ring.contains(key) {
            self.0.ring.retain(|k| k != key);
            notify_state_change();
        }
    }

    pub fn by_working_tree(&self, target: &Path) -> Option<Project> {
        let target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        self.0
            .all
            .values()
            .find(|p| {
                let wt = p.working_tree();
                let wt = std::fs::canonicalize(&wt).unwrap_or(wt);
                wt == target
            })
            .cloned()
    }

    pub fn by_path(&self, query_path: &Path) -> Option<Project> {
        let query_path =
            std::fs::canonicalize(query_path).unwrap_or_else(|_| query_path.to_path_buf());
        self.0
            .all
            .values()
            .filter(|p| {
                // For tasks, only match if path is inside the worktree.
                // For non-tasks, match if path is inside repo_path.
                if let Some(wt) = p.worktree_path() {
                    query_path.starts_with(&wt)
                } else {
                    query_path.starts_with(&p.repo_path)
                }
            })
            .max_by_key(|p| p.working_tree().as_os_str().len())
            .cloned()
    }

    pub fn by_key(&self, key: &ProjectKey) -> Option<Project> {
        self.0.all.get(key).cloned()
    }

    pub fn get_mut(&mut self, key: &ProjectKey) -> Option<&mut Project> {
        self.0.all.get_mut(key)
    }

    pub fn print(&self) {
        let previous = self
            .previous()
            .map(|p| p.repo_name.to_string())
            .unwrap_or_else(|| "none".to_string());
        let current = self
            .current()
            .map(|p| p.repo_name.to_string())
            .unwrap_or_else(|| "none".to_string());
        let next = self
            .next()
            .map(|p| p.repo_name.to_string())
            .unwrap_or_else(|| "none".to_string());
        let len = self.0.ring.len();

        thread::spawn(move || {
            thread::sleep(Duration::from_secs(2));
            if let Ok(summary) = execute_command("vscode-summary", [], "/tmp") {
                println!("{}", summary);
            }
            println!();
            ps!("..., {}, {}*, {}, ... ({})", previous, current, next, len,);
        });
    }
}

pub fn load() {
    let mut projects = lock();

    // First, discover all tasks (worktrees) from known project paths
    let tasks = discover_tasks(HashMap::new());
    for (key, project) in tasks {
        if !projects.0.ring.contains(&key) {
            projects.0.ring.push_back(key.clone());
        }
        projects.0.all.insert(key, project);
    }

    // Build a reverse map from canonical path to disambiguated name
    let available = config::available_projects();
    let path_to_name: HashMap<PathBuf, CanonicalName> = available
        .into_iter()
        .filter_map(|(name, path)| {
            std::fs::canonicalize(&path)
                .ok()
                .map(|canonical| (canonical, name))
        })
        .collect();

    // Load projects from terminal state into the ring
    let home_dir = dirs::home_dir();
    for dir in config::terminal().project_directories() {
        let path = PathBuf::from(&dir);
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if Some(canonical.as_path()) == home_dir.as_deref() {
            continue;
        }

        // Skip worktrees - they're already handled by discover_tasks
        if git::is_worktree(&path) {
            continue;
        }

        let name = path_to_name
            .get(&canonical)
            .cloned()
            .unwrap_or_else(|| config::canonical_project_name(&path));

        let key = ProjectKey::project(name.as_str());

        // Add to all if not already present
        if !projects.0.all.contains_key(&key) {
            projects.0.all.insert(
                key.clone(),
                Project {
                    repo_name: name,
                    repo_path: canonical,
                    branch: None,
                    kv: HashMap::new(),
                    cached: Cached::default(),
                },
            );
        }

        // Add to ring if not already present
        if !projects.0.ring.contains(&key) {
            projects.0.ring.push_back(key);
        }
    }

    crate::kv::load_kv_data(&mut projects);
    if crate::util::debug() {
        projects.print();
    }
}

fn discover_tasks(
    additional_paths: HashMap<CanonicalName, PathBuf>,
) -> HashMap<ProjectKey, Project> {
    let mut project_paths: HashMap<CanonicalName, PathBuf> =
        config::available_projects().into_iter().collect();

    for (name, path) in additional_paths {
        project_paths.entry(name).or_insert(path);
    }

    let worktree_dir = config::worktree_dir();
    project_paths
        .into_par_iter()
        .flat_map(|(project_name, project_path)| {
            if !git::is_git_repo(&project_path) {
                return vec![];
            }
            let worktrees_base = worktree_dir.join(project_name.as_str());
            // Listed at most once per repo, and only if some worktree has a
            // branch other than its project's checked out.
            let local_branches = std::cell::OnceCell::new();
            git::list_worktrees(&project_path)
                .into_iter()
                .filter(|wt| wt.path.starts_with(&worktrees_base))
                .filter_map(|wt| {
                    let checked_out = wt.branch.as_ref()?;
                    let branch = git::worktree_project_branch(&wt.path, checked_out, || {
                        local_branches
                            .get_or_init(|| git::list_branches(&project_path))
                            .clone()
                    })?;
                    let task = Project {
                        repo_name: project_name.clone(),
                        repo_path: project_path.clone(),
                        branch: Some(BranchName::new(branch)),
                        kv: HashMap::new(),
                        cached: Cached::default(),
                    };
                    Some((task.store_key(), task))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Repos of registered non-task projects, which may lie outside the configured
/// search paths.
pub fn registered_repo_paths() -> HashMap<CanonicalName, PathBuf> {
    let store = PROJECTS_STORE.lock().unwrap();
    store
        .all
        .iter()
        .filter(|(_, p)| !p.is_task())
        .map(|(_, project)| (project.repo_name.clone(), project.repo_path.clone()))
        .collect()
}

pub fn refresh_tasks() {
    let tasks = discover_tasks(registered_repo_paths());

    for task in tasks.values() {
        if let Some(branch) = &task.branch {
            git::ensure_upstream_tracking(&task.working_tree(), branch.as_str(), true);
        }
    }

    let mut changed = false;
    let mut projects = lock();
    for (key, project) in tasks {
        // Add to ring if not already present (so tasks appear in project list)
        if !projects.0.ring.contains(&key) {
            projects.0.ring.push_back(key.clone());
            changed = true;
        }
        if !projects.0.all.contains_key(&key) {
            projects.0.all.insert(key, project);
            changed = true;
        }
    }
    drop(projects);
    if changed {
        notify_state_change();
    }
}

pub fn tasks() -> HashMap<ProjectKey, Project> {
    let projects = lock();
    projects
        .0
        .all
        .iter()
        .filter(|(_, p)| p.is_task())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Refresh cached JIRA/PR status for every known task (parallel via rayon).
pub fn refresh_cache() {
    refresh_cache_for(None);
}

/// Refresh cached JIRA/PR status for a specific set of tasks (parallel via rayon).
pub fn refresh_cache_for_keys(keys: &[ProjectKey]) {
    refresh_cache_for(Some(keys));
}

fn refresh_cache_for(keys: Option<&[ProjectKey]>) {
    use crate::{github, jira};

    let task_info: Vec<_> = {
        let projects = lock();
        projects
            .0
            .all
            .iter()
            .filter(|(k, p)| p.is_task() && keys.is_none_or(|ks| ks.contains(k)))
            .map(|(key, p)| {
                let jira_key = p.kv.get("jira_key").cloned();
                let review_pr =
                    p.kv.get("review_pr_url")
                        .and_then(|u| github::parse_github_ref(u));
                let path = p.working_tree();
                (key.clone(), jira_key, review_pr, path)
            })
            .collect()
    };

    let results: Vec<_> = task_info
        .par_iter()
        .map(|(key, jira_key, review_pr, path)| {
            let jira = jira_key
                .as_ref()
                .and_then(|k| jira::get_issue(k).ok().flatten());
            let pr = github::get_pr_status(path);
            let review_submitted = review_pr
                .as_ref()
                .map(|r| github::has_my_review(&r.owner, &r.repo, r.number));
            (key.clone(), jira, pr, review_submitted)
        })
        .collect();

    {
        let mut projects = lock();
        for (key, jira, pr, review_submitted) in results {
            if let Some(project) = projects.0.all.get_mut(&key) {
                if let Some(ref j) = jira {
                    let jira_status = jira_status_to_local(&j.status);
                    match jira_status {
                        Some(s) => {
                            project.kv.insert("status".to_string(), s.to_string());
                        }
                        None => {
                            project.kv.remove("status");
                        }
                    }
                }
                if let Some(reviewed) = review_submitted {
                    if reviewed {
                        project
                            .kv
                            .insert("review_submitted".to_string(), "true".to_string());
                    } else {
                        project.kv.remove("review_submitted");
                    }
                }
                crate::kv::save_project_kv_pub(project);
                project.cached.jira = jira;
                project.cached.pr = pr;
            }
        }
    }
    let card_info: Vec<_> = task_info
        .iter()
        .map(|(k, j, _, p)| (k.clone(), j.clone(), p.clone()))
        .collect();
    generate_cards(&card_info);
    notify_state_change();
}

const CARD_GENERATED_BEGIN: &str = "<!-- wormhole:generated:begin -->";
const CARD_GENERATED_END: &str = "<!-- wormhole:generated:end -->";

fn generate_cards(task_info: &[(ProjectKey, Option<String>, std::path::PathBuf)]) {
    let commands = crate::config::reload_card_commands();
    if commands.is_empty() {
        return;
    }
    task_info
        .par_iter()
        .for_each(|(_, _, path)| generate_card(path, &commands));
}

/// The card for the task worktree at `path`. It is kept in the worktree's git
/// directory so that it is not in the working tree and is deleted with the
/// worktree.
pub fn card_path(path: &std::path::Path) -> Option<std::path::PathBuf> {
    crate::git::git_dir(path).map(|d| d.join("wormhole").join("card.md"))
}

fn generate_card(path: &std::path::Path, commands: &[String]) {
    if !path.is_dir() {
        return;
    }
    let Some(card_path) = card_path(path) else {
        return;
    };
    if let Some(card_dir) = card_path.parent() {
        let _ = std::fs::create_dir_all(card_dir);
    }
    let mut sections = Vec::new();
    for cmd in commands {
        let output = std::process::Command::new("sh")
            .args(["-c", cmd])
            .current_dir(path)
            .output();
        match output {
            Ok(o) => {
                let stdout = String::from_utf8_lossy(&o.stdout);
                let stderr = String::from_utf8_lossy(&o.stderr);
                if !stderr.trim().is_empty() {
                    sections.push(format!("```\n{}{}```", stdout, stderr));
                } else {
                    sections.push(format!("```\n{}```", stdout));
                }
            }
            Err(e) => sections.push(format!("```\nerror: {}\n```", e)),
        }
    }
    let generated = format!(
        "{}\n{}\n{}",
        CARD_GENERATED_BEGIN,
        sections.join("\n"),
        CARD_GENERATED_END,
    );
    let existing = std::fs::read_to_string(&card_path).unwrap_or_default();
    let new_content = splice_generated(&existing, &generated);
    let _ = std::fs::write(card_path, new_content);
}

/// Replace the generated section in `existing`, or append it if absent.
fn splice_generated(existing: &str, generated: &str) -> String {
    if let Some(begin) = existing.find(CARD_GENERATED_BEGIN) {
        if let Some(end_marker) = existing[begin..].find(CARD_GENERATED_END) {
            let end = begin + end_marker + CARD_GENERATED_END.len();
            let mut result = String::with_capacity(existing.len());
            result.push_str(&existing[..begin]);
            result.push_str(generated);
            result.push_str(&existing[end..]);
            return result;
        }
    }
    if existing.is_empty() {
        generated.to_string()
    } else {
        format!("{}\n{}", existing.trim_end(), generated)
    }
}

pub fn cache_needs_refresh() -> bool {
    if std::env::var("WORMHOLE_OFFLINE").is_ok() {
        return false;
    }
    let projects = lock();
    projects
        .0
        .all
        .iter()
        .filter(|(_, p)| p.is_task())
        .any(|(_, p)| {
            let has_jira_key = p.kv.contains_key("jira_key");
            let jira_missing = has_jira_key && p.cached.jira.is_none();
            let pr_missing = p.cached.pr.is_none();
            jira_missing || pr_missing
        })
}

/// Map a JIRA status string to the local KV `status` value.
/// Returns `None` for active statuses (status key should be removed).
fn jira_status_to_local(jira_status: &str) -> Option<&'static str> {
    match jira_status.to_lowercase().as_str() {
        "done" | "closed" | "resolved" => Some("done"),
        "in progress" | "in development" => Some("in-progress"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_card_does_not_recreate_missing_task_dir() {
        let missing =
            std::env::temp_dir().join(format!("wormhole-card-{}/task", std::process::id()));
        generate_card(&missing, &["echo hi".to_string()]);
        assert!(!missing.exists());
        assert!(!missing.parent().unwrap().exists());
    }

    #[test]
    fn generate_card_writes_into_the_git_dir_not_the_working_tree() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "git {:?}: {:?}", args, output);
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["init"]);

        generate_card(dir.path(), &["echo hi".to_string()]);

        let card = std::path::Path::new(&git(&["rev-parse", "--absolute-git-dir"]))
            .join("wormhole/card.md");
        assert!(std::fs::read_to_string(card).unwrap().contains("hi"));
        assert_eq!(git(&["status", "--porcelain", "--ignored"]), "");
    }

    #[test]
    fn splice_into_empty() {
        let gen = format!("{}\nstuff\n{}", CARD_GENERATED_BEGIN, CARD_GENERATED_END);
        assert_eq!(splice_generated("", &gen), gen);
    }

    #[test]
    fn splice_preserves_user_content() {
        let existing = format!(
            "user notes\n{}\nold\n{}\nmore notes",
            CARD_GENERATED_BEGIN, CARD_GENERATED_END
        );
        let gen = format!("{}\nnew\n{}", CARD_GENERATED_BEGIN, CARD_GENERATED_END);
        let result = splice_generated(&existing, &gen);
        assert_eq!(
            result,
            format!(
                "user notes\n{}\nnew\n{}\nmore notes",
                CARD_GENERATED_BEGIN, CARD_GENERATED_END
            )
        );
    }

    #[test]
    fn splice_appends_when_no_markers() {
        let gen = format!("{}\nstuff\n{}", CARD_GENERATED_BEGIN, CARD_GENERATED_END);
        let result = splice_generated("user notes\n", &gen);
        assert_eq!(result, format!("user notes\n{}", gen));
    }
}
