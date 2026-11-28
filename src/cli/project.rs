use serde::Serialize;

use crate::jira;
use crate::project::ProjectKey;
use crate::tty::TerminalHyperlink;

#[derive(Serialize, serde::Deserialize)]
pub(super) struct ProjectDebug {
    index: usize,
    name: String,
    path: String,
    home_project: Option<String>,
}

impl ProjectDebug {
    pub(super) fn render_terminal(&self) -> String {
        let name_linked = ProjectKey::parse(&self.name).hyperlink();
        format!(
            "[{}] name: {}, path: {}",
            self.index, name_linked, self.path
        )
    }
}

#[derive(Serialize)]
pub(super) struct KvValue {
    pub(super) project: String,
    pub(super) key: String,
    pub(super) value: Option<String>,
}

impl KvValue {
    pub(super) fn render_terminal(&self) -> String {
        self.value.clone().unwrap_or_default()
    }
}

/// Render a project item from /project/list response.
/// TTY: rich format with hyperlinks, JIRA status, PR info.
/// Non-TTY: plain project key only.
pub(super) fn render_project_item(item: &serde_json::Value) -> String {
    let project_key_str = item
        .get("project_key")
        .and_then(|k| k.as_str())
        .unwrap_or("");

    if !crate::tty::is_tty() {
        return project_key_str.to_string();
    }

    let task_display = ProjectKey::parse(project_key_str).hyperlink();

    let status = item
        .get("kv")
        .and_then(|kv| kv.get("status"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let jira_instance = std::env::var("JIRA_INSTANCE").ok();
    let jira_key = item
        .get("jira")
        .and_then(|j| j.get("key"))
        .and_then(|k| k.as_str())
        .unwrap_or("");

    let pr_display = item
        .get("pr")
        .map(|p| {
            let url = p.get("url").and_then(|u| u.as_str()).unwrap_or("");
            let number = p.get("number").and_then(|n| n.as_u64()).unwrap_or(0);
            let is_draft = p.get("isDraft").and_then(|d| d.as_bool()).unwrap_or(false);
            let display = if is_draft {
                format!("#{} (draft)", number)
            } else {
                format!("#{}", number)
            };
            format!("  {}", crate::format_osc8_hyperlink(url, &display))
        })
        .unwrap_or_default();

    let jira_display = if !jira_key.is_empty() {
        if let Some(ref instance) = jira_instance {
            let url = format!("https://{}.atlassian.net/browse/{}", instance, jira_key);
            format!(" {}", crate::format_osc8_hyperlink(&url, jira_key))
        } else {
            format!(" {}", jira_key)
        }
    } else {
        String::new()
    };

    let indicator = if status.is_empty() {
        " ".to_string()
    } else {
        jira::status_indicator(status)
    };
    let pad = 40_usize.saturating_sub(project_key_str.len());

    format!(
        "{} {}{}{}{}",
        indicator,
        task_display,
        " ".repeat(pad),
        jira_display,
        pr_display
    )
}

pub(super) fn render_project_info(info: &crate::status::ProjectInfo) -> String {
    let project_key = match &info.branch {
        Some(branch) => ProjectKey::task(&info.name, branch),
        None => ProjectKey::project(&info.name),
    };
    let name_linked = project_key.hyperlink();
    let name_display = project_key.to_string();

    let mut lines = vec![name_linked, "─".repeat(name_display.len())];

    lines.push(format!("Path:       {}", info.path.display()));

    if let Some(ref branch) = info.branch {
        lines.push(format!("Branch:     {}", branch));
    }

    lines.push(format!(
        "Active:     {}",
        if info.active { "✓" } else { "✗" }
    ));

    if let Some(status) = info.kv.get("status") {
        lines.push(format!("Status:     {}", status));
    }
    if let Some(visibility) = info.kv.get("visibility") {
        lines.push(format!("Visibility: {}", visibility));
    }

    let skip = ["status", "visibility"];
    let other_kv: Vec<_> = info
        .kv
        .iter()
        .filter(|(k, _)| !skip.contains(&k.as_str()))
        .collect();
    if !other_kv.is_empty() {
        for (k, v) in &other_kv {
            lines.push(format!("KV {}: {}", k, v));
        }
    }

    lines.join("\n")
}

pub(super) fn render_task_status(status: &crate::status::TaskStatus) -> String {
    let project_key = match &status.branch {
        Some(branch) => ProjectKey::task(&status.name, branch),
        None => ProjectKey::project(&status.name),
    };
    let name_linked = project_key.hyperlink();
    let name_display = project_key.to_string();

    let title = if let Some(ref jira) = status.jira {
        format!("{}: {}", name_linked, jira.summary)
    } else {
        name_linked.clone()
    };
    let title_len = if let Some(ref jira) = status.jira {
        name_display.len() + 2 + jira.summary.len()
    } else {
        name_display.len()
    };

    let mut lines = vec![title, "─".repeat(title_len)];

    if let Some(ref branch) = status.branch {
        lines.push(format!("Branch:    {}", branch));
    }

    if let Some(ref jira) = status.jira {
        lines.push(format!(
            "JIRA:      {} {}",
            crate::jira::status_indicator(&jira.status),
            jira.status
        ));
    } else if status.branch.is_some() {
        lines.push("JIRA:      ✗".to_string());
    }

    if let Some(ref pr) = status.pr {
        let pr_linked = crate::format_osc8_hyperlink(&pr.url, &pr.display());
        let comments = pr
            .comments_display()
            .map(|c| format!(" [{}]", c))
            .unwrap_or_default();
        lines.push(format!("PR:        {}{}", pr_linked, comments));
    } else {
        lines.push("PR:        ✗".to_string());
    }

    if let Some(ref url) = status.claude_md_url {
        let linked = crate::format_osc8_hyperlink(url, "✓ CLAUDE.md");
        lines.push(format!("CLAUDE.md: {}", linked));
    } else {
        lines.push("CLAUDE.md: ✗".to_string());
    }

    if let Some(ref repos) = status.aux_repos {
        lines.push(format!("Aux repos: {}", repos));
    } else {
        lines.push("Aux repos: ✗".to_string());
    }

    lines.join("\n")
}

pub(super) fn render_issue_status(issue: &crate::jira::IssueStatus) -> String {
    let jira_instance = std::env::var("JIRA_INSTANCE").ok();
    let key_display = if let Some(ref instance) = jira_instance {
        let url = format!("https://{}.atlassian.net/browse/{}", instance, issue.key);
        crate::format_osc8_hyperlink(&url, &issue.key)
    } else {
        issue.key.clone()
    };
    format!(
        "{} {}: {}",
        crate::jira::status_indicator(&issue.status),
        key_display,
        issue.summary
    )
}

pub(super) fn active_project_keys(client: &super::util::Client) -> Result<Vec<String>, String> {
    let response = client.get("/project/list?active=true")?;
    let json: serde_json::Value = serde_json::from_str(&response).map_err(|e| e.to_string())?;
    let projects = json["current"].as_array().ok_or("No projects found")?;
    Ok(projects
        .iter()
        .filter_map(|p| p["project_key"].as_str().map(String::from))
        .collect())
}

pub(super) fn submit_close(
    client: &super::util::Client,
    names: &[String],
    remove_query: &str,
) -> Result<(), String> {
    match names {
        [] => Ok(()),
        [name] => {
            client.post(&format!("/project/close/{}{}", name, remove_query))?;
            Ok(())
        }
        _ => {
            client.post_json(
                &format!("/project/close{}", remove_query),
                &serde_json::json!({ "names": names }),
            )?;
            Ok(())
        }
    }
}

pub(super) fn prompt_close_targets(
    candidates: Vec<String>,
    remove: bool,
) -> Result<Vec<String>, String> {
    let verb = if remove { "Close and remove" } else { "Close" };
    let mut accepted = Vec::new();
    for name in candidates {
        if prompt_yes_no(&format!("{verb} {name}?"))? {
            accepted.push(name);
        }
    }
    Ok(accepted)
}

fn prompt_yes_no(question: &str) -> Result<bool, String> {
    use std::io::Write;
    loop {
        print!("{question} [Y/n] ");
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        if std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Ok(false); // EOF
        }
        if let Some(answer) = parse_answer(&line) {
            return Ok(answer);
        }
    }
}

/// RET (empty) accepts; `n` skips. `None` re-prompts on unrecognized input.
fn parse_answer(line: &str) -> Option<bool> {
    match line.trim().to_ascii_lowercase().as_str() {
        "" | "y" | "yes" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

use std::sync::atomic::{AtomicBool, Ordering};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn sigint_handler(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

pub(super) fn for_each(
    client: &super::util::Client,
    tasks_only: bool,
    active: bool,
    status_only: bool,
    cancel: Option<String>,
    command: &[String],
    output: &str,
    verbose: bool,
) -> Result<(), String> {
    use crate::batch::{BatchListResponse, BatchResponse};

    if let Some(batch_id) = cancel {
        let response = client.post(&format!("/batch/{}/cancel", batch_id))?;
        if output == "json" {
            println!("{}", response);
        } else {
            let batch: BatchResponse =
                serde_json::from_str(&response).map_err(|e| e.to_string())?;
            println!("Cancelled batch {}", batch.id);
        }
        return Ok(());
    }

    if status_only {
        let response = client.get("/batch")?;
        if output == "json" {
            println!("{}", response);
        } else {
            let list: BatchListResponse =
                serde_json::from_str(&response).map_err(|e| e.to_string())?;
            print!("{}", list.render_terminal());
        }
        return Ok(());
    }

    if command.is_empty() {
        return Err(
            "No command specified. Use -- <command...> or --status to list batches.".into(),
        );
    }

    // Fetch project list
    let path = if active {
        "/project/list?active=true"
    } else {
        "/project/list"
    };
    let response = client.get(path)?;
    let json: serde_json::Value = serde_json::from_str(&response).map_err(|e| e.to_string())?;

    let projects = json["current"].as_array().ok_or("No projects found")?;

    let runs: Vec<serde_json::Value> = projects
        .iter()
        .filter_map(|p| {
            let key = p["project_key"].as_str()?;
            if tasks_only && !key.contains(':') {
                return None;
            }
            let dir = p["path"].as_str()?;
            Some(serde_json::json!({ "key": key, "dir": dir }))
        })
        .collect();

    if runs.is_empty() {
        return Err("No projects to run command in".into());
    }

    let batch_req = serde_json::json!({
        "command": command,
        "runs": runs,
    });

    let total = runs.len();
    if verbose {
        eprintln!(
            "Starting batch: {} across {} projects",
            command.join(" "),
            total
        );
    }

    unsafe {
        libc::signal(
            libc::SIGINT,
            sigint_handler as *const () as libc::sighandler_t,
        );
    }

    let response = client.post_json("/batch", &batch_req)?;
    let mut batch: BatchResponse = serde_json::from_str(&response).map_err(|e| e.to_string())?;

    let mut seen_completed = batch.completed;
    let mut cancelled = false;

    loop {
        if batch.completed > seen_completed {
            if verbose {
                eprintln!("[{}/{}]", batch.completed, total);
            }
            seen_completed = batch.completed;
        }

        if batch.done {
            break;
        }

        if !cancelled && INTERRUPTED.load(Ordering::Relaxed) {
            cancelled = true;
            eprintln!("Cancelling batch {}...", batch.id);
            let _ = client.post(&format!("/batch/{}/cancel", batch.id));
            // Continue polling so we get final status for output
        }

        let poll_path = format!("/batch/{}?completed={}", batch.id, seen_completed);
        match client.get_with_wait(&poll_path, 30) {
            Ok(response) => {
                batch = serde_json::from_str(&response).map_err(|e| e.to_string())?;
            }
            Err(_) if INTERRUPTED.load(Ordering::Relaxed) && !cancelled => {
                // SIGINT interrupted the HTTP call; cancel and retry
                cancelled = true;
                eprintln!("Cancelling batch {}...", batch.id);
                let _ = client.post(&format!("/batch/{}/cancel", batch.id));
                continue;
            }
            Err(e) => return Err(e),
        }
    }

    if output == "json" {
        println!(
            "{}",
            serde_json::to_string_pretty(&batch).map_err(|e| e.to_string())?
        );
    } else {
        print!("{}", batch.render_terminal());
    }

    if batch.runs.iter().any(|r| {
        matches!(
            r.status,
            crate::batch::RunStatus::Failed | crate::batch::RunStatus::Cancelled
        )
    }) {
        std::process::exit(1);
    }
    Ok(())
}

pub(super) fn rename(name: &str, new_name: &str, dry_run: bool) -> Result<(), String> {
    let (_, repo_path) = crate::config::resolve_project_name(name)
        .ok_or_else(|| format!("No repo named {:?}", name))?;
    let worktree_dir = crate::config::worktree_dir();
    let moves = crate::rename::rename_repo(&repo_path, new_name, worktree_dir, true)?;
    if !dry_run {
        let users = processes_in(&moves.iter().map(|m| m.from.as_path()).collect::<Vec<_>>())?;
        if !users.is_empty() {
            return Err(format!(
                "These processes are running in directories that would move:\n{}",
                users.join("\n")
            ));
        }
        crate::rename::rename_repo(&repo_path, new_name, worktree_dir, false)?;
    }
    for m in &moves {
        println!("{}\t{}", m.from.display(), m.to.display());
    }
    if !dry_run {
        eprintln!(
            "Restart the server (`wormhole server start`): it keeps the old projects in memory."
        );
    }
    Ok(())
}

/// `pid command cwd` for each process whose cwd is in one of `dirs`.
fn processes_in(dirs: &[&std::path::Path]) -> Result<Vec<String>, String> {
    let output = std::process::Command::new("lsof")
        .args(["-d", "cwd", "-F", "pcn"])
        .output()
        .map_err(|e| format!("lsof failed to run: {}", e))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (mut pid, mut command) = ("", "");
    let mut found = vec![];
    for line in stdout.lines() {
        match line.split_at_checked(1) {
            Some(("p", rest)) => pid = rest,
            Some(("c", rest)) => command = rest,
            Some(("n", cwd)) => {
                if dirs
                    .iter()
                    .any(|d| std::path::Path::new(cwd).starts_with(d))
                {
                    found.push(format!("{} {} {}", pid, command, cwd));
                }
            }
            _ => {}
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tests run in a non-TTY context, so render_project_item returns plain keys.

    #[test]
    fn test_parse_answer() {
        assert_eq!(parse_answer(""), Some(true));
        assert_eq!(parse_answer("\n"), Some(true));
        assert_eq!(parse_answer("y"), Some(true));
        assert_eq!(parse_answer("YES"), Some(true));
        assert_eq!(parse_answer("n"), Some(false));
        assert_eq!(parse_answer("No\n"), Some(false));
        assert_eq!(parse_answer("maybe"), Option::None);
    }

    #[test]
    fn test_render_project_item_bare_project() {
        let item = serde_json::json!({
            "project_key": "wormhole",
            "path": "/Users/dan/src/wormhole"
        });
        assert_eq!(render_project_item(&item), "wormhole");
    }

    #[test]
    fn test_render_project_item_task_without_jira() {
        let item = serde_json::json!({
            "project_key": "cli:feature-branch",
            "path": "/Users/dan/src/cli/feature-branch"
        });
        assert_eq!(render_project_item(&item), "cli:feature-branch");
    }

    #[test]
    fn test_render_project_item_task_with_jira() {
        let item = serde_json::json!({
            "project_key": "cli:standalone-activity",
            "path": "/Users/dan/src/cli/standalone-activity",
            "jira": {
                "key": "ACT-107",
                "status": "In Progress",
                "summary": "Standalone activity CLI integration"
            }
        });
        assert_eq!(render_project_item(&item), "cli:standalone-activity");
    }

    #[test]
    fn test_render_project_item_task_with_pr() {
        let item = serde_json::json!({
            "project_key": "cli:feature",
            "jira": {
                "key": "ACT-100",
                "status": "In Review",
                "summary": "Feature work"
            },
            "pr": {
                "number": 123,
                "url": "https://github.com/org/cli/pull/123",
                "isDraft": false
            }
        });
        assert_eq!(render_project_item(&item), "cli:feature");
    }

    #[test]
    fn test_render_project_item_draft_pr() {
        let item = serde_json::json!({
            "project_key": "cli:feature",
            "jira": {
                "key": "ACT-100",
                "status": "In Review",
                "summary": "Feature work"
            },
            "pr": {
                "number": 456,
                "url": "https://github.com/org/cli/pull/456",
                "isDraft": true
            }
        });
        assert_eq!(render_project_item(&item), "cli:feature");
    }

    #[test]
    fn test_format_osc8_hyperlink_non_tty() {
        let result = crate::format_osc8_hyperlink("http://example.com", "display");
        assert_eq!(result, "display");
    }

    #[test]
    fn test_status_indicator_non_tty() {
        let result = jira::status_indicator("In Progress");
        assert_eq!(result, "●");
    }
}
