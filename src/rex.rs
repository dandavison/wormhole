use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::config::{self, Split};
use crate::hammerspoon;
use crate::project::Project;
use crate::terminal::{shell_env_vars, ShellEnvVars};
use crate::util::{get_stdout, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub foreground_pid: Option<u32>,
    pub foreground_name: Option<String>,
    pub foreground_cwd: Option<String>,
    pub all_pids: Vec<u32>,
}

#[derive(Deserialize)]
struct SessionsResponse {
    #[serde(default)]
    sessions: Vec<SessionEntry>,
}

#[derive(Deserialize)]
struct SessionEntry {
    session_id: String,
    #[serde(default)]
    label: String,
}

pub fn parse_sessions_json(json: &str) -> Result<Vec<Session>, String> {
    let resp: SessionsResponse =
        serde_json::from_str(json).map_err(|e| format!("Failed to parse `rex ls --json`: {e}"))?;
    Ok(resp
        .sessions
        .into_iter()
        .map(|s| Session {
            id: s.session_id,
            label: s.label,
        })
        .collect())
}

#[derive(Deserialize)]
struct ClientsResponse {
    #[serde(default)]
    clients: Vec<ClientEntry>,
}

#[derive(Deserialize)]
struct ClientEntry {
    client_id: String,
    #[serde(default)]
    connection_state: String,
    info: Option<ClientInfo>,
}

#[derive(Deserialize)]
struct ClientInfo {
    #[serde(default)]
    kind: String,
}

pub fn find_app_client_id(json: &str) -> Result<String, String> {
    let resp: ClientsResponse = serde_json::from_str(json)
        .map_err(|e| format!("Failed to parse `rex client ls --json`: {e}"))?;
    resp.clients
        .into_iter()
        .find(|c| {
            c.connection_state == "connected"
                && c.info.as_ref().is_some_and(|i| i.kind == "app")
        })
        .map(|c| c.client_id)
        .ok_or_else(|| {
            "No connected Rex app client found. Open Rex.app and enable Remote Control in Settings."
                .to_string()
        })
}

pub fn parse_split_ratio(size: Option<&str>) -> Result<Option<u8>, String> {
    let Some(size) = size else {
        return Ok(None);
    };
    let Some(pct_str) = size.strip_suffix('%') else {
        return Err(format!(
            "Invalid project_layout size {size:?} for Rex: Rex only supports percentage sizes (e.g. \"30%\"), not cell counts"
        ));
    };
    let pct: u8 = pct_str.parse().map_err(|_| {
        format!("Invalid project_layout size {size:?} for Rex: expected a percentage from 1% to 99%")
    })?;
    if !(1..=99).contains(&pct) {
        return Err(format!(
            "Invalid project_layout size {size:?} for Rex: percentage must be between 1% and 99%"
        ));
    }
    Ok(Some(pct))
}

#[derive(Deserialize)]
struct CreatedSessionResponse {
    session_id: String,
    #[serde(default)]
    initial_windows: Vec<InitialWindow>,
}

#[derive(Deserialize)]
struct InitialWindow {
    #[serde(default)]
    block_ids: Vec<String>,
}

pub fn parse_created_session_json(json: &str) -> Result<(String, Option<String>), String> {
    let resp: CreatedSessionResponse = serde_json::from_str(json)
        .map_err(|e| format!("Failed to parse `rex new --json`: {e}"))?;
    let first_block = resp
        .initial_windows
        .into_iter()
        .flat_map(|w| w.block_ids)
        .next();
    Ok((resp.session_id, first_block))
}

#[derive(Deserialize)]
struct SplitResponse {
    #[serde(default)]
    block_ids: Vec<String>,
}

#[derive(Deserialize)]
struct SessionInspectResponse {
    #[serde(default)]
    windows: Vec<InspectWindow>,
}

const DELTA_TAB_LABEL: &str = "delta";

#[derive(Deserialize)]
struct InspectWindow {
    #[serde(default)]
    label: String,
    #[serde(default)]
    layers: Vec<InspectLayer>,
}

#[derive(Deserialize)]
struct InspectLayer {
    #[serde(default)]
    blocks: Vec<InspectBlock>,
}

#[derive(Deserialize)]
struct InspectBlock {
    block_id: String,
    #[serde(default)]
    creator_name: String,
}

#[derive(Deserialize)]
struct ProcessResponse {
    child: Option<ProcessEntry>,
    foreground: Option<ForegroundProcessEntry>,
    #[serde(default)]
    ancestors: Vec<ProcessEntry>,
}

#[derive(Deserialize)]
struct ProcessEntry {
    pid: u32,
}

#[derive(Deserialize)]
struct ForegroundProcessEntry {
    pid: u32,
    #[serde(default)]
    name: String,
    cwd: Option<String>,
}

pub fn parse_process_json(json: &str) -> Result<ProcessInfo, String> {
    let resp: ProcessResponse = serde_json::from_str(json)
        .map_err(|e| format!("Failed to parse `rex block call process`: {e}"))?;
    let mut all_pids = Vec::new();
    if let Some(c) = &resp.child {
        all_pids.push(c.pid);
    }
    if let Some(fg) = &resp.foreground {
        if !all_pids.contains(&fg.pid) {
            all_pids.push(fg.pid);
        }
    }
    for a in &resp.ancestors {
        if !all_pids.contains(&a.pid) {
            all_pids.push(a.pid);
        }
    }
    Ok(ProcessInfo {
        foreground_pid: resp.foreground.as_ref().map(|f| f.pid),
        foreground_name: resp
            .foreground
            .as_ref()
            .map(|f| f.name.clone())
            .filter(|n| !n.is_empty()),
        foreground_cwd: resp.foreground.and_then(|f| f.cwd).filter(|c| !c.is_empty()),
        all_pids,
    })
}

fn find_rex_bin() -> Result<PathBuf, String> {
    if let Ok(path) = std::env::var("WORMHOLE_REX_BIN") {
        let p = PathBuf::from(&path);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("WORMHOLE_REX_BIN={path:?} does not exist"));
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("rex");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        let versions_dir = home.join("Library/Application Support/com.superlogical.rex/RexServer/Versions");
        if let Ok(entries) = std::fs::read_dir(&versions_dir) {
            let mut candidates: Vec<(u64, PathBuf)> = entries
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let version: u64 = e.file_name().to_str()?.parse().ok()?;
                    let bin = e.path().join("Rex Server.app/Contents/MacOS/rex");
                    bin.is_file().then_some((version, bin))
                })
                .collect();
            candidates.sort_by_key(|(v, _)| *v);
            if let Some((_, bin)) = candidates.pop() {
                return Ok(bin);
            }
        }
    }

    Err("Could not find the `rex` CLI. Add `rex` to PATH or set WORMHOLE_REX_BIN.".to_string())
}

fn rex_result(args: &[&str]) -> Result<String, String> {
    let bin = find_rex_bin()?;
    let mut cmd = Command::new(&bin);
    if let Ok(server) = std::env::var("WORMHOLE_REX_SERVER") {
        cmd.args(["-S", &server]);
    }
    cmd.args(args);
    let output = cmd
        .output()
        .map_err(|e| format!("Failed to execute {}: {e}", bin.display()))?;
    get_stdout("rex", output)
}

fn rex_vec(args: Vec<String>) -> Result<String, String> {
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    rex_result(&refs)
}

fn list_sessions() -> Result<Vec<Session>, String> {
    let out = rex_result(&["ls", "--json"])?;
    parse_sessions_json(&out)
}

fn get_session(label: &str) -> Result<Option<Session>, String> {
    Ok(list_sessions()?.into_iter().find(|s| s.label == label))
}

fn select_session(session_id: &str) -> Result<(), String> {
    let clients_json = rex_result(&["client", "ls", "--json"])?;
    let client_id = find_app_client_id(&clients_json)?;
    let arg = format!("session_id={session_id}");
    rex_result(&["-C", &client_id, "do", "session.select", &arg])?;
    Ok(())
}

fn env_args(vars: &ShellEnvVars) -> Vec<String> {
    let port = config::wormhole_port().to_string();
    [
        ("WORMHOLE_PROJECT_NAME", vars.project_name.as_str()),
        ("WORMHOLE_PROJECT_DIR", vars.project_dir.as_str()),
        ("WORMHOLE_JIRA_URL", vars.jira_url.as_str()),
        ("WORMHOLE_GITHUB_REPO", vars.github_repo.as_str()),
        ("WORMHOLE_GITHUB_PR_URL", vars.github_pr_url.as_str()),
        ("WORMHOLE_PORT", port.as_str()),
    ]
    .into_iter()
    .flat_map(|(name, value)| ["--env".to_string(), format!("{name}={value}")])
    .collect()
}

pub fn exists(project: &Project) -> bool {
    let key = project.store_key().to_string();
    match list_sessions() {
        Ok(sessions) => sessions.iter().any(|s| s.label == key),
        Err(e) => {
            warn(&format!("rex::exists failed: {e}"));
            false
        }
    }
}

pub fn window_names() -> Vec<String> {
    match list_sessions() {
        Ok(sessions) => sessions.into_iter().map(|s| s.label).collect(),
        Err(e) => {
            warn(&format!("rex::window_names failed: {e}"));
            Vec::new()
        }
    }
}

fn session_terminal_blocks(session_id: &str) -> Vec<String> {
    let Ok(json) = rex_result(&["session", "inspect", session_id, "--json"]) else {
        return Vec::new();
    };
    let Ok(resp) = serde_json::from_str::<SessionInspectResponse>(&json) else {
        return Vec::new();
    };
    resp.windows
        .into_iter()
        .flat_map(|w| w.layers)
        .flat_map(|l| l.blocks)
        .filter(|b| b.creator_name == "com.superlogical.terminal")
        .map(|b| b.block_id)
        .collect()
}

fn block_process_info(session_id: &str, block_id: &str) -> Option<ProcessInfo> {
    let json = rex_result(&[
        "block",
        "call",
        "-s",
        session_id,
        "-b",
        block_id,
        "process",
        "{}",
    ])
    .ok()?;
    parse_process_json(&json).ok()
}

pub fn project_directories() -> Vec<String> {
    let Ok(sessions) = list_sessions() else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for session in sessions {
        let mut common: Option<String> = None;
        for block_id in session_terminal_blocks(&session.id) {
            let Some(cwd) = block_process_info(&session.id, &block_id).and_then(|p| p.foreground_cwd)
            else {
                continue;
            };
            common = match common {
                None => Some(cwd),
                Some(existing) => {
                    let prefix: String = existing
                        .chars()
                        .zip(cwd.chars())
                        .take_while(|(a, b)| a == b)
                        .map(|(a, _)| a)
                        .collect();
                    if prefix == "/" || prefix.is_empty() {
                        Some(existing)
                    } else {
                        Some(prefix)
                    }
                }
            };
        }
        if let Some(dir) = common.filter(|d| !d.is_empty() && d != "/") {
            dirs.push(dir);
        }
    }
    dirs
}

pub fn visible_pane_directories() -> Vec<String> {
    Vec::new()
}

pub fn open(project: &Project, select: bool) -> Result<(), String> {
    let store_key = project.store_key().to_string();
    if let Some(session) = get_session(&store_key)? {
        if select {
            select_session(&session.id)?;
        }
        return Ok(());
    }

    let cwd = project
        .checked_working_tree()?
        .to_string_lossy()
        .to_string();
    let vars = shell_env_vars(project);
    let mut args = vec![
        "new".to_string(),
        store_key.clone(),
        "--cwd".to_string(),
        cwd.clone(),
        "--json".to_string(),
    ];
    args.extend(env_args(&vars));
    let out = rex_vec(args)?;
    let (session_id, initial_block_id) = parse_created_session_json(&out)?;

    add_configured_panes(
        &session_id,
        initial_block_id.as_deref(),
        &store_key,
        &cwd,
        &vars,
    )?;

    if crate::git::is_git_repo(&project.working_tree()) {
        rex_vec(delta_tab_args(&session_id, &cwd, &vars))?;
    }

    if select {
        select_session(&session_id)?;
    }
    Ok(())
}

fn add_configured_panes(
    session_id: &str,
    initial_block_id: Option<&str>,
    project_key: &str,
    cwd: &str,
    vars: &ShellEnvVars,
) -> Result<(), String> {
    let mut anchor = initial_block_id.map(|s| s.to_string());
    for pane in config::project_layout(project_key) {
        let ratio = parse_split_ratio(pane.size.as_deref())?;
        let direction = match pane.split {
            Split::Right => "right",
            Split::Left => "left",
            Split::Below => "below",
            Split::Above => "above",
        };
        let mut args = vec![
            "split".to_string(),
            "-s".to_string(),
            session_id.to_string(),
            "--split".to_string(),
            direction.to_string(),
            "--cwd".to_string(),
            cwd.to_string(),
            format!("--focus={}", pane.focus),
            "--json".to_string(),
        ];
        if let Some(ref b) = anchor {
            args.push("-b".to_string());
            args.push(b.clone());
        }
        if let Some(r) = ratio {
            args.push("--ratio".to_string());
            args.push(r.to_string());
        }
        args.extend(env_args(vars));
        let out = rex_vec(args)?;
        let split_resp: SplitResponse = serde_json::from_str(&out)
            .map_err(|e| format!("Failed to parse `rex split --json`: {e}"))?;
        let Some(new_block_id) = split_resp.block_ids.into_iter().next() else {
            return Err("`rex split --json` returned no block_id".to_string());
        };
        if let Some(cmd) = &pane.command {
            send_command(session_id, &new_block_id, cmd)?;
        }
        if pane.focus {
            anchor = Some(new_block_id);
        }
    }
    Ok(())
}

fn send_command(session_id: &str, block_id: &str, cmd: &str) -> Result<(), String> {
    rex_result(&["send", "-s", session_id, "-b", block_id, cmd])?;
    rex_result(&["send-key", "-s", session_id, "-b", block_id, "enter"])?;
    Ok(())
}

pub fn close(project: &Project) {
    let store_key = project.store_key().to_string();
    let Ok(sessions) = list_sessions() else {
        return;
    };
    for session in sessions.into_iter().filter(|s| s.label == store_key) {
        if let Err(e) = rex_result(&["kill", &session.id]) {
            warn(&format!("rex::close failed for {}: {e}", session.id));
        }
    }
}

pub fn run_in_pane(project: &Project, cwd: &str, cmd: &str) {
    if let Err(e) = open(project, true) {
        warn(&format!("rex::run_in_pane open failed: {e}"));
        return;
    }
    let store_key = project.store_key().to_string();
    let Ok(Some(session)) = get_session(&store_key) else {
        return;
    };
    let vars = shell_env_vars(project);
    let mut args = vec![
        "split".to_string(),
        "-s".to_string(),
        session.id.clone(),
        "--cwd".to_string(),
        cwd.to_string(),
        "--json".to_string(),
    ];
    args.extend(env_args(&vars));
    let Ok(out) = rex_vec(args) else {
        return;
    };
    let Ok(resp) = serde_json::from_str::<SplitResponse>(&out) else {
        return;
    };
    let Some(block_id) = resp.block_ids.into_iter().next() else {
        return;
    };
    let _ = send_command(&session.id, &block_id, cmd);
    let _ = select_session(&session.id);
}

pub fn focus_pane_running(project: &Project, cmd: &str) -> bool {
    let store_key = project.store_key().to_string();
    let working_tree =
        std::fs::canonicalize(project.working_tree()).unwrap_or_else(|_| project.working_tree());
    let Ok(sessions) = list_sessions() else {
        return false;
    };
    let mut fallback: Option<(String, String)> = None;
    for session in sessions {
        for block_id in session_terminal_blocks(&session.id) {
            let Some(info) = block_process_info(&session.id, &block_id) else {
                continue;
            };
            if info.foreground_name.as_deref() != Some(cmd) {
                continue;
            }
            if session.label == store_key {
                let _ = rex_result(&["focus", "-s", &session.id, &block_id]);
                let _ = select_session(&session.id);
                return true;
            }
            if fallback.is_none() {
                if let Some(ref cwd) = info.foreground_cwd {
                    let pane_dir =
                        std::fs::canonicalize(cwd).unwrap_or_else(|_| Path::new(cwd).to_path_buf());
                    if pane_dir.starts_with(&working_tree) {
                        fallback = Some((session.id.clone(), block_id));
                    }
                }
            }
        }
    }
    if let Some((session_id, block_id)) = fallback {
        let _ = rex_result(&["focus", "-s", &session_id, &block_id]);
        let _ = select_session(&session_id);
        return true;
    }
    false
}

pub fn focus_pane_with_pid(pid: u32) -> bool {
    let Ok(sessions) = list_sessions() else {
        return false;
    };
    for session in sessions {
        for block_id in session_terminal_blocks(&session.id) {
            let Some(info) = block_process_info(&session.id, &block_id) else {
                continue;
            };
            if info.all_pids.contains(&pid) {
                let _ = rex_result(&["focus", "-s", &session.id, &block_id]);
                let _ = select_session(&session.id);
                return true;
            }
        }
    }
    false
}

pub fn display_message(message: &str) {
    hammerspoon::alert(message);
}

pub fn session_has_window_label(inspect_json: &str, label: &str) -> Result<bool, String> {
    let resp: SessionInspectResponse = serde_json::from_str(inspect_json)
        .map_err(|e| format!("Failed to parse `rex session inspect --json`: {e}"))?;
    Ok(resp.windows.iter().any(|w| w.label == label))
}

pub fn delta_tab_args(session_id: &str, cwd: &str, vars: &ShellEnvVars) -> Vec<String> {
    let mut args = vec![
        "window".to_string(),
        "new".to_string(),
        DELTA_TAB_LABEL.to_string(),
        "-s".to_string(),
        session_id.to_string(),
        "-c".to_string(),
        cwd.to_string(),
        "--focus=false".to_string(),
        "--shell=none".to_string(),
        "--env".to_string(),
        "GITU_SHOW_EDITOR=tui-editor".to_string(),
    ];
    args.extend(env_args(vars));
    args.extend([
        "--".to_string(),
        "/bin/zsh".to_string(),
        "-ic".to_string(),
        "exec delta tui".to_string(),
    ]);
    args
}

/// Ensure every active Wormhole Rex session for a git repository has a `"delta"` tab.
/// Returns `(project_key, actions, error)` entries for `wormhole doctor conform`.
pub fn conform_sessions(dry_run: bool) -> Vec<(String, Vec<String>, Option<String>)> {
    let sessions = match list_sessions() {
        Ok(s) => s,
        Err(e) => return vec![("rex".to_string(), Vec::new(), Some(e))],
    };
    let mut out = Vec::new();
    for session in sessions {
        let project = {
            let store = crate::projects::lock();
            store.by_key(&crate::project::ProjectKey::parse(&session.label))
        };
        let Some(project) = project else {
            continue;
        };
        let working_tree = project.working_tree();
        if !working_tree.is_dir() || !crate::git::is_git_repo(&working_tree) {
            continue;
        }
        let inspect = match rex_result(&["session", "inspect", &session.id, "--json"]) {
            Ok(json) => json,
            Err(e) => {
                out.push((session.label, Vec::new(), Some(e)));
                continue;
            }
        };
        match session_has_window_label(&inspect, DELTA_TAB_LABEL) {
            Ok(true) => {}
            Ok(false) => {
                if dry_run {
                    out.push((
                        session.label,
                        vec!["would create delta tab".to_string()],
                        None,
                    ));
                } else {
                    let cwd = working_tree.to_string_lossy().to_string();
                    let vars = shell_env_vars(&project);
                    match rex_vec(delta_tab_args(&session.id, &cwd, &vars)) {
                        Ok(_) => out.push((
                            session.label,
                            vec!["created delta tab".to_string()],
                            None,
                        )),
                        Err(e) => out.push((session.label, Vec::new(), Some(e))),
                    }
                }
            }
            Err(e) => out.push((session.label, Vec::new(), Some(e))),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_sessions_json() {
        let json = r#"{
            "sessions": [
                {"session_id": "session:aaa", "label": "wormhole"},
                {"session_id": "session:bbb", "label": "delta-tui:finder-apps"}
            ]
        }"#;
        assert_eq!(
            parse_sessions_json(json).unwrap(),
            vec![
                Session {
                    id: "session:aaa".into(),
                    label: "wormhole".into(),
                },
                Session {
                    id: "session:bbb".into(),
                    label: "delta-tui:finder-apps".into(),
                },
            ]
        );
    }

    #[test]
    fn test_find_app_client_id_selects_app_client() {
        let json = r#"{
            "clients": [
                {"client_id": "client:peer", "connection_state": "connected"},
                {
                    "client_id": "client:app-1",
                    "info": {"kind": "app", "name": "Rex"},
                    "connection_state": "connected"
                },
                {
                    "client_id": "client:cli-1",
                    "info": {"kind": "cli", "name": "rex"},
                    "connection_state": "connected"
                }
            ]
        }"#;
        assert_eq!(find_app_client_id(json).unwrap(), "client:app-1");
    }

    #[test]
    fn test_find_app_client_id_errors_when_no_app_connected() {
        let json = r#"{
            "clients": [
                {
                    "client_id": "client:cli-1",
                    "info": {"kind": "cli", "name": "rex"},
                    "connection_state": "connected"
                }
            ]
        }"#;
        assert!(find_app_client_id(json).is_err());
    }

    #[test]
    fn test_parse_split_ratio_accepts_percentages_only() {
        assert_eq!(parse_split_ratio(None).unwrap(), None);
        assert_eq!(parse_split_ratio(Some("50%")).unwrap(), Some(50));
        assert_eq!(parse_split_ratio(Some("1%")).unwrap(), Some(1));
        assert_eq!(parse_split_ratio(Some("99%")).unwrap(), Some(99));
        // Cell counts and out-of-range percentages must error, never fall back.
        assert!(parse_split_ratio(Some("80")).is_err());
        assert!(parse_split_ratio(Some("0%")).is_err());
        assert!(parse_split_ratio(Some("100%")).is_err());
        assert!(parse_split_ratio(Some("abc%")).is_err());
    }

    #[test]
    fn test_parse_created_session_json() {
        let json = r#"{
            "session_id": "session:123",
            "initial_windows": [
                {"window_id": "window:456", "block_ids": ["block:789"]}
            ]
        }"#;
        assert_eq!(
            parse_created_session_json(json).unwrap(),
            ("session:123".into(), Some("block:789".into()))
        );
    }

    #[test]
    fn test_parse_process_json() {
        let json = r#"{
            "last_exit": null,
            "child": {"pid": 20076, "name": "login"},
            "foreground": {
                "pid": 20092,
                "name": "claude",
                "cwd": "/Users/dan/src/wormhole"
            },
            "ancestors": [
                {"pid": 20076, "name": "login"},
                {"pid": 20080, "name": "zsh"}
            ]
        }"#;
        let info = parse_process_json(json).unwrap();
        assert_eq!(info.foreground_pid, Some(20092));
        assert_eq!(info.foreground_name.as_deref(), Some("claude"));
        assert_eq!(
            info.foreground_cwd.as_deref(),
            Some("/Users/dan/src/wormhole")
        );
        assert!(info.all_pids.contains(&20092));
        assert!(info.all_pids.contains(&20080));
        assert!(info.all_pids.contains(&20076));
    }

    #[test]
    fn test_session_has_window_label() {
        let json = r#"{
            "windows": [
                {"label": "Window 1234", "layers": []},
                {"label": "delta", "layers": []}
            ]
        }"#;
        assert!(session_has_window_label(json, "delta").unwrap());
        assert!(!session_has_window_label(json, "other").unwrap());
    }

    #[test]
    fn test_delta_tab_args() {
        let vars = ShellEnvVars {
            project_name: "wormhole".into(),
            project_dir: "/Users/dan/src/wormhole".into(),
            jira_url: String::new(),
            github_repo: "dandavison/wormhole".into(),
            github_pr_url: String::new(),
        };
        let args = delta_tab_args("session:abc", "/Users/dan/src/wormhole", &vars);
        assert_eq!(&args[0..7], &["window", "new", "delta", "-s", "session:abc", "-c", "/Users/dan/src/wormhole"]);
        assert!(args.contains(&"--focus=false".to_string()));
        assert!(args.contains(&"GITU_SHOW_EDITOR=tui-editor".to_string()));
        let sep = args.iter().position(|a| a == "--").expect("missing --");
        assert_eq!(&args[sep + 1..], &["/bin/zsh", "-ic", "exec delta tui"]);
    }
}
