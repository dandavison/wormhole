use regex::Regex;

use crate::{git, hammerspoon, project::Project, rex, tmux, wezterm};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Terminal {
    Wezterm,
    Alacritty { tmux: bool },
    Rex,
}
use Terminal::*;

impl Terminal {
    pub fn from_name(name: &str) -> Result<Self, String> {
        match name.to_lowercase().as_str() {
            "rex" => Ok(Rex),
            "tmux" | "alacritty" => Ok(Alacritty { tmux: true }),
            "wezterm" => Ok(Wezterm),
            other => Err(format!(
                "Unknown terminal {other:?}: expected \"tmux\", \"rex\", or \"wezterm\""
            )),
        }
    }

    pub fn exists(&self, project: &Project) -> bool {
        match self {
            Alacritty { tmux: true } => tmux::exists(project),
            Rex => rex::exists(project),
            _ => unimplemented!(),
        }
    }

    pub fn project_directories(&self) -> Vec<String> {
        match self {
            Alacritty { tmux: true } => tmux::project_directories(),
            Rex => rex::project_directories(),
            _ => unimplemented!(),
        }
    }

    pub fn window_names(&self) -> Vec<String> {
        match self {
            Alacritty { tmux: true } => tmux::window_names(),
            Rex => rex::window_names(),
            _ => unimplemented!(),
        }
    }

    pub fn visible_pane_directories(&self) -> Vec<String> {
        match self {
            Alacritty { tmux: true } => tmux::visible_pane_directories(),
            Rex => rex::visible_pane_directories(),
            _ => unimplemented!(),
        }
    }

    /// Open the project's window/session, and make it the one in view if `select`.
    pub fn open(&self, project: &Project, select: bool) -> Result<(), String> {
        match self {
            Wezterm => wezterm::open(project, select),
            Alacritty { tmux: true } => tmux::open(project, select),
            Rex => rex::open(project, select),
            _ => unimplemented!(),
        }
    }

    pub fn close(&self, project: &Project) {
        match self {
            Alacritty { tmux: true } => tmux::close(project),
            Rex => rex::close(project),
            _ => unimplemented!(),
        }
    }

    pub fn run_in_pane(&self, project: &Project, cwd: &str, cmd: &str) {
        match self {
            Alacritty { tmux: true } => tmux::run_in_pane(project, cwd, cmd),
            Rex => rex::run_in_pane(project, cwd, cmd),
            _ => unimplemented!(),
        }
    }

    pub fn focus_pane_running(&self, project: &Project, cmd: &str) -> bool {
        match self {
            Alacritty { tmux: true } => tmux::focus_pane_running(project, cmd),
            Rex => rex::focus_pane_running(project, cmd),
            _ => unimplemented!(),
        }
    }

    pub fn focus_pane_with_pid(&self, pid: u32) -> bool {
        match self {
            Alacritty { tmux: true } => tmux::focus_pane_with_pid(pid),
            Rex => rex::focus_pane_with_pid(pid),
            _ => unimplemented!(),
        }
    }

    pub fn display_message(&self, message: &str) {
        match self {
            Alacritty { tmux: true } => tmux::display_message(message),
            Rex => rex::display_message(message),
            _ => unimplemented!(),
        }
    }

    pub fn focus(&self) {
        if crate::config::editor().is_none() {
            return;
        }
        hammerspoon::launch_or_focus(self.application_name())
    }

    pub fn application_name(&self) -> &'static str {
        match self {
            Wezterm => "Wezterm",
            Alacritty { tmux: _ } => "Alacritty",
            Rex => "Rex",
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Wezterm => "wezterm",
            Alacritty { tmux: _ } => "tmux",
            Rex => "rex",
        }
    }

    pub fn toggled(&self) -> Self {
        match self {
            Rex => Alacritty { tmux: true },
            _ => Rex,
        }
    }
}

pub struct ShellEnvVars {
    pub project_name: String,
    pub project_dir: String,
    pub jira_url: String,
    pub github_repo: String,
    pub github_pr_url: String,
}

pub fn shell_env_vars(project: &Project) -> ShellEnvVars {
    let jira_url = jira_url_for_name(project.repo_name.as_str()).unwrap_or_default();
    let github_repo = project
        .cached
        .github_repo
        .clone()
        .or_else(|| git::github_repo_from_remote(&project.repo_path))
        .unwrap_or_default();
    // Cached-only: the shell/prompt path (hit on every new tmux pane) must never
    // do network I/O. cached.pr is populated by `wormhole refresh`.
    let github_pr_url = project
        .cached
        .pr
        .as_ref()
        .map(|pr| pr.url.clone())
        .unwrap_or_default();
    ShellEnvVars {
        project_name: project.repo_name.to_string(),
        project_dir: project.working_tree().to_string_lossy().to_string(),
        jira_url,
        github_repo,
        github_pr_url,
    }
}

pub fn shell_env_code(project: &Project) -> String {
    let vars = shell_env_vars(project);
    format!(
        "export WORMHOLE_PROJECT_NAME='{}' WORMHOLE_PROJECT_DIR='{}' WORMHOLE_JIRA_URL='{}' WORMHOLE_GITHUB_REPO='{}' WORMHOLE_GITHUB_PR_URL='{}'",
        vars.project_name,
        vars.project_dir,
        vars.jira_url,
        vars.github_repo,
        vars.github_pr_url,
    )
}

fn jira_url_for_name(name: &str) -> Option<String> {
    let jira_key_re = Regex::new(r"^([A-Z]+-\d+)").ok()?;
    let key = jira_key_re.captures(name)?.get(1)?.as_str();
    let instance = std::env::var("JIRA_INSTANCE").ok()?;
    Some(format!("https://{}.atlassian.net/browse/{}", instance, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jira_url_for_name_with_suffix() {
        std::env::set_var("JIRA_INSTANCE", "testinst");
        let url = jira_url_for_name("ACT-108-some-description");
        assert_eq!(
            url,
            Some("https://testinst.atlassian.net/browse/ACT-108".to_string())
        );
    }

    #[test]
    fn test_jira_url_for_name_bare_key() {
        std::env::set_var("JIRA_INSTANCE", "testinst");
        let url = jira_url_for_name("ACT-108");
        assert_eq!(
            url,
            Some("https://testinst.atlassian.net/browse/ACT-108".to_string())
        );
    }

    #[test]
    fn test_jira_url_for_name_not_jira() {
        std::env::set_var("JIRA_INSTANCE", "testinst");
        assert_eq!(jira_url_for_name("wormhole"), None);
        assert_eq!(jira_url_for_name("temporal"), None);
    }

    #[test]
    fn test_terminal_from_name() {
        assert_eq!(Terminal::from_name("rex").unwrap(), Terminal::Rex);
        assert_eq!(
            Terminal::from_name("tmux").unwrap(),
            Terminal::Alacritty { tmux: true }
        );
        assert!(Terminal::from_name("unknown").is_err());
        assert_eq!(Terminal::Rex.application_name(), "Rex");
    }

    #[test]
    fn test_terminal_name_and_toggle() {
        assert_eq!(Terminal::Rex.name(), "rex");
        assert_eq!(Terminal::Alacritty { tmux: true }.name(), "tmux");
        assert_eq!(
            Terminal::Alacritty { tmux: true }.toggled(),
            Terminal::Rex
        );
        assert_eq!(
            Terminal::Rex.toggled(),
            Terminal::Alacritty { tmux: true }
        );
    }
}
