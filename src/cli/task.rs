use crate::config;
use crate::jira;
use crate::project::ProjectKey;
use crate::tty::TerminalHyperlink;

use super::util::*;

pub(super) fn task_create_from_sprint(client: &Client) -> Result<(), String> {
    use std::collections::HashMap;

    // Refresh to discover all existing worktrees before checking
    let _ = client.post("/project/refresh-tasks");

    let response = client.get("/project/list")?;
    let parsed: serde_json::Value = serde_json::from_str(&response).map_err(|e| e.to_string())?;
    let current = parsed
        .get("current")
        .ok_or("Missing 'current' in /project/list response")?
        .as_array()
        .ok_or("'current' is not an array")?;

    // Build maps from the project list
    let mut existing_by_jira: HashMap<String, (String, String)> = HashMap::new();
    let mut has_non_draft_pr: HashMap<String, bool> = HashMap::new();

    for item in current {
        let project_key = item
            .get("project_key")
            .ok_or("Missing 'project_key' in project item")?
            .as_str()
            .ok_or("'project_key' is not a string")?;

        // Track PR status
        let pr_is_non_draft = item
            .get("pr")
            .is_some_and(|pr| !pr.get("isDraft").and_then(|d| d.as_bool()).unwrap_or(false));
        has_non_draft_pr.insert(project_key.to_string(), pr_is_non_draft);

        // Only process items with jira_key
        if let Some(jira_key) = item.get("kv").and_then(|kv| kv.get("jira_key")) {
            let jira_key = jira_key.as_str().ok_or("'jira_key' is not a string")?;
            let key = ProjectKey::parse(project_key);
            let (repo, branch) = key.as_task().ok_or_else(|| {
                format!(
                    "Task with jira_key '{}' has invalid project_key '{}' (expected repo:branch)",
                    jira_key, project_key
                )
            })?;
            existing_by_jira.insert(jira_key.to_string(), (repo.to_string(), branch.to_string()));
        }
    }

    // Map (repo, branch) -> jira_key for reverse lookup
    let existing_by_task: HashMap<(String, String), String> = existing_by_jira
        .iter()
        .map(|(jira, (repo, branch))| ((repo.clone(), branch.clone()), jira.clone()))
        .collect();

    let available_projects = get_available_projects(client)?;
    let issues = jira::get_sprint_issues()?;

    let mut rl = create_project_editor(available_projects)?;
    let mut created_count = 0;
    let mut skipped_count = 0;

    for issue in &issues {
        let existing = existing_by_jira.get(&issue.key);

        // Check if task exists and has non-draft PR
        let has_pr = existing
            .map(|(repo, branch)| {
                let store_key = format!("{}:{}", repo, branch);
                *has_non_draft_pr.get(&store_key).unwrap_or(&false)
            })
            .unwrap_or(false);

        let indicator = jira::status_indicator(&issue.status);

        if let Some(reason) = should_skip_issue(has_pr, &issue.status) {
            println!("{} {} {} [{}]", indicator, issue.key, issue.summary, reason);
            skipped_count += 1;
            continue;
        }

        println!(
            "\n─────────────────────────────────────────────────────────────────────────────────"
        );
        println!(
            "{} {} {} [{}]",
            indicator, issue.key, issue.summary, issue.status
        );

        // If task exists locally, show it and offer to confirm/skip
        if let Some((existing_repo, existing_branch)) = existing {
            let existing_key = ProjectKey::task(existing_repo, existing_branch);
            println!("  Already exists locally: {}", existing_key.hyperlink());
            println!();
            let confirm = match rl.readline("  ▶ Keep existing? [Y/n/q]: ") {
                Ok(line) => line.trim().to_lowercase(),
                Err(rustyline::error::ReadlineError::Interrupted) => "n".to_string(),
                Err(rustyline::error::ReadlineError::Eof) => break,
                Err(e) => return Err(format!("Input error: {}", e)),
            };
            match confirm.as_str() {
                "" | "y" | "yes" => {
                    println!("  Keeping {}", existing_key.hyperlink());
                    skipped_count += 1;
                    continue;
                }
                "q" | "quit" => break,
                _ => {
                    println!("  Will prompt for new location (existing task will remain)");
                }
            }
        }

        // Prompt for home project
        let home = match rl.readline("  home: ") {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    eprintln!("  Skipping");
                    skipped_count += 1;
                    continue;
                }
                trimmed.to_string()
            }
            Err(rustyline::error::ReadlineError::Interrupted) => {
                eprintln!("  Skipping");
                skipped_count += 1;
                continue;
            }
            Err(rustyline::error::ReadlineError::Eof) => break,
            Err(e) => return Err(format!("Input error: {}", e)),
        };

        // Get branches from the selected repo for completion
        let branches = config::resolve_project_name(&home)
            .map(|(_, path)| crate::git::list_branches(&path))
            .unwrap_or_default();
        let mut branch_rl = create_branch_editor(branches)?;

        // Prompt for branch
        let default_branch = existing
            .map(|(_, branch)| branch.clone())
            .unwrap_or_else(|| to_kebab_case(&issue.summary));

        let branch = match branch_rl.readline_with_initial("  branch: ", (&default_branch, "")) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    default_branch
                } else {
                    trimmed.to_string()
                }
            }
            Err(rustyline::error::ReadlineError::Interrupted) => {
                eprintln!("  Skipping");
                skipped_count += 1;
                continue;
            }
            Err(rustyline::error::ReadlineError::Eof) => break,
            Err(e) => return Err(format!("Input error: {}", e)),
        };

        // Safety check: warn if this repo:branch already has a different JIRA key
        let task_key_tuple = (home.clone(), branch.clone());
        if let Some(other_jira) = existing_by_task.get(&task_key_tuple) {
            if other_jira != &issue.key {
                let key = ProjectKey::task(&home, &branch);
                eprintln!(
                    "  WARNING: {} is already linked to {}",
                    key.hyperlink(),
                    other_jira
                );
                let confirm = match rl.readline("  Continue anyway? [y/N]: ") {
                    Ok(line) => line.trim().to_lowercase(),
                    Err(_) => "n".to_string(),
                };
                if confirm != "y" && confirm != "yes" {
                    eprintln!("  Skipping to avoid conflict");
                    skipped_count += 1;
                    continue;
                }
            }
        }

        // Safety check: warn if changing repo or branch for existing JIRA task
        if let Some((existing_repo, existing_branch)) = existing {
            if &home != existing_repo || &branch != existing_branch {
                let existing_key = ProjectKey::task(existing_repo, existing_branch);
                let new_key = ProjectKey::task(&home, &branch);
                eprintln!(
                    "  WARNING: {} already exists as {}",
                    issue.key,
                    existing_key.hyperlink()
                );
                eprintln!(
                    "  Creating {} will result in duplicate tasks for same JIRA",
                    new_key.hyperlink()
                );
                let confirm = match rl.readline("  Continue anyway? [y/N]: ") {
                    Ok(line) => line.trim().to_lowercase(),
                    Err(_) => "n".to_string(),
                };
                if confirm != "y" && confirm != "yes" {
                    eprintln!("  Skipping to avoid duplicate");
                    skipped_count += 1;
                    continue;
                }
            }
        }

        // Final confirmation before creating
        let task_key = ProjectKey::task(&home, &branch);
        println!("  Creating {} for {}", task_key.hyperlink(), issue.key);
        ensure_task(client, &home, &branch, Some(&issue.key))?;
        println!("  Created {}", task_key.hyperlink());
        created_count += 1;
    }

    println!(
        "\nDone: {} created, {} skipped",
        created_count, skipped_count
    );

    if created_count > 0 {
        let _ = client.post("/project/refresh");
    }

    Ok(())
}

pub(super) fn task_create_from_review_requests(
    client: &Client,
    dry_run: bool,
) -> Result<(), String> {
    let url = if dry_run {
        "/project/create-from-review-requests?dry-run=true".to_string()
    } else {
        "/project/create-from-review-requests".to_string()
    };
    eprint!("Fetching review requests...");
    let response = client.post(&url)?;
    eprintln!(" done");
    let result: serde_json::Value =
        serde_json::from_str(&response).map_err(|e| format!("Failed to parse response: {}", e))?;

    if let Some(created) = result.get("created").and_then(|v| v.as_array()) {
        for task in created {
            if let Some(s) = task.as_str() {
                println!("  Created {}", s);
            }
        }
    }
    if let Some(skipped) = result.get("skipped").and_then(|v| v.as_array()) {
        for task in skipped {
            if let Some(s) = task.as_str() {
                println!("  Skipped {}", s);
            }
        }
    }
    if let Some(errors) = result.get("errors").and_then(|v| v.as_array()) {
        for err in errors {
            if let Some(s) = err.as_str() {
                eprintln!("  Error: {}", s);
            }
        }
    }

    let created = result
        .get("created")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let skipped = result
        .get("skipped")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    println!("\nDone: {} created, {} skipped", created, skipped);
    Ok(())
}

/// Represents a parsed task target for the create command
enum CreateTarget {
    /// A project key like "repo:branch"
    ProjectKey { repo: String, branch: String },
    /// A JIRA key (bare like "ACT-123" or extracted from URL)
    JiraKey(String),
    /// A GitHub PR or issue reference (URL, owner/repo#N, or bare number)
    GithubRef(String),
}

/// Does `target` name a PR/issue/JIRA reference that must be resolved into a
/// worktree, as opposed to an existing file, directory, project, or task key?
/// Used by `open` to route such references through the create flow.
pub(super) fn is_create_ref(target: &str) -> bool {
    crate::github::parse_github_ref(target).is_some()
        || crate::handlers::describe::parse_jira_key_or_url(target).is_some()
        || target
            .strip_prefix('#')
            .unwrap_or(target)
            .parse::<u64>()
            .is_ok()
}

/// Find an existing task by JIRA key from the project list
fn find_task_by_jira_key(
    client: &Client,
    jira_key: &str,
) -> Result<Option<(String, String)>, String> {
    let response = client.get("/project/list")?;
    let parsed: serde_json::Value = serde_json::from_str(&response).map_err(|e| e.to_string())?;

    if let Some(current) = parsed.get("current").and_then(|v| v.as_array()) {
        for item in current {
            if let Some(kv_jira) = item
                .get("kv")
                .and_then(|kv| kv.get("jira_key"))
                .and_then(|k| k.as_str())
            {
                if kv_jira == jira_key {
                    if let Some(project_key) = item.get("project_key").and_then(|k| k.as_str()) {
                        if let Some((repo, branch)) = ProjectKey::parse(project_key).as_task() {
                            return Ok(Some((repo.to_string(), branch.to_string())));
                        }
                    }
                }
            }
        }
    }

    Ok(None)
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct CreatedTask {
    pub project_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

pub(super) struct CreateOptions {
    pub home_project: Option<String>,
    pub base: Option<String>,
    pub dry_run: bool,
    /// Allow interactive prompts (e.g. JIRA home/branch selection).
    pub interactive: bool,
    /// Keep stdout clean for machine/script output (e.g. `project create`).
    pub quiet_stdout: bool,
}

pub(super) fn project_create(
    client: &Client,
    target: &str,
    home_project: Option<String>,
    base: Option<String>,
    dry_run: bool,
    output: &str,
) -> Result<(), String> {
    let created = create(
        client,
        target,
        &CreateOptions {
            home_project,
            base,
            dry_run,
            interactive: false,
            quiet_stdout: true,
        },
    )?;
    if let Some(created) = created {
        if output == "json" {
            println!(
                "{}",
                serde_json::to_string_pretty(&created).map_err(|e| e.to_string())?
            );
        } else if let Some(ref path) = created.path {
            println!("{}", path);
        } else {
            println!("{}", created.project_key);
        }
    }
    Ok(())
}

pub(super) fn create(
    client: &Client,
    target: &str,
    opts: &CreateOptions,
) -> Result<Option<CreatedTask>, String> {
    // Only the JIRA flow reads the local task list during parsing and needs it
    // refreshed first; GitHub refs and repo:branch resolve server-side.
    if crate::handlers::describe::parse_jira_key_or_url(target).is_some() {
        let _ = client.post("/project/refresh-tasks");
    }

    let (create_target, existing_task) =
        parse_create_target(client, target, opts.home_project.as_deref())?;

    // GitHub ref (PR or issue): non-interactive flow via server
    if let CreateTarget::GithubRef(ref github_ref) = create_target {
        if opts.base.is_some() {
            return Err("--base is only supported for repo:branch or :branch targets".to_string());
        }
        return create_from_github_ref(client, github_ref, opts);
    }

    // Direct repo:branch (or :branch) creation: non-interactive flow via server
    if let CreateTarget::ProjectKey { repo, branch } = create_target {
        let cwd = std::env::current_dir().ok();
        let effective_repo =
            resolve_effective_repo(&repo, opts.home_project.as_deref(), cwd.as_deref());
        if opts.dry_run {
            let label = match effective_repo.as_deref() {
                Some(r) => format!("{}:{}", r, branch),
                None => format!(":{}", branch),
            };
            if !opts.quiet_stdout {
                println!("  {} (dry run)", label);
            } else {
                eprintln!("{} (dry run)", label);
            }
            return Ok(None);
        }
        let created = ensure_task_resolved(
            client,
            effective_repo.as_deref(),
            &branch,
            None,
            opts.base.as_deref(),
        )?;
        return Ok(Some(created));
    }

    // JIRA key/URL flow
    if opts.base.is_some() {
        return Err("--base is only supported for repo:branch or :branch targets".to_string());
    }
    let CreateTarget::JiraKey(jira_key) = create_target else {
        unreachable!();
    };
    let jira_issue = jira::get_issue(&jira_key)?;

    if !opts.quiet_stdout {
        if let Some(ref issue) = jira_issue {
            println!("{} {}", jira_key, issue.summary);
        } else {
            println!("{}", jira_key);
        }
    }

    let (default_home, default_branch) = match &existing_task {
        Some((repo, branch)) => (repo.clone(), branch.clone()),
        None => {
            let home = opts
                .home_project
                .clone()
                .or_else(|| std::env::var("WORMHOLE_DEFAULT_HOME_PROJECT").ok())
                .or_else(|| config::default_project().map(str::to_string))
                .unwrap_or_default();
            let branch = jira_issue
                .as_ref()
                .map(|i| to_kebab_case(&i.summary))
                .unwrap_or_default();
            (home, branch)
        }
    };

    let (home, branch) = if opts.interactive {
        let available_projects = get_available_projects(client)?;
        let mut rl = create_project_editor(available_projects)?;

        let home = if let Some(ref h) = opts.home_project {
            h.clone()
        } else {
            match rl.readline_with_initial("home: ", (&default_home, "")) {
                Ok(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        if default_home.is_empty() {
                            return Err("Home project is required".to_string());
                        }
                        default_home.clone()
                    } else {
                        trimmed.to_string()
                    }
                }
                Err(_) => return Err("Aborted".to_string()),
            }
        };

        let branches = config::resolve_project_name(&home)
            .map(|(_, path)| crate::git::list_branches(&path))
            .unwrap_or_default();
        let mut branch_rl = create_branch_editor(branches)?;

        let branch = match branch_rl.readline_with_initial("branch: ", (&default_branch, "")) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    if default_branch.is_empty() {
                        return Err("Branch is required".to_string());
                    }
                    default_branch.clone()
                } else {
                    trimmed.to_string()
                }
            }
            Err(_) => return Err("Aborted".to_string()),
        };

        (home, branch)
    } else {
        if default_home.is_empty() {
            return Err("Home project is required (pass --home-project)".to_string());
        }
        if default_branch.is_empty() {
            return Err("Branch is required".to_string());
        }
        (default_home, default_branch)
    };

    let task_key = ProjectKey::task(&home, &branch);
    let same_location = existing_task
        .as_ref()
        .is_some_and(|(r, b)| r == &home && b == &branch);
    let is_move = existing_task.is_some() && !same_location;

    if opts.dry_run {
        if !opts.quiet_stdout {
            println!("  {} (dry run)", task_key.hyperlink());
        } else {
            eprintln!("{} (dry run)", task_key);
        }
        return Ok(None);
    }

    if !opts.quiet_stdout {
        if same_location {
            println!("Updating {}", task_key.hyperlink());
        } else if is_move {
            let (old_repo, old_branch) = existing_task.as_ref().unwrap();
            let old_key = ProjectKey::task(old_repo, old_branch);
            println!("Moving {} → {}", old_key.hyperlink(), task_key.hyperlink());
        } else {
            println!("Creating {}", task_key.hyperlink());
        }
    }

    // Create/ensure new task exists
    let created = ensure_task(client, &home, &branch, Some(&jira_key))?;

    // Delete old worktree if moving to a new location
    if is_move {
        let (old_repo, old_branch) = existing_task.as_ref().unwrap();
        let old_key = format!("{}:{}", old_repo, old_branch);
        if let Err(e) = client.post(&format!("/project/close/{}?remove=true", old_key)) {
            eprintln!("Warning: failed to remove old worktree: {}", e);
        }
    }

    // Refresh cache for the task just created/updated (not every other task)
    let _ = client.post(&format!("/project/refresh-cache/{}", task_key));

    if !opts.quiet_stdout {
        if same_location {
            println!("Updated {}", task_key.hyperlink());
        } else if is_move {
            println!("Moved to {}", task_key.hyperlink());
        } else {
            println!("Created task {} for {}", task_key.hyperlink(), jira_key);
        }
    }

    Ok(Some(created))
}

fn parse_create_target(
    client: &Client,
    target: &str,
    home_project: Option<&str>,
) -> Result<(CreateTarget, Option<(String, String)>), String> {
    // GitHub PR/issue URL or owner/repo#N
    if crate::github::parse_github_ref(target).is_some() {
        return Ok((CreateTarget::GithubRef(target.to_string()), None));
    }

    // JIRA URL or key
    if let Some(jira_key) = crate::handlers::describe::parse_jira_key_or_url(target) {
        let existing = find_task_by_jira_key(client, &jira_key)?;
        return Ok((CreateTarget::JiraKey(jira_key), existing));
    }

    // Bare number (#123 or 123): resolve against current directory's GitHub remote
    if let Ok(number) = target.strip_prefix('#').unwrap_or(target).parse::<u64>() {
        let cwd = std::env::current_dir().map_err(|e| format!("Cannot get cwd: {}", e))?;
        let github_repo = crate::git::github_repo_from_remote(&cwd).ok_or_else(|| {
            format!(
                "Cannot resolve '{}': no GitHub remote in current directory",
                target
            )
        })?;
        let github_ref = format!("{}#{}", github_repo, number);
        return Ok((CreateTarget::GithubRef(github_ref), None));
    }

    // Project key (repo:branch or :branch)
    let key = ProjectKey::parse(target);
    if let Some((repo, branch)) = key.as_task() {
        return Ok((
            CreateTarget::ProjectKey {
                repo: repo.to_string(),
                branch: branch.to_string(),
            },
            None,
        ));
    }

    // Bare branch name when --home-project is explicitly provided
    if let Some(hp) = home_project {
        if !target.is_empty() && !target.contains(char::is_whitespace) {
            return Ok((
                CreateTarget::ProjectKey {
                    repo: hp.to_string(),
                    branch: target.to_string(),
                },
                None,
            ));
        }
    }

    Err(format!(
        "Could not parse target '{}'. Expected: repo:branch, :branch, PR number (#N), PR URL, owner/repo#N, issue URL, JIRA URL, or JIRA key",
        target
    ))
}

fn create_from_github_ref(
    client: &Client,
    github_ref: &str,
    opts: &CreateOptions,
) -> Result<Option<CreatedTask>, String> {
    let encoded: String = url::form_urlencoded::byte_serialize(github_ref.as_bytes()).collect();
    let mut url = format!("/project/create-from-github-ref?ref={}", encoded);
    if let Some(ref hp) = opts.home_project {
        url.push_str(&format!("&home-project={}", hp));
    }
    if opts.dry_run {
        url.push_str("&dry-run=true");
    }
    eprint!("Resolving...");
    let response = client.post(&url)?;
    eprintln!(" done");
    let result: serde_json::Value =
        serde_json::from_str(&response).map_err(|e| format!("Failed to parse response: {}", e))?;

    let created_key = result
        .get("created")
        .and_then(|v| v.as_str())
        .map(|s| s.split(" (").next().unwrap_or(s).to_string());
    let skipped_key = result
        .get("skipped")
        .and_then(|v| v.as_str())
        .map(|s| s.split(" already exists").next().unwrap_or(s).to_string());

    if !opts.quiet_stdout {
        if let Some(ref key_str) = created_key {
            let key = ProjectKey::parse(key_str);
            println!("  {}", key.hyperlink());
        }
        if let Some(ref key_str) = skipped_key {
            let key = ProjectKey::parse(key_str);
            println!("  Skipped: {} already exists", key.hyperlink());
        }
    } else if opts.dry_run {
        if let Some(s) = result.get("created").and_then(|v| v.as_str()) {
            eprintln!("{}", s);
        } else if let Some(s) = result.get("skipped").and_then(|v| v.as_str()) {
            eprintln!("{}", s);
        }
    }

    if let Some(error) = result.get("error").and_then(|v| v.as_str()) {
        return Err(error.to_string());
    }

    if opts.dry_run {
        return Ok(None);
    }

    let project_key = result
        .get("project_key")
        .and_then(|v| v.as_str())
        .map(String::from)
        .or(created_key)
        .or(skipped_key);
    let path = result
        .get("path")
        .and_then(|v| v.as_str())
        .map(String::from);

    Ok(project_key.map(|project_key| CreatedTask { project_key, path }))
}

/// Create or update a task with optional JIRA key
fn ensure_task(
    client: &Client,
    home: &str,
    branch: &str,
    jira_key: Option<&str>,
) -> Result<CreatedTask, String> {
    ensure_task_resolved(client, Some(home), branch, jira_key, None)
}

fn ensure_task_resolved(
    client: &Client,
    home: Option<&str>,
    branch: &str,
    jira_key: Option<&str>,
    base: Option<&str>,
) -> Result<CreatedTask, String> {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    let path = match home {
        Some(h) => {
            query.append_pair("home-project", h);
            format!("/project/create/{}", branch)
        }
        None => format!("/project/create/:{}", branch),
    };
    if let Some(b) = base {
        query.append_pair("base", b);
    }
    let qs = query.finish();
    let url = if qs.is_empty() {
        path
    } else {
        format!("{}?{}", path, qs)
    };
    let response = client.get(&url)?;
    let parsed: serde_json::Value =
        serde_json::from_str(&response).map_err(|e| format!("Failed to parse response: {}", e))?;
    let project_key = parsed
        .get("project_key")
        .and_then(|v| v.as_str())
        .ok_or("Missing 'project_key' in /project/create response")?
        .to_string();
    let path = parsed
        .get("path")
        .and_then(|v| v.as_str())
        .map(String::from);

    if let Some(jira) = jira_key {
        let _ = client.kv_set(&project_key, "jira_key", jira);
    }

    Ok(CreatedTask { project_key, path })
}

fn resolve_effective_repo(
    repo: &str,
    home_project: Option<&str>,
    cwd: Option<&std::path::Path>,
) -> Option<String> {
    if !repo.is_empty() {
        return Some(repo.to_string());
    }
    if let Some(hp) = home_project {
        return Some(hp.to_string());
    }
    let dir = cwd?;
    if !crate::git::is_git_repo(dir) {
        return None;
    }
    let common_dir = crate::git::git_common_dir(dir);
    let common_dir = std::fs::canonicalize(&common_dir).unwrap_or(common_dir);
    let main_repo = common_dir.parent()?;
    Some(config::canonical_project_name(main_repo).to_string())
}

#[cfg(test)]
mod tests {
    use super::{is_create_ref, resolve_effective_repo};
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn bare_branch_resolves_repo_from_cwd() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("wh-test-cwd-repo");
        let subdir = repo.join("nested").join("dir");
        std::fs::create_dir_all(&subdir).unwrap();

        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        git(&repo, &["init"]);
        git(&repo, &["commit", "--allow-empty", "-m", "init"]);

        let wt = temp.path().join("wt-dir");
        git(
            &repo,
            &["worktree", "add", "-b", "other", wt.to_str().unwrap()],
        );

        // From main checkout root, subdirectory, and worktree: resolves to main repo name
        assert_eq!(
            resolve_effective_repo("", None, Some(&repo)).as_deref(),
            Some("wh-test-cwd-repo")
        );
        assert_eq!(
            resolve_effective_repo("", None, Some(&subdir)).as_deref(),
            Some("wh-test-cwd-repo")
        );
        assert_eq!(
            resolve_effective_repo("", None, Some(&wt)).as_deref(),
            Some("wh-test-cwd-repo")
        );

        // Explicit repo or --home-project still wins over cwd
        assert_eq!(
            resolve_effective_repo("explicit", None, Some(&repo)).as_deref(),
            Some("explicit")
        );
        assert_eq!(
            resolve_effective_repo("", Some("hp"), Some(&repo)).as_deref(),
            Some("hp")
        );

        // Non-git directory returns None
        let non_git = temp.path().join("not-a-repo");
        std::fs::create_dir_all(&non_git).unwrap();
        assert_eq!(resolve_effective_repo("", None, Some(&non_git)), None);
    }

    #[test]
    fn create_refs_route_to_create() {
        for target in [
            "https://github.com/temporalio/temporal/pull/11097",
            "https://github.com/temporalio/temporal/issues/42",
            "temporalio/temporal#11097",
            "#123",
            "123",
            "ACT-1234",
            "https://mycompany.atlassian.net/browse/ACT-1234",
        ] {
            assert!(is_create_ref(target), "expected create ref: {target}");
        }
    }

    #[test]
    fn open_targets_do_not_route_to_create() {
        for target in [
            "temporal:my-branch",
            "myrepo",
            "src/cli/task.rs",
            "src/cli/task.rs:42",
            "/abs/path/to/dir",
            "feature/foo",
        ] {
            assert!(!is_create_ref(target), "expected open target: {target}");
        }
    }
}
