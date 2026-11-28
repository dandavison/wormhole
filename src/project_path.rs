use std::path::PathBuf;
use std::thread;

use crate::project::ProjectKey;
use crate::projects::{self, Mutation, Projects};
use crate::util::warn;
use crate::wormhole::LandIn;
use crate::{config, editor, hammerspoon, project::Project};
use crate::{ps, util};
use regex::Regex;

#[derive(Clone, Debug)]
pub struct ProjectPath {
    pub project: Project,
    pub relative_path: Option<(PathBuf, Option<usize>)>,
}

impl ProjectPath {
    pub fn open(&self, mutation: Mutation, land_in: Option<LandIn>) {
        self.open_with_options(mutation, land_in);
    }

    pub fn open_with_options(&self, mutation: Mutation, land_in: Option<LandIn>) {
        let mut projects = projects::lock();
        let current_app = if projects.current().is_some() {
            Some(hammerspoon::current_application())
        } else {
            None
        };
        let project = self.project.clone();
        let is_already_open = project.is_open();
        // navigate() pre-rotates the ring then calls us with Mutation::None;
        // only inherit focus from the current app for explicit opens.
        let is_explicit_switch = !matches!(mutation, Mutation::None);
        // The editor is the nullable upper row of the grid: absent unless a pin
        // (or explicit --land-in) opts into it. With nothing specified, default
        // to terminal-only — a pure tmux spawn, no editor, no workspace file.
        let land_in = land_in
            .or_else(|| crate::wormhole::parse_land_in(self.project.kv.get("land-in")))
            .or_else(|| {
                if is_already_open && is_explicit_switch {
                    current_app.map(LandIn::from)
                } else {
                    None
                }
            })
            .or(Some(LandIn::TerminalOnly));
        let skip_editor = matches!(
            land_in,
            Some(LandIn::TerminalOnly) | Some(LandIn::Background)
        );
        if !is_already_open && !skip_editor {
            editor::open_workspace(&project);
        }
        if !matches!(land_in, Some(LandIn::Background)) {
            projects.apply(mutation, &self.project.store_key());
        }
        if util::debug() {
            projects.print();
        }
        drop(projects);
        let select = !matches!(land_in, Some(LandIn::Background));
        let open_terminal = move || {
            config::TERMINAL
                .open(&project, select)
                .unwrap_or_else(|err| {
                    warn(&format!(
                        "Error opening {} in terminal: {}",
                        &project.repo_name, err
                    ))
                })
        };

        if skip_editor {
            open_terminal();
            if matches!(land_in, Some(LandIn::TerminalOnly)) {
                config::TERMINAL.focus();
            }
            return;
        }

        let project_path = self.clone();
        let open_editor = move || {
            editor::open_path(&project_path).unwrap_or_else(|err| {
                warn(&format!(
                    "Error opening {:?} in editor: {}",
                    project_path.relative_path, err
                ))
            });
        };

        match &land_in {
            Some(LandIn::Editor) => {
                open_terminal();
                open_editor();
                config::editor().focus();
            }
            _ => {
                let terminal_thread = thread::spawn(open_terminal);
                let editor_thread = thread::spawn(open_editor);
                terminal_thread.join().unwrap();
                editor_thread.join().unwrap();
                thread::sleep(std::time::Duration::from_millis(100));
                config::editor().focus();
            }
        }
    }

    pub fn from_absolute_path(
        path: &str,
        line: Option<usize>,
        projects: &Projects,
    ) -> Option<Self> {
        let (path, line) = resolve_file_path(path, line);
        if let Some(project) = projects.by_path(&path) {
            Some(ProjectPath {
                project: project.clone(),
                relative_path: Some((path, line)),
            })
        } else {
            let keys: Vec<_> = projects.keys().iter().map(|k| k.to_string()).collect();
            warn(&format!(
                "Path {} doesn't correspond to a project.\n Projects are {}",
                path.to_string_lossy(),
                keys.join(", ")
            ));
            None
        }
    }

    pub fn from_github_url(path: &str, line: Option<usize>, projects: &Projects) -> Option<Self> {
        let re = Regex::new(r"/([^/]+)/([^/]+)/blob/([^?]+)").unwrap();
        let Some(captures) = re.captures(path) else {
            warn(&format!("Not a github URL: {}", path));
            return None;
        };
        ps!("Handling as github URL");
        let repo = captures.get(2).unwrap().as_str();
        let rest = captures.get(3).unwrap().as_str();

        // The branch ref may contain `/`, so we can't split rest on `/` blindly.
        // Find the worktree (task) for `repo` whose branch is the longest prefix
        // of `rest`. Falls back to the non-task project if none matches, splitting
        // at the first `/` (assumes a single-segment ref like `main`).
        let task_match = projects
            .all()
            .into_iter()
            .filter(|p| p.repo_name.as_str() == repo)
            .filter_map(|p| {
                let branch = p.branch.as_ref()?.as_str();
                let suffix = rest
                    .strip_prefix(branch)
                    .and_then(|s| s.strip_prefix('/'))?;
                Some((p.clone(), suffix.to_string()))
            })
            .max_by_key(|(p, _)| p.branch.as_ref().map(|b| b.as_str().len()).unwrap_or(0));

        let (project, file_path) = if let Some((project, suffix)) = task_match {
            (project, suffix)
        } else if let Some(project) = projects.by_key(&ProjectKey::project(repo)) {
            let suffix = rest.split_once('/').map(|(_, s)| s).unwrap_or("");
            (project, suffix.to_string())
        } else {
            warn(&format!("No such repo: {}", repo));
            return None;
        };

        ps!(
            "path: {} line: {:?} repo: {} branch: {:?}",
            file_path,
            line,
            repo,
            project.branch
        );
        Some(ProjectPath {
            project,
            relative_path: Some((PathBuf::from(file_path), line)),
        })
    }

    pub fn absolute_path(&self) -> PathBuf {
        let base = self
            .project
            .worktree_path()
            .unwrap_or_else(|| self.project.repo_path.clone());
        base.join(
            self.relative_path
                .as_ref()
                .and_then(|(p, _)| p.to_str())
                .unwrap_or(""),
        )
    }
}

/// Parse the `/file/` remainder into an absolute path and optional line.
///
/// The endpoint carries an absolute filesystem path, so wormhole URLs read
/// `/file//Users/x` (the second slash is the path's own leading slash). A
/// `//`->`/` collapse anywhere between the link and the server — common in
/// terminals, URL handlers, and proxies — delivers `/file/Users/x`, leaving a
/// relative remainder after the prefix strip. Restore the leading slash so the
/// path resolves against a project rather than the server's working directory.
fn resolve_file_path(raw: &str, line: Option<usize>) -> (PathBuf, Option<usize>) {
    let re = Regex::new(r"^(.*):([^:]*)$").unwrap();
    let (path, line) = if let Some(captures) = re.captures(raw) {
        let line = captures.get(2).unwrap().as_str().parse::<usize>().ok();
        (PathBuf::from(captures.get(1).unwrap().as_str()), line)
    } else {
        (PathBuf::from(raw), line)
    };
    let path = if path.is_absolute() {
        path
    } else {
        PathBuf::from("/").join(path)
    };
    (path, line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_leading_slash_when_collapsed() {
        let (path, line) = resolve_file_path(
            "Users/dan/src/temporal-all/repos/temporal/chasm/lib/activity/activity.go",
            Some(1),
        );
        assert_eq!(
            path,
            PathBuf::from(
                "/Users/dan/src/temporal-all/repos/temporal/chasm/lib/activity/activity.go"
            )
        );
        assert_eq!(line, Some(1));
    }

    #[test]
    fn leaves_absolute_path_unchanged() {
        let (path, line) = resolve_file_path("/Users/dan/src/wormhole/src/main.rs", None);
        assert_eq!(path, PathBuf::from("/Users/dan/src/wormhole/src/main.rs"));
        assert_eq!(line, None);
    }

    #[test]
    fn parses_trailing_line_suffix() {
        let (path, line) = resolve_file_path("Users/dan/src/wormhole/src/main.rs:42", None);
        assert_eq!(path, PathBuf::from("/Users/dan/src/wormhole/src/main.rs"));
        assert_eq!(line, Some(42));
    }
}
