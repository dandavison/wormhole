use clap::builder::ValueHint;
use clap::{Parser, Subcommand};
use clap_complete::engine::{
    ArgValueCompleter, CompletionCandidate, PathCompleter, ValueCompleter,
};
use clap_complete::env::Shells;
use clap_complete::Shell;
use std::io;

use crate::config;
use crate::tty::TerminalHyperlink;

mod doctor;
mod jira;
mod open;
pub mod project;
mod task;
mod util;
use project::ProjectDebug;
use util::*;

fn expand_tilde(input: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    let s = input.to_str()?;
    if s == "~" {
        Some(std::env::var_os("HOME")?)
    } else {
        let rest = s.strip_prefix("~/")?;
        let mut home = std::env::var_os("HOME")?;
        home.push("/");
        home.push(rest);
        Some(home)
    }
}

fn complete_projects(current: &std::ffi::OsStr) -> Vec<CompletionCandidate> {
    let expanded = expand_tilde(current);
    let mut candidates = PathCompleter::any().complete(expanded.as_deref().unwrap_or(current));

    let url = format!("http://127.0.0.1:{}/project/list", config::wormhole_port());
    let response = match ureq::get(&url).call() {
        Ok(r) => match r.into_string() {
            Ok(s) => s,
            Err(_) => return candidates,
        },
        Err(_) => return candidates,
    };
    let json: serde_json::Value = match serde_json::from_str(&response) {
        Ok(v) => v,
        Err(_) => return candidates,
    };
    if let Some(current) = json.get("current").and_then(|v| v.as_array()) {
        for item in current {
            if let Some(key) = item.get("project_key").and_then(|k| k.as_str()) {
                candidates.push(CompletionCandidate::new(key));
            }
        }
    }
    if let Some(available) = json.get("available").and_then(|v| v.as_array()) {
        for item in available {
            if let Some(name) = item.as_str() {
                if !candidates
                    .iter()
                    .any(|c| c.get_value().to_str() == Some(name))
                {
                    candidates.push(CompletionCandidate::new(name));
                }
            }
        }
    }
    candidates
}

#[derive(Parser)]
#[command(name = "wormhole")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum JiraCommand {
    /// Sprint operations
    Sprint {
        #[command(subcommand)]
        command: Option<SprintCommand>,
    },
}

#[derive(Subcommand)]
pub enum SprintCommand {
    /// List sprint issues
    List {
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Show detailed status for each sprint issue
    Show {
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
}

#[derive(Subcommand)]
pub enum ProjectCommand {
    /// List projects (current and available)
    List {
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
        /// List available projects (from search_paths config) instead of current
        #[arg(short, long)]
        available: bool,
        /// Output only project names (for shell completion)
        #[arg(long)]
        name_only: bool,
        /// List only projects with a tmux window
        #[arg(long)]
        active: bool,
        /// List only tasks (projects with a branch)
        #[arg(long)]
        tasks: bool,
        /// List only projects with an editor connected
        #[arg(long)]
        with_editor: bool,
        /// Filter by status (e.g. "done", "in-progress")
        #[arg(long)]
        status: Option<String>,
    },
    /// Switch to the previous project
    Previous {
        /// Which application to focus: editor or terminal
        #[arg(long, value_name = "APP")]
        land_in: Option<String>,
    },
    /// Switch to the next project
    Next {
        /// Which application to focus: editor or terminal
        #[arg(long, value_name = "APP")]
        land_in: Option<String>,
    },
    /// Close projects (editor and terminal windows)
    Close {
        /// Project names (defaults to current project)
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        names: Vec<String>,
        /// Close all open projects
        #[arg(long)]
        all: bool,
        /// Also remove the project (deletes worktree and KV data for tasks)
        #[arg(long)]
        remove: bool,
        /// Prompt before closing each project (RET = close, n = skip); implies --all
        #[arg(short, long)]
        interactive: bool,
    },
    /// Pin current (project, application) state
    Pin,
    /// Show debug information about all projects
    Debug {
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Show project/task info (JIRA, PR, etc.)
    Show {
        /// Project name (defaults to current project)
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        name: Option<String>,
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Send a JSON-RPC message to a project's extension
    Message {
        /// Project name (defaults to current project)
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        name: Option<String>,
        /// JSON-RPC method (e.g. editor/close)
        #[arg(short, long)]
        method: String,
        /// Target role (default: editor)
        #[arg(short, long, default_value = "editor")]
        target: String,
        /// Send to all open projects instead of a single one
        #[arg(long)]
        all: bool,
        /// Project to exclude from --all (repeatable)
        #[arg(short = 'x', long = "exclude", add = ArgValueCompleter::new(complete_projects))]
        exclude: Vec<String>,
    },
    /// Run a command in each project directory
    ForEach {
        /// Only run on tasks (not plain repos)
        #[arg(long)]
        tasks: bool,
        /// Only run on projects with a tmux window
        #[arg(long)]
        active: bool,
        /// Show status of running/recent batches
        #[arg(long)]
        status: bool,
        /// Cancel a running batch
        #[arg(long)]
        cancel: Option<String>,
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
        /// Show progress on stderr
        #[arg(short, long)]
        verbose: bool,
        /// Command to run in each project directory
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Create a task worktree without switching tmux or editor
    Create {
        /// Task (repo:branch or :branch), PR/issue URL, owner/repo#N, PR number (#N), or JIRA key/URL
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        target: String,
        /// Home project for a worktree created from a PR/issue/JIRA reference (or :branch)
        #[arg(short = 'p', long, add = ArgValueCompleter::new(complete_projects))]
        home_project: Option<String>,
        /// Base git ref (branch, tag, or commit) to branch from when creating a new branch
        #[arg(short = 'b', long, value_name = "REF")]
        base: Option<String>,
        /// Show what would be created without creating it
        #[arg(long)]
        dry_run: bool,
        /// Output format: text (default, prints worktree path) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Create projects from current sprint issues
    CreateFromSprint,
    /// Create projects from GitHub PRs requesting your review
    CreateFromReviewRequests {
        /// Show what would be created without actually creating
        #[arg(long)]
        dry_run: bool,
    },
    /// Mark a non-JIRA project as done (JIRA projects get status from JIRA)
    Done {
        /// Project key (defaults to current directory)
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        name: Option<String>,
    },
    /// Hide a project from the dashboard (regardless of status)
    Hide {
        /// Project key (defaults to current directory)
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        name: Option<String>,
    },
    /// Unhide a hidden project / clear local done status
    Reopen {
        /// Project key (defaults to current directory)
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        name: Option<String>,
    },
    /// Rename a repo's directory and its task worktrees (the project must be closed)
    ///
    /// Prints each moved directory as OLD<tab>NEW, for tools that record paths:
    ///   wormhole project rename gitu delta-tui | agent sessions relocate -
    Rename {
        /// Repo to rename
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        name: String,
        /// New directory name
        new_name: String,
        /// Print the moves without making them
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum ServerCommand {
    /// Run server in foreground (used internally by daemon)
    #[command(hide = true)]
    StartForeground,
    /// Start the server daemon (background)
    Start,
    /// Stop the server daemon
    Stop,
    /// Attach to the running server daemon
    Attach,
}

#[derive(Subcommand)]
pub enum Command {
    /// Server daemon operations
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },

    /// Project operations
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },

    /// Open a file, directory, project, task, or PR/issue/JIRA reference
    Open {
        /// Path, project name, task (repo:branch), PR/issue URL, owner/repo#N, PR number (#N), or JIRA key/URL
        #[arg(value_hint = ValueHint::AnyPath, add = ArgValueCompleter::new(complete_projects))]
        target: String,
        /// Which application to focus (only for project/task, not file/directory)
        #[arg(long, value_name = "APP")]
        land_in: Option<String>,
        /// Home project for a worktree created from a PR/issue/JIRA reference
        #[arg(short = 'p', long, add = ArgValueCompleter::new(complete_projects))]
        home_project: Option<String>,
        /// For a PR/issue/JIRA reference, show what would be created without creating it
        #[arg(long)]
        dry_run: bool,
        /// Only open what already exists; never create a task or worktree.
        /// For callers passing text the user did not type, such as a terminal
        /// click target
        #[arg(long)]
        no_create: bool,
        /// Take TARGET to be a project or task name, never a path. For callers
        /// passing a name that may coincide with a relative path
        #[arg(long)]
        project: bool,
    },

    /// Print those of TARGETS that `open --no-create` would open, one per line.
    /// For a terminal deciding which text to offer as a click target
    Openable {
        #[arg(value_name = "TARGET", required = true)]
        targets: Vec<String>,
    },

    /// Key-value storage operations
    Kv {
        #[command(subcommand)]
        command: KvCommand,
    },

    /// JIRA operations
    Jira {
        #[command(subcommand)]
        command: JiraCommand,
    },

    /// Generate shell completions
    Completion {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: Shell,
    },

    /// Kill tmux session and clean up
    Kill,

    /// Diagnostic commands
    Doctor {
        #[command(subcommand)]
        command: DoctorCommand,
    },

    /// Agent conversation operations
    Conversations {
        #[command(subcommand)]
        command: ConversationsCommand,
    },

    /// Refresh in-memory data from external sources
    Refresh,

    /// Show or switch the active editor (global, in-memory)
    Editor {
        /// Editor to switch to (cursor, code, code-insiders, emacs, idea,
        /// pycharm, pycharm-ce, none). Omit to show the current editor.
        name: Option<String>,
    },

    /// Show or switch the active terminal (global, in-memory)
    Terminal {
        /// Terminal to switch to (tmux, rex, wezterm, or toggle). Omit to show
        /// the current terminal.
        name: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum ConversationsCommand {
    /// Sync agent conversations to searchable text files
    Sync {
        /// Only sync conversations for these projects (repeatable)
        #[arg(short, long, add = ArgValueCompleter::new(complete_projects))]
        project: Vec<String>,
        /// Only include conversations newer than this duration (e.g. 2w, 3d, 1m)
        #[arg(short, long)]
        since: Option<String>,
        /// Delete synced files no current transcript maps to (orphans)
        #[arg(long)]
        prune: bool,
        /// With --prune, report what would be pruned without deleting
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum DoctorCommand {
    /// Report on persisted wormhole data (worktrees, KV files on disk)
    PersistedData {
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// List open editor windows
    ListEditorWindows {
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Close editor windows by project key (works without focusing them)
    CloseEditorWindows {
        /// Project keys to close (e.g. repo:branch)
        #[arg(add = ArgValueCompleter::new(complete_projects))]
        keys: Vec<String>,
        /// Close all stranded windows (open, but extension not polling)
        #[arg(long)]
        stranded: bool,
        /// Show what would be closed without closing
        #[arg(long)]
        dry_run: bool,
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Conform task worktrees to desired state (gitdir links, worktree_links symlinks, upstream tracking)
    Conform {
        /// Show what would be done without making changes
        #[arg(long)]
        dry_run: bool,
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
}

#[derive(Subcommand)]
pub enum KvCommand {
    /// Get a value
    Get {
        /// Project name
        project: String,
        /// Key name
        key: String,
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
    /// Set a value
    Set {
        /// Project name
        project: String,
        /// Key name
        key: String,
        /// Value to set
        value: String,
    },
    /// Delete a key (use --all to delete it from every project)
    Delete {
        /// Project name (omit when using --all)
        project: Option<String>,
        /// Key name
        key: Option<String>,
        /// Delete the key from every project (e.g. clear `land-in` pins)
        #[arg(long)]
        all: bool,
    },
    /// List all KV pairs for a project
    List {
        /// Project name (optional, lists all if omitted)
        project: Option<String>,
        /// Output format: text (default) or json
        #[arg(short, long, default_value = "text")]
        output: String,
    },
}

pub fn run(command: Command) -> Result<(), String> {
    let client = Client::new();

    match command {
        Command::Server { command } => match command {
            ServerCommand::StartForeground => {
                unreachable!("StartForeground command should be handled in main")
            }
            ServerCommand::Start => {
                let port = crate::config::wormhole_port();
                let d = wormhole::daemon::daemon_for_port(port);
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let mut owned_envs: Vec<(&str, String)> = Vec::new();
                if matches!(
                    crate::config::terminal(),
                    crate::terminal::Terminal::Alacritty { tmux: true }
                ) {
                    let tmux_env = std::env::var("TMUX")
                        .map_err(|_| "TMUX env var not set - run from within tmux")?;
                    owned_envs.push(("WORMHOLE_TMUX", tmux_env));
                }
                for key in ["WORMHOLE_TERMINAL", "WORMHOLE_REX_BIN", "WORMHOLE_REX_SERVER"] {
                    if let Ok(val) = std::env::var(key) {
                        owned_envs.push((key, val));
                    }
                }
                let env_refs: Vec<(&str, &str)> =
                    owned_envs.iter().map(|(k, v)| (*k, v.as_str())).collect();
                d.start(
                    exe.to_str().ok_or("invalid exe path")?,
                    Some(port),
                    None,
                    &env_refs,
                )?;
                println!("wormhole started (port {port})");
                Ok(())
            }
            ServerCommand::Stop => {
                let port = crate::config::wormhole_port();
                wormhole::daemon::daemon_for_port(port).stop();
                println!("wormhole stopped (port {port})");
                Ok(())
            }
            ServerCommand::Attach => {
                let port = crate::config::wormhole_port();
                let d = wormhole::daemon::daemon_for_port(port);
                if d.is_running() {
                    d.attach()
                } else {
                    Err(format!("wormhole not running (port {port})"))
                }
            }
        },

        Command::Project { command } => match command {
            ProjectCommand::List {
                output,
                available,
                name_only,
                active,
                tasks,
                with_editor,
                status,
            } => {
                let mut query_parts = vec![];
                if active {
                    query_parts.push("active=true");
                }
                if tasks {
                    query_parts.push("tasks=true");
                }
                if with_editor {
                    query_parts.push("with-editor=true");
                }
                let path = if query_parts.is_empty() {
                    "/project/list".to_string()
                } else {
                    format!("/project/list?{}", query_parts.join("&"))
                };
                let response = client.get(&path)?;
                if output == "json" {
                    println!("{}", response);
                } else if let Ok(json) = serde_json::from_str::<serde_json::Value>(&response) {
                    if available {
                        if let Some(avail) = json.get("available").and_then(|v| v.as_array()) {
                            for item in avail {
                                if let Some(name) = item.as_str() {
                                    println!(
                                        "{}",
                                        crate::project::ProjectKey::parse(name).hyperlink()
                                    );
                                }
                            }
                        }
                    } else if let Some(current) = json.get("current").and_then(|v| v.as_array()) {
                        let mut sorted = current.clone();
                        if let Some(ref s) = status {
                            let s_lower = s.to_lowercase();
                            sorted.retain(|item| {
                                item.get("kv")
                                    .and_then(|kv| kv.get("status"))
                                    .and_then(|v| v.as_str())
                                    .is_some_and(|st| st.to_lowercase() == s_lower)
                            });
                        }
                        sorted.sort_by(|a, b| {
                            let a_key = a.get("project_key").and_then(|k| k.as_str()).unwrap_or("");
                            let b_key = b.get("project_key").and_then(|k| k.as_str()).unwrap_or("");
                            a_key.cmp(b_key)
                        });
                        for item in &sorted {
                            if name_only {
                                if let Some(key) = item.get("project_key").and_then(|k| k.as_str())
                                {
                                    println!("{}", key);
                                }
                            } else {
                                println!("{}", project::render_project_item(item));
                            }
                        }
                    }
                }
                Ok(())
            }
            ProjectCommand::Previous { land_in } => {
                let query = build_query(&land_in, &None);
                client.get(&format!("/project/previous{}", query))?;
                Ok(())
            }
            ProjectCommand::Next { land_in } => {
                let query = build_query(&land_in, &None);
                client.get(&format!("/project/next{}", query))?;
                Ok(())
            }
            ProjectCommand::Close {
                names,
                all,
                remove,
                interactive,
            } => {
                let all = all || interactive;
                let remove_query = if remove { "?remove=true" } else { "" };
                if all && !interactive {
                    client.post(&format!("/project/close-all{}", remove_query))?;
                    return Ok(());
                }
                let candidates = if all {
                    project::active_project_keys(&client)?
                } else if names.is_empty() {
                    vec![std::env::current_dir()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default()]
                } else {
                    names
                };
                let targets = if interactive {
                    project::prompt_close_targets(candidates, remove)?
                } else {
                    candidates
                };
                project::submit_close(&client, &targets, remove_query)
            }
            ProjectCommand::Pin => {
                client.post("/project/pin")?;
                Ok(())
            }
            ProjectCommand::Debug { output } => {
                let response = client.get("/project/debug")?;
                if output == "json" {
                    println!("{}", response);
                } else {
                    let projects: Vec<ProjectDebug> = serde_json::from_str(&response)
                        .map_err(|e| format!("Failed to parse debug response: {}", e))?;
                    for p in &projects {
                        println!("{}", p.render_terminal());
                    }
                }
                Ok(())
            }
            ProjectCommand::ForEach {
                tasks,
                active,
                status,
                cancel,
                output,
                verbose,
                command,
            } => project::for_each(
                &client, tasks, active, status, cancel, &command, &output, verbose,
            ),
            ProjectCommand::Show { name, output } => {
                let path = match name {
                    Some(n) => format!("/project/show/{}", n),
                    None => {
                        let cwd = std::env::current_dir()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        format!("/project/show/{}", cwd)
                    }
                };
                let response = client.get(&path)?;
                if output == "json" {
                    println!("{}", response);
                } else {
                    let info: crate::status::ProjectInfo =
                        serde_json::from_str(&response).map_err(|e| e.to_string())?;
                    println!("{}", project::render_project_info(&info));
                }
                Ok(())
            }
            ProjectCommand::Message {
                name,
                method,
                target,
                all,
                exclude,
            } => {
                let body = serde_json::json!({
                    "target": target,
                    "message": {
                        "jsonrpc": "2.0",
                        "method": method,
                    }
                });
                let names = if all {
                    project::active_project_keys(&client)?
                        .into_iter()
                        .filter(|n| !exclude.contains(n))
                        .collect()
                } else {
                    vec![name.unwrap_or_else(|| {
                        std::env::current_dir()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default()
                    })]
                };
                for name in names {
                    client.post_json(&format!("/project/messages/{}", name), &body)?;
                }
                Ok(())
            }
            ProjectCommand::Create {
                target,
                home_project,
                base,
                dry_run,
                output,
            } => task::project_create(&client, &target, home_project, base, dry_run, &output),
            ProjectCommand::CreateFromSprint => task::task_create_from_sprint(&client),
            ProjectCommand::CreateFromReviewRequests { dry_run } => {
                task::task_create_from_review_requests(&client, dry_run)
            }
            ProjectCommand::Done { name } => {
                let name = resolve_name(name);
                client.kv_set(&name, "status", "done")?;
                Ok(())
            }
            ProjectCommand::Hide { name } => {
                let name = resolve_name(name);
                client.kv_set(&name, "visibility", "hidden")?;
                Ok(())
            }
            ProjectCommand::Reopen { name } => {
                let name = resolve_name(name);
                client.kv_delete(&name, "visibility")?;
                client.kv_delete(&name, "status")?;
                Ok(())
            }
            ProjectCommand::Rename {
                name,
                new_name,
                dry_run,
            } => project::rename(&name, &new_name, dry_run),
        },

        Command::Open {
            target,
            land_in,
            home_project,
            dry_run,
            no_create,
            project,
        } => open::run(
            &client,
            &target,
            land_in,
            home_project,
            dry_run,
            no_create,
            project,
        ),

        Command::Openable { targets } => open::openable(&client, &targets),

        Command::Kv { command } => match command {
            KvCommand::Get {
                project,
                key,
                output,
            } => {
                let response = client.kv_get(&project, &key);
                let kv = project::KvValue {
                    project: project.clone(),
                    key: key.clone(),
                    value: response.ok(),
                };
                if output == "json" {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&kv).map_err(|e| e.to_string())?
                    );
                } else {
                    println!("{}", kv.render_terminal());
                }
                Ok(())
            }
            KvCommand::Set {
                project,
                key,
                value,
            } => {
                client.kv_set(&project, &key, &value)?;
                Ok(())
            }
            KvCommand::Delete { project, key, all } => {
                if all {
                    let kv_key = key.or(project).ok_or(
                        "Specify the key to delete, e.g. `wormhole kv delete --all land-in`",
                    )?;
                    let response = client.delete(&format!("/kv-all/{}", kv_key))?;
                    let v: serde_json::Value =
                        serde_json::from_str(&response).map_err(|e| e.to_string())?;
                    let n = v["cleared"].as_array().map_or(0, |a| a.len());
                    println!("Cleared '{}' from {} project(s)", kv_key, n);
                } else {
                    let project = project.ok_or("Specify a project, or use --all")?;
                    let key = key.ok_or("Specify a key")?;
                    client.kv_delete(&project, &key)?;
                }
                Ok(())
            }
            KvCommand::List { project, output } => {
                let response = match &project {
                    Some(p) => client.kv_list(p)?,
                    None => client.get("/kv")?,
                };
                if output == "json" {
                    println!("{}", response);
                } else {
                    // Parse JSON and render text
                    if let Ok(kv) =
                        serde_json::from_str::<std::collections::HashMap<String, String>>(&response)
                    {
                        for (k, v) in &kv {
                            println!("{}: {}", k, v);
                        }
                    } else {
                        println!("{}", response);
                    }
                }
                Ok(())
            }
        },

        Command::Jira { command } => match command {
            JiraCommand::Sprint { command } => match command {
                None => jira::sprint_list(&client, "text"),
                Some(SprintCommand::List { output }) => jira::sprint_list(&client, &output),
                Some(SprintCommand::Show { output }) => jira::sprint_show(&client, &output),
            },
        },

        Command::Completion { shell } => print_completion(shell),

        Command::Kill => {
            let _ = std::fs::remove_file("/tmp/wormhole.env");
            std::process::Command::new("tmux")
                .args(["kill-session"])
                .status()
                .map_err(|e| format!("Failed to kill tmux session: {}", e))?;
            Ok(())
        }

        Command::Doctor { command } => match command {
            DoctorCommand::PersistedData { output } => {
                doctor::doctor_persisted_data(&client, &output)
            }
            DoctorCommand::ListEditorWindows { output } => {
                doctor::doctor_list_editor_windows(&client, &output)
            }
            DoctorCommand::CloseEditorWindows {
                keys,
                stranded,
                dry_run,
                output,
            } => doctor::doctor_close_editor_windows(&client, keys, stranded, dry_run, &output),
            DoctorCommand::Conform { dry_run, output } => {
                doctor::doctor_conform(&client, dry_run, &output)
            }
        },

        Command::Conversations { command } => match command {
            ConversationsCommand::Sync {
                project,
                since,
                prune,
                dry_run,
            } => {
                let mut params = Vec::new();
                if !project.is_empty() {
                    params.push(format!("project={}", project.join(",")));
                }
                if let Some(ref s) = since {
                    params.push(format!("since={}", s));
                }
                if prune {
                    params.push("prune=true".to_string());
                }
                if dry_run {
                    params.push("dry-run=true".to_string());
                }
                let query = if params.is_empty() {
                    String::new()
                } else {
                    format!("?{}", params.join("&"))
                };
                let response = client.post(&format!("/conversations/sync{}", query))?;
                let result: crate::conversations::SyncResult =
                    serde_json::from_str(&response).map_err(|e| e.to_string())?;
                eprintln!(
                    "Synced {} conversations ({} unchanged)",
                    result.synced, result.skipped
                );
                if prune {
                    let verb = if dry_run { "Would prune" } else { "Pruned" };
                    eprintln!("{} {} orphaned files", verb, result.pruned);
                    for f in &result.pruned_files {
                        eprintln!("  {}", f);
                    }
                }
                println!("{}", result.output_dir);
                Ok(())
            }
        },

        Command::Refresh => {
            client.post("/project/refresh")?;
            Ok(())
        }

        Command::Editor { name } => {
            let response = match name {
                Some(name) => client.post(&format!("/editor/set/{}", name))?,
                None => client.get("/editor")?,
            };
            println!("{}", response.trim());
            Ok(())
        }

        Command::Terminal { name } => {
            match name.as_deref() {
                None => {
                    let response = client.get("/terminal")?;
                    println!("{}", response.trim());
                }
                Some("toggle") => {
                    let response = client.post("/terminal/toggle")?;
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&response) {
                        if let Some(t) = json.get("terminal").and_then(|v| v.as_str()) {
                            println!("{t}");
                            return Ok(());
                        }
                    }
                    println!("{}", response.trim());
                }
                Some(name) => {
                    let response = client.post(&format!("/terminal/set/{}", name))?;
                    println!("{}", response.trim());
                }
            }
            Ok(())
        }
    }
}

/// The registration script for the dynamic completer, which is also what
/// `COMPLETE=<shell> wormhole` prints, plus wormhole's own zsh additions. The
/// completer is invoked as `wormhole`, so the script keeps working when the
/// binary is rebuilt or moved, unlike the `current_exe()` path clap uses.
fn print_completion(shell: Shell) -> Result<(), String> {
    let name = shell.to_string();
    let shells = Shells::builtins();
    let completer = shells
        .completer(&name)
        .ok_or_else(|| format!("no dynamic completer for {}", name))?;
    completer
        .write_registration(
            "COMPLETE",
            "wormhole",
            "wormhole",
            "wormhole",
            &mut io::stdout(),
        )
        .map_err(|e| e.to_string())?;
    if shell == Shell::Zsh {
        print!("{}", ZSH_ADDITIONS);
    }
    Ok(())
}

/// Sourced after the clap-generated completer, so that this `compdef` wins.
/// Aliases (`w`, `wo`) need no `compdef` of their own: zsh expands the alias
/// and dispatches on the expansion.
const ZSH_ADDITIONS: &str = r#"
# Expand a leading ~ before the binary sees it. Without this, PathCompleter
# gets the literal "~", which matches no path, and the absolute-path candidates
# it returns for "~/foo" do not prefix-match the word the user typed.
function _wormhole_complete() {
    if [[ $words[$CURRENT] == \~ || $words[$CURRENT] == \~/* ]]; then
        words[$CURRENT]=${words[$CURRENT]/#\~/$HOME}
        PREFIX=${PREFIX/#\~/$HOME}
    fi
    _clap_dynamic_completer_wormhole "$@"
}

compdef _wormhole_complete wormhole
"#;

fn resolve_name(name: Option<String>) -> String {
    name.unwrap_or_else(|| {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    })
}
