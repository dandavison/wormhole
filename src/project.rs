use crate::config;
use crate::editor::Editor;
use crate::git;
use crate::project_path::ProjectPath;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RepoName(String);

impl RepoName {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RepoName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BranchName(String);

impl BranchName {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BranchName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectKey {
    pub repo: RepoName,
    pub branch: Option<BranchName>,
}

impl ProjectKey {
    pub fn project(repo: impl Into<String>) -> Self {
        Self {
            repo: RepoName::new(repo),
            branch: None,
        }
    }

    pub fn task(repo: impl Into<String>, branch: impl Into<String>) -> Self {
        Self {
            repo: RepoName::new(repo),
            branch: Some(BranchName::new(branch)),
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.split_once(':') {
            Some((repo, branch)) => Self::task(repo, branch),
            None => Self::project(s),
        }
    }

    /// `(repo, branch)` when this key denotes a task; `None` for a plain project.
    pub fn as_task(&self) -> Option<(&str, &str)> {
        self.branch
            .as_ref()
            .map(|b| (self.repo.as_str(), b.as_str()))
    }
}

impl ProjectKey {
    /// Filesystem-safe encoding: `repo--branch` (or just `repo` for non-tasks).
    pub fn to_path_string(&self) -> String {
        match &self.branch {
            Some(branch) => format!("{}--{}", self.repo, branch),
            None => self.repo.to_string(),
        }
    }
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.branch {
            Some(branch) => write!(f, "{}:{}", self.repo, branch),
            None => write!(f, "{}", self.repo),
        }
    }
}

impl crate::tty::TerminalHyperlink for ProjectKey {
    fn display_text(&self) -> String {
        self.to_string()
    }

    fn hyperlink_url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/project/switch/{}",
            config::wormhole_port(),
            self
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cached {
    pub github_repo: Option<String>,
    pub github_pr: Option<u64>,
    pub jira: Option<crate::jira::IssueStatus>,
    pub pr: Option<crate::github::PrStatus>,
}

#[derive(Clone, Debug)]
pub struct Project {
    // Identity
    pub repo_name: crate::config::CanonicalName,
    pub repo_path: PathBuf,
    pub branch: Option<BranchName>,

    // User-persisted preferences (from .git/wormhole/kv/)
    pub kv: HashMap<String, String>,

    // Derived data (refreshed by `wormhole refresh`)
    pub cached: Cached,
}

impl Project {
    pub fn is_task(&self) -> bool {
        self.branch.is_some()
    }

    /// Check if this project has an active tmux window.
    /// Takes pre-fetched window names for efficiency when filtering many projects.
    pub fn is_active(&self, window_names: &[String]) -> bool {
        window_names.contains(&self.store_key().to_string())
    }

    pub fn is_hidden(&self) -> bool {
        self.kv.get("visibility").is_some_and(|v| v == "hidden")
            || self.kv.get("status").is_some_and(|v| v == "done")
    }

    pub fn has_jira(&self) -> bool {
        self.cached.jira.is_some()
    }

    pub fn store_key(&self) -> ProjectKey {
        match &self.branch {
            Some(branch) => ProjectKey::task(self.repo_name.as_str(), branch.as_str()),
            None => ProjectKey::project(self.repo_name.as_str()),
        }
    }

    pub fn worktree_path(&self) -> Option<PathBuf> {
        let branch = self.branch.as_ref()?;
        Some(git::task_worktree_path(
            config::worktree_dir(),
            self.repo_name.as_str(),
            branch.as_str(),
        ))
    }

    pub fn working_tree(&self) -> PathBuf {
        self.worktree_path()
            .unwrap_or_else(|| self.repo_path.clone())
    }

    /// Guard every open against a working tree that isn't on disk: `tmux
    /// new-window -c` silently falls back to $HOME for a missing directory.
    pub fn checked_working_tree(&self) -> Result<PathBuf, String> {
        let path = self.working_tree();
        if path.is_dir() {
            Ok(path)
        } else {
            Err(format!(
                "{}: working tree {} does not exist. Run `wormhole doctor conform` to repair it.",
                self.store_key(),
                path.display()
            ))
        }
    }

    pub fn is_open(&self) -> bool {
        config::terminal().exists(self)
    }

    pub fn as_project_path(&self) -> ProjectPath {
        ProjectPath {
            project: (*self).clone(),
            relative_path: None,
        }
    }

    pub fn root(&self) -> ProjectPath {
        ProjectPath {
            project: (*self).clone(),
            relative_path: Some(("".into(), None)),
        }
    }

    pub fn editor(&self) -> Editor {
        config::editor_for(self.repo_name.as_str()).unwrap_or_else(config::editor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_percent_encoded_task_key_does_not_match() {
        // ProjectKey::parse does not decode percent-encoding; callers that receive
        // percent-encoded input (e.g. HTTP handlers) must decode before calling parse.
        let raw = ProjectKey::parse("temporal:my-branch");
        let encoded = ProjectKey::parse("temporal%3Amy-branch");
        assert_ne!(raw, encoded, "percent-encoded colon must not match raw key");
        assert!(
            raw.branch.is_some(),
            "raw key should parse as task (has branch)"
        );
        assert!(
            encoded.branch.is_none(),
            "encoded key parses as project (no colon found)"
        );
    }

    #[test]
    fn test_as_task() {
        assert_eq!(
            ProjectKey::parse("repo:my-branch").as_task(),
            Some(("repo", "my-branch"))
        );
        assert_eq!(ProjectKey::parse("repo").as_task(), None);
    }
}
