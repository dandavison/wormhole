use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::github::PrStatus;
use crate::jira::IssueStatus;
use crate::project::{Project, ProjectKey};
use crate::projects;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskStatus {
    pub name: String,
    pub path: std::path::PathBuf,
    pub branch: Option<String>,
    pub jira: Option<IssueStatus>,
    pub pr: Option<PrStatus>,
    pub claude_md_exists: bool,
    pub claude_md_url: Option<String>,
    pub aux_repos: Option<String>,
}

pub fn get_status(project: &Project) -> TaskStatus {
    let name = project.repo_name.to_string();
    let branch = project.branch.as_ref().map(|b| b.to_string());
    let path = project.working_tree();
    let kv = project.kv.clone();

    let claude_md_exists = path.join("CLAUDE.md").exists();
    let claude_md_url = if claude_md_exists {
        crate::git::github_file_url(&path, "CLAUDE.md")
    } else {
        None
    };
    let aux_repos = kv.get("aux-repos").cloned();

    TaskStatus {
        name,
        path,
        branch,
        jira: project.cached.jira.clone(),
        pr: project.cached.pr.clone(),
        claude_md_exists,
        claude_md_url,
        aux_repos,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub name: String,
    pub path: std::path::PathBuf,
    pub branch: Option<String>,
    pub active: bool,
    pub kv: HashMap<String, String>,
}

pub fn get_info(project: &Project) -> ProjectInfo {
    let window_names = crate::config::terminal().window_names();
    ProjectInfo {
        name: project.repo_name.to_string(),
        path: project.working_tree(),
        branch: project.branch.as_ref().map(|b| b.to_string()),
        active: project.is_active(&window_names),
        kv: project.kv.clone(),
    }
}

pub fn get_info_by_name(name: &str) -> Option<ProjectInfo> {
    let projects = projects::lock();
    let key = ProjectKey::parse(name);
    let project = projects
        .by_key(&key)
        .or_else(|| projects.by_path(std::path::Path::new(name)))?;
    Some(get_info(&project))
}

pub fn get_current_info() -> Option<ProjectInfo> {
    let projects = projects::lock();
    let project = projects.current()?;
    Some(get_info(&project))
}

fn ensure_cache() {
    if projects::cache_needs_refresh() {
        projects::refresh_cache();
    }
}

pub fn get_status_by_name(name: &str) -> Option<TaskStatus> {
    ensure_cache();
    let projects = projects::lock();
    let key = ProjectKey::parse(name);
    let project = projects
        .by_key(&key)
        .or_else(|| projects.by_path(std::path::Path::new(name)))?;
    Some(get_status(&project))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn test_get_status_by_name_with_path_does_not_deadlock() {
        // Use /tmp which exists but isn't a project - this triggers the deadlock
        // because canonicalize succeeds, causing task_by_path to acquire the lock
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            get_status_by_name("/tmp");
            tx.send(()).ok();
        });
        rx.recv_timeout(Duration::from_secs(2))
            .expect("get_status_by_name deadlocked");
    }
}
