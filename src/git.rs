use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Returns the common git directory shared by all worktrees.
/// Uses `git rev-parse --git-common-dir` which handles regular repos,
/// submodules, and worktrees correctly.
pub fn git_common_dir(repo_path: &Path) -> PathBuf {
    let output = Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(repo_path)
        .output();

    if let Ok(output) = output {
        if output.status.success() {
            let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let path = PathBuf::from(&path_str);
            if path.is_absolute() {
                return path;
            } else {
                return repo_path.join(path);
            }
        }
    }
    repo_path.join(".git")
}

/// The git directory of the working tree at `path`: for a linked worktree,
/// its private `<common dir>/worktrees/<name>`, which git deletes with the
/// worktree.
pub fn git_dir(path: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(path)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
}

pub fn is_git_repo(path: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Return the canonical root directory of the git working tree containing `path`,
/// or `None` if `path` is not inside a git working tree.
pub fn toplevel(path: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    Some(std::fs::canonicalize(&root).unwrap_or(root))
}

/// Returns true if the path is a git worktree (not a main repo or submodule).
/// Worktrees have .git as a file pointing to a .git/worktrees/ directory.
/// Submodules also have .git as a file, but point to .git/modules/.
pub fn is_worktree(path: &Path) -> bool {
    let git_path = path.join(".git");
    if !git_path.is_file() {
        return false;
    }
    // Read the .git file to check if it points to a worktrees directory
    if let Ok(content) = std::fs::read_to_string(&git_path) {
        // Format: "gitdir: /path/to/repo/.git/worktrees/branch-name"
        if let Some(gitdir) = content.strip_prefix("gitdir:") {
            return gitdir.trim().contains("/worktrees/");
        }
    }
    false
}

/// Returns true if `worktree_path`'s `.git` back-pointer references a gitdir
/// that no longer exists — e.g. the main repo was moved or removed, leaving the
/// worktree's link dangling so that git commands run inside it fail.
pub fn worktree_gitdir_broken(worktree_path: &Path) -> bool {
    let Ok(content) = std::fs::read_to_string(worktree_path.join(".git")) else {
        return false;
    };
    match content.strip_prefix("gitdir:") {
        Some(gitdir) => !Path::new(gitdir.trim()).exists(),
        None => false,
    }
}

/// Repairs the two-way links between a repo and its worktree, fixing the
/// worktree's `.git` back-pointer after the main repo has moved.
pub fn repair_worktree(repo_path: &Path, worktree_path: &Path) -> Result<(), String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_path)
        .args(["worktree", "repair"])
        .arg(worktree_path)
        .output()
        .map_err(|e| format!("git worktree repair failed to run: {}", e))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

pub fn github_repo_from_remote(path: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    parse_github_repo(&url)
}

fn parse_github_repo(url: &str) -> Option<String> {
    let rest = if let Some(r) = url.strip_prefix("git@github.com:") {
        r
    } else if let Some(r) = url.strip_prefix("https://github.com/") {
        r
    } else if url.contains("@github.com:") {
        // Handle org-*@github.com:owner/repo format (GitHub App SSH URLs)
        url.split("@github.com:").nth(1)?
    } else {
        return None;
    };
    Some(rest.strip_suffix(".git").unwrap_or(rest).to_string())
}

pub struct Worktree {
    pub path: PathBuf,
    #[allow(dead_code)]
    pub branch: Option<String>,
}

pub fn list_worktrees(repo_path: &Path) -> Vec<Worktree> {
    let output = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(repo_path)
        .output();

    let output = match output {
        Ok(o) if o.status.success() => o,
        _ => return vec![],
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_worktree_list(&stdout)
}

fn parse_worktree_list(output: &str) -> Vec<Worktree> {
    let mut worktrees = vec![];
    let mut current_path: Option<PathBuf> = None;
    let mut current_branch: Option<String> = None;

    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(path) = current_path.take() {
                worktrees.push(Worktree {
                    path,
                    branch: current_branch.take(),
                });
            }
            current_path = Some(PathBuf::from(path));
            current_branch = None;
        } else if let Some(branch) = line.strip_prefix("branch refs/heads/") {
            current_branch = Some(branch.to_string());
        }
    }

    if let Some(path) = current_path {
        worktrees.push(Worktree {
            path,
            branch: current_branch,
        });
    }

    worktrees
}

#[cfg(test)]
pub fn create_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
) -> Result<(), String> {
    create_worktree_from(repo_path, worktree_path, branch_name, None)
}

pub fn create_worktree_from(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
    base: Option<&str>,
) -> Result<(), String> {
    prepare_worktree_dir(worktree_path)?;

    let args = if let Some(base_ref) = base {
        if branch_exists(repo_path, branch_name) {
            return Err(format!(
                "Branch '{}' already exists (cannot apply --base '{}')",
                branch_name, base_ref
            ));
        }
        vec![
            "worktree",
            "add",
            "-b",
            branch_name,
            worktree_path.to_str().unwrap(),
            base_ref,
        ]
    } else {
        if !branch_exists(repo_path, branch_name) {
            fetch_branch(repo_path, branch_name);
        }
        let remote_start_point = remote_with_branch(repo_path, branch_name)
            .map(|remote| format!("{}/{}", remote, branch_name));

        if branch_exists(repo_path, branch_name) {
            if let Some(existing_path) = branch_checked_out_at(repo_path, branch_name) {
                vacate_branch(&existing_path, branch_name)?;
            }
            vec![
                "worktree",
                "add",
                worktree_path.to_str().unwrap(),
                branch_name,
            ]
        } else if let Some(start_point) = remote_start_point {
            return add_worktree(repo_path, worktree_path, branch_name, &start_point);
        } else {
            vec![
                "worktree",
                "add",
                "-b",
                branch_name,
                worktree_path.to_str().unwrap(),
                "HEAD",
            ]
        }
    };

    let output = Command::new("git")
        .args(&args)
        .current_dir(repo_path)
        .output()
        .map_err(|e| format!("Failed to run git worktree: {}", e))?;

    if output.status.success() {
        ensure_upstream_tracking(worktree_path, branch_name, true);
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("git worktree add failed: {}", stderr.trim()))
    }
}

fn add_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
    start_point: &str,
) -> Result<(), String> {
    let output = Command::new("git")
        .args([
            "worktree",
            "add",
            "-b",
            branch_name,
            worktree_path.to_str().unwrap(),
            start_point,
        ])
        .current_dir(repo_path)
        .output()
        .map_err(|e| format!("Failed to run git worktree: {}", e))?;

    if output.status.success() {
        ensure_upstream_tracking(worktree_path, branch_name, true);
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("git worktree add failed: {}", stderr.trim()))
    }
}

/// Create a worktree with detached HEAD, from which the caller will check out
/// `branch_name`. The PR flow uses this so that `gh pr checkout` creates the
/// branch itself, setting the correct upstream (including the fork remote for
/// fork PRs).
pub fn create_worktree_detached(
    repo_path: &Path,
    worktree_path: &Path,
    branch_name: &str,
) -> Result<(), String> {
    prepare_worktree_dir(worktree_path)?;
    if let Some(existing_path) = branch_checked_out_at(repo_path, branch_name) {
        vacate_branch(&existing_path, branch_name)?;
    }
    let output = Command::new("git")
        .args([
            "worktree",
            "add",
            "--detach",
            worktree_path.to_str().unwrap(),
            "HEAD",
        ])
        .current_dir(repo_path)
        .output()
        .map_err(|e| format!("Failed to run git worktree: {}", e))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("git worktree add failed: {}", stderr.trim()))
    }
}

fn prepare_worktree_dir(worktree_path: &Path) -> Result<(), String> {
    if let Some(parent) = worktree_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory {}: {}", parent.display(), e))?;
    }
    // Remove broken remnant (exists but not a git worktree) to avoid
    // `git worktree add` failing with "already exists".
    if worktree_path.exists() && !worktree_path.join(".git").exists() {
        std::fs::remove_dir_all(worktree_path)
            .map_err(|e| format!("Failed to remove broken worktree dir: {}", e))?;
    }
    Ok(())
}

/// If the branch has no upstream, set it to the same-named branch on the
/// default remote (`origin`, or the repo's only remote), even if the remote
/// branch does not exist locally yet (e.g. a wormhole-created branch not yet
/// pushed), so `git push`/`git pull` work once it is.
/// A branch that does not exist yet is left alone: in the PR flow, `gh pr
/// checkout` creates it and sets its upstream (the fork, for a fork PR) only if
/// it has no tracking config.
/// Returns the upstream (e.g. `origin/main`) if one was set or would be set,
/// or `None` if tracking was already set, the branch does not exist, or the
/// repo has no suitable remote.
/// When `apply` is true, actually sets the upstream; when false, only checks.
pub fn ensure_upstream_tracking(
    worktree_path: &Path,
    branch_name: &str,
    apply: bool,
) -> Option<String> {
    if !branch_exists(worktree_path, branch_name) || has_upstream(worktree_path, branch_name) {
        return None;
    }
    let remote = default_remote(worktree_path)?;
    if apply {
        let set = |key: &str, value: String| {
            let _ = Command::new("git")
                .args(["config", &format!("branch.{}.{}", branch_name, key), &value])
                .current_dir(worktree_path)
                .output();
        };
        set("remote", remote.clone());
        set("merge", format!("refs/heads/{}", branch_name));
    }
    Some(format!("{}/{}", remote, branch_name))
}

fn has_upstream(worktree_path: &Path, branch_name: &str) -> bool {
    Command::new("git")
        .args(["config", &format!("branch.{}.remote", branch_name)])
        .current_dir(worktree_path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// The remote to track for new branches: `origin` if it exists, else the
/// repo's only remote, else None.
fn default_remote(worktree_path: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["remote"])
        .current_dir(worktree_path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let remotes: Vec<&str> = stdout.lines().collect();
    if remotes.contains(&"origin") {
        Some("origin".to_string())
    } else if remotes.len() == 1 {
        Some(remotes[0].to_string())
    } else {
        None
    }
}

fn branch_exists(repo_path: &Path, branch_name: &str) -> bool {
    Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{}", branch_name),
        ])
        .current_dir(repo_path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Best-effort fetch of `branch_name` from the default remote into its
/// remote-tracking ref, so a worktree can be created from an as-yet-unfetched
/// branch. Silent on failure (offline, no such remote branch, etc).
fn fetch_branch(repo_path: &Path, branch_name: &str) {
    let Some(remote) = default_remote(repo_path) else {
        return;
    };
    let mut cmd = Command::new("git");
    cmd.args([
        "fetch",
        &remote,
        &format!("refs/heads/{0}:refs/remotes/{1}/{0}", branch_name, remote),
    ])
    .current_dir(repo_path)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_SSH_COMMAND", non_interactive_ssh_command());
    let _ = crate::util::output_with_timeout(&mut cmd, Duration::from_secs(20), "git fetch");
}

/// The wormhole server has no tty and nulls stdin, so an interactive SSH
/// passphrase prompt would block invisibly until the timeout. BatchMode makes
/// ssh fail fast instead, preserving any user-configured ssh command.
pub fn non_interactive_ssh_command() -> String {
    let base = std::env::var("GIT_SSH_COMMAND").unwrap_or_else(|_| "ssh".to_string());
    format!("{base} -o BatchMode=yes -o ConnectTimeout=8")
}

/// The remote (preferring `origin`) that has a remote-tracking branch for
/// `branch_name`, or `None` if no fetched remote branch exists.
fn remote_with_branch(repo_path: &Path, branch_name: &str) -> Option<String> {
    let remote = default_remote(repo_path)?;
    let exists = Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/remotes/{}/{}", remote, branch_name),
        ])
        .current_dir(repo_path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    exists.then_some(remote)
}

fn branch_checked_out_at(repo_path: &Path, branch_name: &str) -> Option<PathBuf> {
    for wt in list_worktrees(repo_path) {
        if wt.branch.as_deref() == Some(branch_name) {
            return Some(wt.path);
        }
    }
    None
}

/// Free a branch by switching the checkout at `path` to the default branch.
/// Fails if the working tree has uncommitted changes.
fn vacate_branch(path: &Path, branch_name: &str) -> Result<(), String> {
    if !is_working_tree_clean(path) {
        return Err(format!(
            "Branch '{}' is checked out at {} with uncommitted changes. \
             Commit or stash changes there first.",
            branch_name,
            path.display()
        ));
    }
    let target = default_branch(path);
    if let Some(ref branch) = target {
        let output = Command::new("git")
            .args(["switch", branch])
            .current_dir(path)
            .output()
            .map_err(|e| format!("Failed to switch branch at {}: {}", path.display(), e))?;
        if output.status.success() {
            return Ok(());
        }
    }
    // Default branch unavailable or already checked out elsewhere; detach HEAD.
    let output = Command::new("git")
        .args(["switch", "--detach"])
        .current_dir(path)
        .output()
        .map_err(|e| format!("Failed to detach HEAD at {}: {}", path.display(), e))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "Failed to vacate branch '{}' at {}: {}",
            branch_name,
            path.display(),
            stderr.trim()
        ))
    }
}

fn is_working_tree_clean(path: &Path) -> bool {
    Command::new("git")
        .args(["status", "--porcelain", "-uno"])
        .current_dir(path)
        .output()
        .map(|o| o.status.success() && o.stdout.is_empty())
        .unwrap_or(false)
}

fn default_branch(repo_path: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["symbolic-ref", "refs/remotes/origin/HEAD"])
        .current_dir(repo_path)
        .output()
        .ok()?;
    if output.status.success() {
        let full_ref = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return full_ref
            .strip_prefix("refs/remotes/origin/")
            .map(String::from);
    }
    for name in ["main", "master"] {
        if branch_exists(repo_path, name) {
            return Some(name.to_string());
        }
    }
    None
}

pub fn task_worktree_path(worktree_dir: &Path, repo_name: &str, branch: &str) -> PathBuf {
    worktree_dir
        .join(repo_name)
        .join(encode_branch_for_path(branch))
        .join(repo_name)
}

/// Find directories under `worktree_base` that look like worktrees
/// but are not recognized by git.
pub fn find_orphan_worktree_dirs(repo_path: &Path, worktree_base: &Path) -> Vec<PathBuf> {
    let base = worktree_base;
    if !base.exists() {
        return vec![];
    }
    let known: std::collections::HashSet<PathBuf> = list_worktrees(repo_path)
        .into_iter()
        .filter_map(|wt| wt.path.canonicalize().ok())
        .collect();

    let mut orphans = vec![];
    let branch_dirs = match std::fs::read_dir(&base) {
        Ok(d) => d,
        Err(_) => return vec![],
    };
    for branch_entry in branch_dirs.flatten() {
        let branch_path = branch_entry.path();
        if !branch_path.is_dir() {
            continue;
        }
        let repo_dirs = match std::fs::read_dir(&branch_path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        for repo_entry in repo_dirs.flatten() {
            let path = repo_entry.path();
            if !path.is_dir() {
                continue;
            }
            if !path.join(".git").is_file() {
                // Directory matches worktree naming convention but has no .git —
                // leftover from failed worktree creation or corrupted state.
                orphans.push(path);
                continue;
            }
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !known.contains(&canonical) {
                orphans.push(path);
            }
        }
    }
    orphans
}

/// Encode a branch name for use as a single flat path component.
/// Replaces `/` with `--`. This means wormhole cannot distinguish
/// branches `foo/bar` and `foo--bar`; we accept this trade-off.
pub fn encode_branch_for_path(branch: &str) -> String {
    branch.replace('/', "--")
}

/// The branch identifying the project whose worktree is at `worktree_path`:
/// the one its directory encodes (see `task_worktree_path`), whatever branch is
/// checked out there, and whether or not that branch still exists. Since the
/// encoding is lossy, the directory name is decoded as `checked_out` or a local
/// branch if one of those encodes to it, else on the assumption that `--` came
/// from `/`. `local_branches` costs a git call, so it is called only when
/// `checked_out` doesn't match.
pub fn worktree_project_branch(
    worktree_path: &Path,
    checked_out: &str,
    local_branches: impl FnOnce() -> Vec<String>,
) -> Option<String> {
    let encoded = worktree_path.parent()?.file_name()?.to_str()?;
    if encode_branch_for_path(checked_out) == encoded {
        return Some(checked_out.to_string());
    }
    Some(
        local_branches()
            .into_iter()
            .find(|b| encode_branch_for_path(b) == encoded)
            .unwrap_or_else(|| encoded.replace("--", "/")),
    )
}

pub fn list_branches(repo_path: &Path) -> Vec<String> {
    let output = Command::new("git")
        .args(["for-each-ref", "--format=%(refname:short)", "refs/heads/"])
        .current_dir(repo_path)
        .output();

    match output {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|s| s.to_string())
            .collect(),
        _ => vec![],
    }
}

pub fn remove_worktree(repo_path: &Path, worktree_path: &Path) -> Result<(), String> {
    let output = Command::new("git")
        .args([
            "worktree",
            "remove",
            "--force",
            worktree_path.to_str().unwrap(),
        ])
        .current_dir(repo_path)
        .output()
        .map_err(|e| format!("Failed to run git worktree remove: {}", e))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("git worktree remove failed: {}", stderr.trim()))
    }
}

pub fn github_file_url(repo_path: &Path, file_path: &str) -> Option<String> {
    let remote = Command::new("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(repo_path)
        .output()
        .ok()?;
    if !remote.status.success() {
        return None;
    }
    let remote_url = String::from_utf8_lossy(&remote.stdout).trim().to_string();

    let branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_path)
        .output()
        .ok()?;
    if !branch.status.success() {
        return None;
    }
    let branch_name = String::from_utf8_lossy(&branch.stdout).trim().to_string();

    // Convert git URL to GitHub blob URL
    // Handles: git@github.com:owner/repo.git, https://github.com/owner/repo.git
    let github_base = if remote_url.starts_with("git@github.com:") {
        remote_url
            .strip_prefix("git@github.com:")?
            .strip_suffix(".git")
            .or(Some(remote_url.strip_prefix("git@github.com:")?))?
            .to_string()
    } else if remote_url.starts_with("https://github.com/") {
        remote_url
            .strip_prefix("https://github.com/")?
            .strip_suffix(".git")
            .or(Some(remote_url.strip_prefix("https://github.com/")?))?
            .to_string()
    } else {
        return None;
    };

    Some(format!(
        "https://github.com/{}/blob/{}/{}",
        github_base, branch_name, file_path
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_worktree_list() {
        let output = r#"worktree /Users/dan/src/temporal
HEAD abc123
branch refs/heads/main

worktree /Users/dan/src/temporal/.git/wormhole/worktrees/ACT-1234/temporal
HEAD def456
branch refs/heads/ACT-1234

worktree /Users/dan/src/temporal/.git/wormhole/worktrees/ACT-5678/temporal
HEAD 789abc
detached
"#;
        let worktrees = parse_worktree_list(output);
        assert_eq!(worktrees.len(), 3);
        assert_eq!(worktrees[0].path, PathBuf::from("/Users/dan/src/temporal"));
        assert_eq!(worktrees[0].branch, Some("main".to_string()));
        assert_eq!(
            worktrees[1].path,
            PathBuf::from("/Users/dan/src/temporal/.git/wormhole/worktrees/ACT-1234/temporal")
        );
        assert_eq!(worktrees[1].branch, Some("ACT-1234".to_string()));
        assert_eq!(
            worktrees[2].path,
            PathBuf::from("/Users/dan/src/temporal/.git/wormhole/worktrees/ACT-5678/temporal")
        );
        assert_eq!(worktrees[2].branch, None);
    }

    #[test]
    fn test_git_common_dir_submodule() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        let child_src = temp.path().join("child_src");

        // Create child repo
        fs::create_dir_all(&child_src).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&child_src)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&child_src)
            .output()
            .unwrap();

        // Create parent repo with submodule
        fs::create_dir_all(&parent).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&parent)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&parent)
            .output()
            .unwrap();
        Command::new("git")
            .args([
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                child_src.to_str().unwrap(),
                "child",
            ])
            .current_dir(&parent)
            .output()
            .unwrap();

        let submodule = parent.join("child");
        assert!(
            submodule.join(".git").is_file(),
            ".git should be a file in submodule"
        );

        // git_common_dir should return parent's modules dir
        let common = git_common_dir(&submodule);
        assert!(
            common.to_string_lossy().contains("modules/child"),
            "common dir should be in parent's modules: {:?}",
            common
        );

        // task_worktree_path should use the worktree_dir, not the gitdir
        let wt = task_worktree_path(Path::new("/worktrees"), "child", "my-branch");
        assert_eq!(wt, PathBuf::from("/worktrees/child/my-branch/child"));
    }

    #[test]
    fn test_create_worktree_existing_branch() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        // Create branch without worktree
        Command::new("git")
            .args(["branch", "ACT-123"])
            .current_dir(&repo)
            .output()
            .unwrap();

        assert!(branch_exists(&repo, "ACT-123"));

        let worktree_path = repo.join("worktrees/ACT-123");
        let result = create_worktree(&repo, &worktree_path, "ACT-123");
        assert!(result.is_ok(), "create_worktree failed: {:?}", result);
        assert!(worktree_path.exists());
    }

    #[test]
    fn test_create_worktree_new_branch_sets_optimistic_upstream() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["remote", "add", "origin", "git@github.com:owner/repo.git"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let worktree_path = repo.join("worktrees/feat-x");
        create_worktree(&repo, &worktree_path, "feat-x").unwrap();

        assert_eq!(git_config(&worktree_path, "branch.feat-x.remote"), "origin");
        assert_eq!(
            git_config(&worktree_path, "branch.feat-x.merge"),
            "refs/heads/feat-x"
        );
    }

    #[test]
    fn test_create_worktree_sets_upstream_to_existing_remote_branch() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["remote", "add", "origin", "git@github.com:owner/repo.git"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["update-ref", "refs/remotes/origin/feat-x", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let worktree_path = repo.join("worktrees/feat-x");
        create_worktree(&repo, &worktree_path, "feat-x").unwrap();

        let upstream = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "feat-x@{upstream}"])
            .current_dir(&worktree_path)
            .output()
            .unwrap();
        assert!(upstream.status.success());
        assert_eq!(
            String::from_utf8_lossy(&upstream.stdout).trim(),
            "origin/feat-x"
        );
    }

    #[test]
    fn test_create_worktree_checks_out_existing_remote_branch_commit() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["remote", "add", "origin", "git@github.com:owner/repo.git"])
            .current_dir(&repo)
            .output()
            .unwrap();
        // A remote branch whose tip is a distinct commit not reachable from HEAD.
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "remote-only work"])
            .current_dir(&repo)
            .output()
            .unwrap();
        let remote_tip = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();
        Command::new("git")
            .args(["update-ref", "refs/remotes/origin/feat-x", &remote_tip])
            .current_dir(&repo)
            .output()
            .unwrap();
        // Move HEAD back so it differs from the remote branch tip.
        Command::new("git")
            .args(["reset", "--hard", "HEAD~1"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let worktree_path = repo.join("worktrees/feat-x");
        create_worktree(&repo, &worktree_path, "feat-x").unwrap();

        let head = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&worktree_path)
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();
        assert_eq!(head, remote_tip, "worktree should be at remote branch tip");
        assert_eq!(git_config(&worktree_path, "branch.feat-x.remote"), "origin");
    }

    #[test]
    fn test_create_worktree_no_remote_leaves_upstream_unset() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let worktree_path = repo.join("worktrees/feat-x");
        create_worktree(&repo, &worktree_path, "feat-x").unwrap();

        assert!(git_config_opt(&worktree_path, "branch.feat-x.remote").is_none());
    }

    /// The server has no tty, so an ssh that waits for input (a key passphrase
    /// prompt) blocks the request thread forever.
    #[test]
    fn test_fetch_branch_does_not_wait_for_ssh_input() {
        use std::fs;
        use std::sync::mpsc;
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["remote", "add", "origin", "git@example.invalid:o/r.git"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "core.sshCommand", "sh -c 'sleep 300'"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            fetch_branch(&repo, "feat-x");
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(30)).is_ok(),
            "fetch_branch is waiting on ssh input"
        );
    }

    fn git_config(path: &Path, key: &str) -> String {
        git_config_opt(path, key).unwrap_or_else(|| panic!("{} not set", key))
    }

    fn git_config_opt(path: &Path, key: &str) -> Option<String> {
        let output = Command::new("git")
            .args(["config", key])
            .current_dir(path)
            .output()
            .unwrap();
        if output.status.success() {
            Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
        } else {
            None
        }
    }

    #[test]
    fn test_create_worktree_detached() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let worktree_path = repo.join("worktrees/pr-1");
        create_worktree_detached(&repo, &worktree_path, "pr-branch").unwrap();

        assert!(worktree_path.join(".git").exists());
        // HEAD is detached: no symbolic ref, but a branch can be created here
        // (as `gh pr checkout` does).
        let symbolic_ref = Command::new("git")
            .args(["symbolic-ref", "-q", "HEAD"])
            .current_dir(&worktree_path)
            .output()
            .unwrap();
        assert!(!symbolic_ref.status.success());
        let checkout = Command::new("git")
            .args(["checkout", "-b", "pr-branch"])
            .current_dir(&worktree_path)
            .output()
            .unwrap();
        assert!(checkout.status.success());
    }

    #[test]
    fn test_find_orphan_worktree_dirs() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let worktree_base = temp.path().join("worktrees/repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        // Create a real worktree at new-style path
        Command::new("git")
            .args(["branch", "real-branch"])
            .current_dir(&repo)
            .output()
            .unwrap();
        let real_wt = worktree_base.join("real-branch/repo");
        create_worktree(&repo, &real_wt, "real-branch").unwrap();

        // Create an orphan directory (looks like a worktree but not known to git)
        let orphan = worktree_base.join("stale-branch/repo");
        fs::create_dir_all(&orphan).unwrap();
        fs::write(orphan.join(".git"), "gitdir: fake").unwrap();

        let orphans = find_orphan_worktree_dirs(&repo, &worktree_base);
        assert_eq!(orphans, vec![orphan]);
    }

    #[test]
    fn test_find_orphan_worktree_dirs_empty() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let worktree_base = temp.path().join("worktrees/repo");
        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        assert!(find_orphan_worktree_dirs(&repo, &worktree_base).is_empty());
    }

    #[test]
    fn test_create_worktree_vacates_checked_out_branch() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        // Checkout a feature branch in the main repo
        Command::new("git")
            .args(["checkout", "-b", "my-feature"])
            .current_dir(&repo)
            .output()
            .unwrap();

        assert!(branch_checked_out_at(&repo, "my-feature").is_some());

        // Creating a worktree should vacate the branch from the main repo
        let worktree_path = repo.join("worktrees/my-feature");
        let result = create_worktree(&repo, &worktree_path, "my-feature");
        assert!(result.is_ok(), "create_worktree failed: {:?}", result);
        assert!(worktree_path.exists());
    }

    #[test]
    fn test_create_worktree_detached_vacates_checked_out_branch() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["checkout", "-b", "pr-branch"])
            .current_dir(&repo)
            .output()
            .unwrap();

        let worktree_path = repo.join("worktrees/pr-branch");
        create_worktree_detached(&repo, &worktree_path, "pr-branch").unwrap();

        assert!(branch_checked_out_at(&repo, "pr-branch").is_none());
        let checkout = Command::new("git")
            .args(["checkout", "pr-branch"])
            .current_dir(&worktree_path)
            .output()
            .unwrap();
        assert!(checkout.status.success());
    }

    #[test]
    fn test_create_worktree_refuses_dirty_checked_out_branch() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");

        fs::create_dir_all(&repo).unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .current_dir(&repo)
            .output()
            .unwrap();

        Command::new("git")
            .args(["checkout", "-b", "dirty-feature"])
            .current_dir(&repo)
            .output()
            .unwrap();

        // Make the working tree dirty with a tracked file modification
        fs::write(repo.join("tracked.txt"), "initial").unwrap();
        Command::new("git")
            .args(["add", "tracked.txt"])
            .current_dir(&repo)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "add tracked file"])
            .current_dir(&repo)
            .output()
            .unwrap();
        fs::write(repo.join("tracked.txt"), "modified").unwrap();

        let worktree_path = repo.join("worktrees/dirty-feature");
        let result = create_worktree(&repo, &worktree_path, "dirty-feature");
        assert!(result.is_err());
        assert!(
            result.unwrap_err().contains("uncommitted changes"),
            "error should mention uncommitted changes"
        );
    }

    #[test]
    fn test_encode_branch_for_path() {
        assert_eq!(encode_branch_for_path("main"), "main");
        assert_eq!(encode_branch_for_path("ACT-123"), "ACT-123");
        assert_eq!(encode_branch_for_path("feature/auth"), "feature--auth");
        assert_eq!(
            encode_branch_for_path("user/nested/deep"),
            "user--nested--deep"
        );
    }

    #[test]
    fn test_worktree_project_branch() {
        let path = |dir: &str| PathBuf::from(format!("/wt/myapp/{dir}/myapp"));
        let no_branches = || -> Vec<String> { panic!("local branches should not be listed") };
        assert_eq!(
            worktree_project_branch(&path("feature--auth"), "feature/auth", no_branches),
            Some("feature/auth".to_string())
        );
        // Another branch checked out: the directory decides.
        assert_eq!(
            worktree_project_branch(&path("feature"), "other", Vec::new),
            Some("feature".to_string())
        );
        assert_eq!(
            worktree_project_branch(&path("a--b"), "other", || vec!["a--b".to_string()]),
            Some("a--b".to_string())
        );
        assert_eq!(
            worktree_project_branch(&path("a--b"), "other", Vec::new),
            Some("a/b".to_string())
        );
    }

    #[test]
    fn test_create_worktree_from_base_ref() {
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();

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
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        git(&repo, &["init"]);
        git(&repo, &["commit", "--allow-empty", "-m", "initial"]);
        let main_head = git(&repo, &["rev-parse", "HEAD"]);

        // Create a separate branch `parent-b` with its own commit, then switch back to main
        git(&repo, &["checkout", "-b", "parent-b"]);
        git(&repo, &["commit", "--allow-empty", "-m", "on parent-b"]);
        let parent_b_sha = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["checkout", "-"]);
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), main_head);

        // Create worktree branched from `parent-b`
        let worktree_path = repo.join("worktrees/parent-b__child");
        create_worktree_from(&repo, &worktree_path, "parent-b__child", Some("parent-b")).unwrap();
        assert_eq!(git(&worktree_path, &["rev-parse", "HEAD"]), parent_b_sha);

        // Reject --base if target branch already exists
        let wt2 = repo.join("worktrees/parent-b__child-dup");
        let err =
            create_worktree_from(&repo, &wt2, "parent-b__child", Some("parent-b")).unwrap_err();
        assert!(err.contains("already exists"), "unexpected error: {err}");

        // Reject --base if base ref does not exist
        let wt3 = repo.join("worktrees/missing-base");
        let err = create_worktree_from(&repo, &wt3, "new-branch", Some("no-such-ref")).unwrap_err();
        assert!(
            err.contains("git worktree add failed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_task_worktree_path() {
        let wt_dir = Path::new("/home/user/worktrees");
        assert_eq!(
            task_worktree_path(wt_dir, "myapp", "ACT-1234"),
            PathBuf::from("/home/user/worktrees/myapp/ACT-1234/myapp")
        );
        assert_eq!(
            task_worktree_path(wt_dir, "cli", "feature/auth"),
            PathBuf::from("/home/user/worktrees/cli/feature--auth/cli")
        );
    }
}
