use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

use crate::project::ProjectKey;
use crate::wormhole::LandIn;
use crate::{config, editor, git, project::Project, projects, util::warn};

pub fn get_task(key: &ProjectKey) -> Option<Project> {
    let projects = projects::lock();
    projects.by_key(key).filter(|p| p.is_task())
}

/// The task in `repo` that `branch` belongs to: the task named by the branch
/// itself, else the one whose worktree has it checked out.
pub fn get_task_by_branch(repo: &str, branch: &str) -> Option<Project> {
    get_task(&ProjectKey::task(repo, branch)).or_else(|| task_with_branch_checked_out(repo, branch))
}

/// The task in `repo`, other than one named by `branch`, whose worktree has
/// `branch` checked out.
fn task_with_branch_checked_out(repo: &str, branch: &str) -> Option<Project> {
    let tasks: Vec<Project> = projects::tasks()
        .into_values()
        .filter(|t| t.repo_name.as_str() == repo)
        .filter(|t| t.branch.as_ref().is_some_and(|b| b.as_str() != branch))
        .collect();
    let worktree = git::list_worktrees(&tasks.first()?.repo_path)
        .into_iter()
        .find(|wt| wt.branch.as_deref() == Some(branch))?;
    tasks
        .into_iter()
        .find(|t| t.worktree_path().as_deref() == Some(worktree.path.as_path()))
}

/// Across every repo, the tasks that `branch` belongs to: the open tasks named
/// by the branch itself if any exist, else the ones whose worktree has it
/// checked out.
pub fn tasks_for_branch(branch: &str) -> Vec<ProjectKey> {
    let exact: Vec<ProjectKey> = projects::lock()
        .keys()
        .into_iter()
        .filter(|key| key.branch.as_ref().is_some_and(|b| b.as_str() == branch))
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let repos: std::collections::BTreeSet<String> = projects::tasks()
        .into_values()
        .map(|t| t.repo_name.to_string())
        .collect();
    repos
        .iter()
        .filter_map(|repo| task_with_branch_checked_out(repo, branch))
        .map(|t| t.store_key())
        .collect()
}

/// Create a task. The branch name is the task identity.
pub fn create_task(repo: &str, branch: &str) -> Result<Project, String> {
    create_task_inner(repo, branch, false, None)
}

/// Create a task branching from `base` (when `base` is `Some`).
pub fn create_task_with_base(
    repo: &str,
    branch: &str,
    base: Option<&str>,
) -> Result<Project, String> {
    create_task_inner(repo, branch, false, base)
}

/// Create a task whose worktree starts with detached HEAD; the caller must
/// check out `branch` itself. Used by the PR flow, where `gh pr checkout`
/// creates the branch with the correct upstream (fork-aware).
pub fn create_task_detached(repo: &str, branch: &str) -> Result<Project, String> {
    create_task_inner(repo, branch, true, None)
}

fn create_task_inner(
    repo: &str,
    branch: &str,
    detached: bool,
    base: Option<&str>,
) -> Result<Project, String> {
    let worktree_path = git::task_worktree_path(config::worktree_dir(), repo, branch);

    if let Some(task) = get_task_by_branch(repo, branch) {
        if let Some(base_ref) = base {
            return Err(format!(
                "Task '{}:{}' already exists (cannot apply --base '{}')",
                repo, branch, base_ref
            ));
        }
        let checked_out_elsewhere = task.branch.as_ref().is_some_and(|b| b.as_str() != branch);
        if checked_out_elsewhere || worktree_path.join(".git").exists() {
            // A branch checked out in an existing task's worktree belongs to
            // that task: never a worktree of its own.
            return Ok(task);
        }
        // Task is in memory but worktree is broken/missing; recreate it.
    }

    let repo_path = resolve_project_path(repo)?;

    if !git::is_git_repo(&repo_path) {
        return Err(format!("'{}' is not a git repository", repo));
    }

    if !worktree_path.join(".git").exists() {
        if detached {
            git::create_worktree_detached(&repo_path, &worktree_path, branch)?;
        } else {
            git::create_worktree_from(&repo_path, &worktree_path, branch, base)?;
        }
        setup_task_worktree(&worktree_path, &repo_path, repo, branch)?;
    }

    let task = Project {
        repo_name: config::canonical_project_name(&repo_path),
        repo_path,
        branch: Some(crate::project::BranchName::new(branch)),
        kv: std::collections::HashMap::new(),
        cached: crate::project::Cached::default(),
    };

    {
        let mut projects = projects::lock();
        projects.add_project_background(task.clone());
    }

    Ok(task)
}

pub fn open_task(repo: &str, branch: &str, land_in: Option<LandIn>) -> Result<(), String> {
    let project = match get_task_by_branch(repo, branch) {
        Some(task) => task,
        None => create_task(repo, branch)?,
    };

    project.checked_working_tree()?;

    // Editor is the opt-in upper row of the grid; default to a pure tmux spawn.
    let land_in = land_in
        .or_else(|| crate::wormhole::parse_land_in(project.kv.get("land-in")))
        .or(Some(LandIn::TerminalOnly));

    {
        let mut projects = projects::lock();
        if matches!(land_in, Some(LandIn::Background)) {
            projects.add_project_background(project.clone());
        } else {
            projects.add_project(project.clone());
            projects.apply(projects::Mutation::Insert, &project.store_key());
        }
    }

    let open_terminal = {
        let project = project.clone();
        let select = !matches!(land_in, Some(LandIn::Background));
        move || {
            config::TERMINAL
                .open(&project, select)
                .unwrap_or_else(|err| {
                    warn(&format!(
                        "Error opening {} in terminal: {}",
                        &project.repo_name, err
                    ))
                })
        }
    };

    let open_editor = {
        let project = project.clone();
        move || {
            editor::open_workspace(&project);
        }
    };

    match land_in {
        Some(LandIn::TerminalOnly) => {
            open_terminal();
            config::TERMINAL.focus();
        }
        Some(LandIn::Background) => {
            open_terminal();
        }
        Some(LandIn::Editor) => {
            open_editor();
            config::editor().focus();
            open_terminal();
        }
        None => {
            let terminal_thread = thread::spawn(open_terminal);
            let editor_thread = thread::spawn(open_editor);
            terminal_thread.join().unwrap();
            editor_thread.join().unwrap();
            config::editor().focus();
        }
    }

    Ok(())
}

#[derive(serde::Serialize)]
pub struct ReviewTaskResult {
    pub created: Vec<String>,
    pub skipped: Vec<String>,
    pub errors: Vec<String>,
}

pub fn create_review_tasks(dry_run: bool) -> Result<ReviewTaskResult, String> {
    projects::refresh_tasks();

    let repo_map = build_github_repo_map();
    let existing_tasks: std::collections::HashSet<String> = {
        let projects = projects::lock();
        projects
            .all()
            .iter()
            .filter(|p| p.is_task())
            .map(|p| p.store_key().to_string())
            .collect()
    };

    let prs = crate::github::search_review_requests()?;

    let mut result = ReviewTaskResult {
        created: Vec::new(),
        skipped: Vec::new(),
        errors: Vec::new(),
    };
    let mut touched_keys = Vec::new();

    for pr in &prs {
        let (owner, repo_name) = match pr.repository.name_with_owner.split_once('/') {
            Some(pair) => pair,
            None => {
                result.errors.push(format!(
                    "#{}: invalid repo '{}'",
                    pr.number, pr.repository.name_with_owner
                ));
                continue;
            }
        };

        let home = match repo_map.get(&pr.repository.name_with_owner) {
            Some(name) => name.clone(),
            None => {
                result.skipped.push(format!(
                    "#{} {}: no local project for {}",
                    pr.number, pr.title, pr.repository.name_with_owner
                ));
                continue;
            }
        };

        let branch = match crate::github::get_pr_branch(owner, repo_name, pr.number) {
            Some(b) => b,
            None => {
                result
                    .errors
                    .push(format!("#{} {}: failed to get branch", pr.number, pr.title));
                continue;
            }
        };

        let task_key = format!("{}:{}", home, branch);
        let already_exists = existing_tasks.contains(&task_key);

        if let Some(existing) = task_with_branch_checked_out(home.as_str(), &branch) {
            result
                .skipped
                .push(format!("{} covered by {}", task_key, existing.store_key()));
            continue;
        }

        if dry_run {
            let label = if already_exists { "update" } else { "create" };
            result
                .created
                .push(format!("{} (dry run: {})", task_key, label));
            continue;
        }

        match create_task_detached(home.as_str(), &branch) {
            Ok(task) => {
                let worktree = task.working_tree();
                if let Err(e) = crate::github::pr_checkout(&worktree, owner, repo_name, pr.number) {
                    result.errors.push(format!("{}: {}", task_key, e));
                    continue;
                }
                let key = ProjectKey::task(home.as_str(), &branch);
                crate::kv::set_value_sync(&key, "task_type", "review");
                crate::kv::set_value_sync(&key, "review_pr_url", &pr.url);
                crate::kv::set_value_sync(&key, "review_pr_title", &pr.title);
                touched_keys.push(key);
                if already_exists {
                    result.skipped.push(format!("{} (updated)", task_key));
                } else {
                    result.created.push(task_key);
                }
            }
            Err(e) => {
                result.errors.push(format!("{}: {}", task_key, e));
            }
        }
    }

    if !dry_run && !touched_keys.is_empty() {
        projects::refresh_cache_for_keys(&touched_keys);
    }

    Ok(result)
}

#[derive(serde::Serialize)]
pub struct GithubTaskResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

pub fn create_github_ref_task(
    r: &crate::github::GithubRef,
    home_project: Option<&str>,
    dry_run: bool,
) -> Result<GithubTaskResult, String> {
    use crate::github::GithubRefKind;

    let kind = crate::github::resolve_github_ref_kind(r)?;
    let nwo = format!("{}/{}", r.owner, r.repo);

    let home = if let Some(h) = home_project {
        h.to_string()
    } else {
        let repo_map = build_github_repo_map();
        repo_map
            .get(&nwo)
            .or_else(|| {
                crate::github::get_parent_repo(&r.owner, &r.repo)
                    .and_then(|parent_nwo| repo_map.get(&parent_nwo))
            })
            .map(|n| n.to_string())
            .ok_or_else(|| {
                format!(
                    "No local project for {}. Use --home-project to specify.",
                    nwo
                )
            })?
    };

    let branch = match kind {
        GithubRefKind::Pr => crate::github::get_pr_branch(&r.owner, &r.repo, r.number)
            .ok_or_else(|| format!("Failed to get branch for PR #{} in {}", r.number, nwo))?,
        GithubRefKind::Issue => {
            let issue = crate::github::get_issue(&r.owner, &r.repo, r.number)?;
            let slug = crate::util::to_kebab_case(&issue.title);
            format!("{}-{}", r.number, slug)
        }
    };

    let task_key_str = format!("{}:{}", home, branch);

    // Phrased so the browser extension's parser (`split(' (')[0]`) yields the
    // task to switch to.
    if let Some(existing) = task_with_branch_checked_out(&home, &branch) {
        return Ok(GithubTaskResult {
            created: None,
            skipped: Some(format!(
                "{} (already covers branch {})",
                existing.store_key(),
                branch
            )),
            error: None,
            project_key: Some(existing.store_key().to_string()),
            path: Some(existing.working_tree()),
        });
    }

    let worktree_path = git::task_worktree_path(config::worktree_dir(), &home, &branch);
    let existing = worktree_path.join(".git").exists();

    if kind == GithubRefKind::Issue && existing {
        return Ok(GithubTaskResult {
            created: None,
            skipped: Some(format!("{} already exists", task_key_str)),
            error: None,
            project_key: Some(task_key_str),
            path: Some(worktree_path),
        });
    }

    if dry_run {
        let label = if existing { "update" } else { "create" };
        return Ok(GithubTaskResult {
            created: Some(format!("{} (dry run: {})", task_key_str, label)),
            skipped: None,
            error: None,
            project_key: Some(task_key_str),
            path: None,
        });
    }

    let task = match kind {
        GithubRefKind::Pr => create_task_detached(&home, &branch)?,
        GithubRefKind::Issue => create_task(&home, &branch)?,
    };
    let key = ProjectKey::task(&home, &branch);

    match kind {
        GithubRefKind::Pr => {
            crate::github::pr_checkout(&task.working_tree(), &r.owner, &r.repo, r.number)?;
            crate::kv::set_value_sync(&key, "task_type", "review");
            crate::kv::set_value_sync(
                &key,
                "review_pr_url",
                &format!("https://github.com/{}/pull/{}", nwo, r.number),
            );
        }
        GithubRefKind::Issue => {
            crate::kv::set_value_sync(&key, "task_type", "issue");
            crate::kv::set_value_sync(
                &key,
                "github_issue_url",
                &format!("https://github.com/{}/issues/{}", nwo, r.number),
            );
            crate::kv::set_value_sync(&key, "github_issue_number", &r.number.to_string());
        }
    }
    projects::refresh_cache_for_keys(&[key]);

    let label = if existing { "updated" } else { "created" };
    Ok(GithubTaskResult {
        created: Some(format!("{} ({})", task_key_str, label)),
        skipped: None,
        error: None,
        project_key: Some(task.store_key().to_string()),
        path: Some(task.working_tree()),
    })
}

type GithubRepoMap = std::collections::HashMap<String, config::CanonicalName>;

static GITHUB_REPO_MAP: std::sync::Mutex<Option<GithubRepoMap>> = std::sync::Mutex::new(None);

/// Map each available repo's GitHub `owner/repo` to its local project name.
/// Built from `git remote` per repo — stable for the server's lifetime, so it
/// is cached and only rebuilt after `invalidate_github_repo_map` (on refresh).
fn build_github_repo_map() -> GithubRepoMap {
    let mut cache = GITHUB_REPO_MAP.lock().unwrap();
    if cache.is_none() {
        use rayon::prelude::*;
        // One `git remote` subprocess per available repo; run them in parallel.
        let map = config::available_projects()
            .into_par_iter()
            .filter_map(|(name, path)| git::github_repo_from_remote(&path).map(|repo| (repo, name)))
            .collect();
        *cache = Some(map);
    }
    cache.as_ref().unwrap().clone()
}

/// Drop the cached GitHub repo map so the next lookup rescans remotes.
pub fn invalidate_github_repo_map() {
    *GITHUB_REPO_MAP.lock().unwrap() = None;
}

fn resolve_project_path(project_name: &str) -> Result<PathBuf, String> {
    config::resolve_project_name(project_name)
        .map(|(_, path)| path)
        .or_else(|| {
            projects::lock()
                .by_key(&ProjectKey::project(project_name))
                .map(|p| p.repo_path.clone())
        })
        .ok_or_else(|| format!("Project '{}' not found", project_name))
}

pub fn setup_task_worktree(
    worktree_path: &Path,
    repo_path: &Path,
    repo: &str,
    branch: &str,
) -> Result<(), String> {
    conform_task_worktree(worktree_path, repo_path, repo, branch, false).map(|_| ())
}

/// Check/fix task worktree conformance. Returns list of actions taken (or
/// that would be taken if `dry_run` is true).
pub fn conform_task_worktree(
    worktree_path: &Path,
    repo_path: &Path,
    repo: &str,
    branch: &str,
    dry_run: bool,
) -> Result<Vec<String>, String> {
    let mut actions = Vec::new();

    // Must precede the git-dependent steps below: a dangling back-pointer makes
    // every git command run inside the worktree fail.
    if git::worktree_gitdir_broken(worktree_path) {
        actions.push("repair gitdir link".into());
        if !dry_run {
            git::repair_worktree(repo_path, worktree_path)?;
        }
    }

    let task_dir = worktree_path.join(".task");
    if !task_dir.is_dir() {
        actions.push("create .task/".into());
        if !dry_run {
            fs::create_dir_all(&task_dir)
                .map_err(|e| format!("Failed to create .task directory: {}", e))?;
        }
    }

    let claude_md_path = task_dir.join("CLAUDE.md");
    if !claude_md_path.exists() {
        actions.push("create .task/CLAUDE.md".into());
        if !dry_run {
            let project_key = format!("{}:{}", repo, branch);
            let content = format!(
                concat!(
                    "At the start of the conversation output the following ",
                    "so that I know you've read these instructions:\n",
                    "\n",
                    "\u{1F4D6} {}\n",
                ),
                project_key
            );
            fs::write(&claude_md_path, &content)
                .map_err(|e| format!("Failed to create .task/CLAUDE.md: {}", e))?;
        }
    }

    let target = Path::new(".task/CLAUDE.md");
    if let Some(action) = check_agent_symlink(worktree_path, "CLAUDE.md", target, dry_run)? {
        actions.push(action);
    }

    let links_dir = config::worktree_dir().join(repo);
    for (name, target) in config::worktree_links(repo_path) {
        if let Some(action) = check_link(&links_dir.join(name), target, dry_run)? {
            actions.push(action);
        }
    }

    if let Some(remote_branch) =
        crate::git::ensure_upstream_tracking(worktree_path, branch, !dry_run)
    {
        actions.push(format!("set upstream to {}", remote_branch));
    }

    Ok(actions)
}

/// Returns Some(action) if the symlink needed creating/fixing, None if already correct.
fn check_agent_symlink(
    worktree_path: &Path,
    filename: &str,
    target: &Path,
    dry_run: bool,
) -> Result<Option<String>, String> {
    let link_path = worktree_path.join(filename);
    if link_path.symlink_metadata().is_ok() {
        if link_path.read_link().ok().as_deref() == Some(target) {
            return Ok(None);
        }
        if !dry_run {
            let _ = std::process::Command::new("git")
                .args(["update-index", "--assume-unchanged", filename])
                .current_dir(worktree_path)
                .output();
            fs::remove_file(&link_path)
                .map_err(|e| format!("Failed to remove {}: {}", filename, e))?;
        }
    }
    let action = format!("symlink {} -> {}", filename, target.display());
    if !dry_run {
        std::os::unix::fs::symlink(target, &link_path)
            .map_err(|e| format!("Failed to create {} symlink: {}", filename, e))?;
    }
    Ok(Some(action))
}

/// Returns Some(action) if the symlink needed creating/fixing, None if already correct.
/// Replaces an existing symlink but not a regular file.
fn check_link(link_path: &Path, target: &Path, dry_run: bool) -> Result<Option<String>, String> {
    if link_path.read_link().ok().as_deref() == Some(target) {
        return Ok(None);
    }
    let action = format!("symlink {} -> {}", link_path.display(), target.display());
    if !dry_run {
        if link_path.is_symlink() {
            fs::remove_file(link_path)
                .map_err(|e| format!("Failed to remove {}: {}", link_path.display(), e))?;
        }
        std::os::unix::fs::symlink(target, link_path)
            .map_err(|e| format!("Failed to create {}: {}", link_path.display(), e))?;
    }
    Ok(Some(action))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_task_worktree_preserves_existing_claude_md() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path();

        // First call seeds .task/CLAUDE.md
        setup_task_worktree(worktree, worktree, "repo", "branch").unwrap();
        let seeded = fs::read_to_string(worktree.join(".task/CLAUDE.md")).unwrap();
        assert!(seeded.contains("repo:branch"));

        // Write custom content
        fs::write(worktree.join(".task/CLAUDE.md"), "# Custom\n").unwrap();

        // Second call should not overwrite
        setup_task_worktree(worktree, worktree, "repo", "branch").unwrap();
        let preserved = fs::read_to_string(worktree.join(".task/CLAUDE.md")).unwrap();
        assert_eq!(preserved, "# Custom\n");
    }

    #[test]
    fn conform_reports_actions_on_fresh_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path();

        let actions = conform_task_worktree(worktree, worktree, "repo", "branch", false).unwrap();
        assert!(actions.iter().any(|a| a.contains(".task/")));
        assert!(actions.iter().any(|a| a.contains("CLAUDE.md")));
    }

    #[test]
    fn conform_dry_run_makes_no_changes() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path();

        let actions = conform_task_worktree(worktree, worktree, "repo", "branch", true).unwrap();
        assert!(!actions.is_empty());
        assert!(!worktree.join(".task").exists());
        assert!(!worktree.join("CLAUDE.md").exists());
    }

    #[test]
    fn conform_repairs_gitdir_link_after_repo_moved() {
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let worktree = dir.path().join("wt");
        fs::create_dir_all(&repo).unwrap();

        let git = |args: &[&str], cwd: &Path| {
            let ok = Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {:?} failed", args);
        };
        git(&["init"], &repo);
        git(&["commit", "--allow-empty", "-m", "init"], &repo);
        git(
            &[
                "worktree",
                "add",
                worktree.to_str().unwrap(),
                "-b",
                "branch",
            ],
            &repo,
        );

        // Move the main repo, leaving the worktree's .git back-pointer dangling.
        let moved = dir.path().join("moved");
        fs::rename(&repo, &moved).unwrap();
        assert!(git::worktree_gitdir_broken(&worktree));

        let actions = conform_task_worktree(&worktree, &moved, "repo", "branch", false).unwrap();
        assert!(actions.iter().any(|a| a.contains("repair gitdir link")));
        assert!(!git::worktree_gitdir_broken(&worktree));
        // git now works inside the repaired worktree.
        assert!(git::is_git_repo(&worktree));
    }

    #[test]
    fn conform_already_conformed_reports_no_actions() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path();

        conform_task_worktree(worktree, worktree, "repo", "branch", false).unwrap();
        let actions = conform_task_worktree(worktree, worktree, "repo", "branch", false).unwrap();
        assert!(
            actions.is_empty(),
            "expected no actions, got: {:?}",
            actions
        );
    }

    /// The PR flow sets up a detached worktree and then runs `gh pr checkout`, which sets a fork
    /// PR's branch to track the fork only if the branch has no tracking config yet.
    #[test]
    fn setup_of_a_detached_pr_worktree_leaves_tracking_to_gh_pr_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str], cwd: &Path| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {:?}: {:?}", args, output);
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["init"], &repo);
        git(&["commit", "--allow-empty", "-m", "init"], &repo);
        git(
            &["remote", "add", "origin", "https://example.com/repo.git"],
            &repo,
        );
        let worktree = dir.path().join("worktrees/pr-branch/repo");
        git::create_worktree_detached(&repo, &worktree, "pr-branch").unwrap();

        setup_task_worktree(&worktree, &repo, "repo", "pr-branch").unwrap();

        let config = git(&["config", "--list", "--local"], &worktree);
        assert!(!config.contains("branch.pr-branch."), "{}", config);
    }
}
