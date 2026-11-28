use std::path::{Path, PathBuf};

/// A directory that a rename moved, and where it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Rename the repo at `repo_path` to `new_name`, with its task worktrees.
///
/// The repo directory and `<worktree_dir>/<old>` are renamed, and inside the
/// latter each `<task>/<old>` becomes `<task>/<new>`, including task
/// directories that git no longer lists. Then git's links between the repo and
/// its worktrees are repaired, kv files are renamed to the new project keys,
/// `.task/CLAUDE.md` files are given the new key, and editor workspace files
/// are deleted (wormhole writes them again on open; the editor's state for the
/// old workspaces is lost).
///
/// Returns the moves, most specific first, for tools that record paths (agent
/// sessions, for one) to follow. Nothing checks that no process is using the
/// directories, and a running wormhole server goes on holding the old projects.
pub fn rename_repo(
    repo_path: &Path,
    new_name: &str,
    worktree_dir: &Path,
    dry_run: bool,
) -> Result<Vec<Move>, String> {
    let old_name = repo_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{} has no name", repo_path.display()))?
        .to_string();
    if new_name.is_empty() || new_name.contains('/') || new_name == old_name {
        return Err(format!("Invalid new name {:?}", new_name));
    }
    let new_repo = repo_path.with_file_name(new_name);
    let old_base = worktree_dir.join(&old_name);
    let new_base = worktree_dir.join(new_name);
    for taken in [&new_repo, &new_base] {
        if taken.exists() {
            return Err(format!("{} already exists", taken.display()));
        }
    }

    let tasks = task_dirs(&old_base)?;
    let mut moves: Vec<Move> = tasks
        .iter()
        .map(|task| Move {
            from: old_base.join(task).join(&old_name),
            to: new_base.join(task).join(new_name),
        })
        .collect();
    moves.insert(
        0,
        Move {
            from: repo_path.to_path_buf(),
            to: new_repo.clone(),
        },
    );
    if old_base.exists() {
        moves.push(Move {
            from: old_base.clone(),
            to: new_base.clone(),
        });
    }
    if dry_run {
        return Ok(moves);
    }

    let worktrees = crate::git::list_worktrees(repo_path);
    rename(repo_path, &new_repo)?;
    if old_base.exists() {
        rename(&old_base, &new_base)?;
        for task in &tasks {
            let worktree = new_base.join(task).join(&old_name);
            if worktree.exists() {
                rename(&worktree, &new_base.join(task).join(new_name))?;
            }
        }
    }

    let moved_worktrees: Vec<PathBuf> = worktrees
        .iter()
        .filter(|w| w.path != repo_path)
        .map(|w| moved(&w.path, &moves))
        .filter(|p| p.exists())
        .collect();
    repair_worktrees(&new_repo, &moved_worktrees)?;

    for task in &tasks {
        retarget_task_instructions(&new_base.join(task).join(new_name), &old_name, new_name)?;
    }
    let state = crate::git::git_common_dir(&new_repo).join("wormhole");
    rename_kv_files(&state.join("kv"), &old_name, new_name)?;
    delete_workspaces(&state.join("workspaces"), &old_name)?;
    Ok(moves)
}

/// Names of the task directories under `base`, sorted. A task directory may no
/// longer hold its worktree, but sessions recorded there still need its move.
fn task_dirs(base: &Path) -> Result<Vec<String>, String> {
    if !base.exists() {
        return Ok(vec![]);
    }
    let entries = std::fs::read_dir(base).map_err(|e| format!("{}: {}", base.display(), e))?;
    let mut tasks: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    tasks.sort();
    Ok(tasks)
}

/// Where `path` is after `moves`, which are most specific first.
fn moved(path: &Path, moves: &[Move]) -> PathBuf {
    for m in moves {
        if let Ok(rest) = path.strip_prefix(&m.from) {
            return m.to.join(rest);
        }
    }
    path.to_path_buf()
}

fn rename(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to)
        .map_err(|e| format!("rename {} -> {}: {}", from.display(), to.display(), e))
}

fn repair_worktrees(repo: &Path, worktrees: &[PathBuf]) -> Result<(), String> {
    if worktrees.is_empty() {
        return Ok(());
    }
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "repair"])
        .args(worktrees)
        .output()
        .map_err(|e| format!("git worktree repair failed to run: {}", e))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// `.task/CLAUDE.md` asks the agent to print the project key.
fn retarget_task_instructions(worktree: &Path, old: &str, new: &str) -> Result<(), String> {
    let path = worktree.join(".task/CLAUDE.md");
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let retargeted = content.replace(
        &format!("\u{1F4D6} {}:", old),
        &format!("\u{1F4D6} {}:", new),
    );
    if retargeted != content {
        std::fs::write(&path, retargeted).map_err(|e| format!("{}: {}", path.display(), e))?;
    }
    Ok(())
}

/// kv files are named `<repo>.json` and `<repo>_<branch>.json` (see `kv::kv_file`).
fn rename_kv_files(dir: &Path, old: &str, new: &str) -> Result<(), String> {
    for name in file_names(dir)? {
        let rest = name
            .strip_prefix(old)
            .filter(|rest| *rest == ".json" || rest.starts_with('_'));
        if let Some(rest) = rest {
            rename(&dir.join(&name), &dir.join(format!("{}{}", new, rest)))?;
        }
    }
    Ok(())
}

/// Workspace files are named `<repo>.code-workspace` and `<repo>:<branch>.code-workspace`.
fn delete_workspaces(dir: &Path, old: &str) -> Result<(), String> {
    for name in file_names(dir)? {
        let ours = name
            .strip_prefix(old)
            .is_some_and(|rest| rest == ".code-workspace" || rest.starts_with(':'));
        if ours {
            let path = dir.join(&name);
            std::fs::remove_file(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
        }
    }
    Ok(())
}

fn file_names(dir: &Path) -> Result<Vec<String>, String> {
    if !dir.exists() {
        return Ok(vec![]);
    }
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    Ok(entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git;
    use std::fs;
    use std::process::Command;

    fn git(args: &[&str], cwd: &Path) {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// `src/old` with a task worktree for branch `feat/x` at
    /// `worktrees/old/feat--x/old`, laid out as wormhole creates them.
    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        repo: PathBuf,
        worktrees: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo = root.join("src/old");
        let worktrees = root.join("worktrees");
        fs::create_dir_all(&repo).unwrap();
        git(&["init", "-q", "-b", "main"], &repo);
        git(&["commit", "-q", "--allow-empty", "-m", "init"], &repo);
        let task = git::task_worktree_path(&worktrees, "old", "feat/x");
        git(
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/x",
                task.to_str().unwrap(),
            ],
            &repo,
        );
        fs::create_dir_all(task.join(".task")).unwrap();
        fs::write(task.join(".task/CLAUDE.md"), "\u{1F4D6} old:feat/x\n").unwrap();
        let state = repo.join(".git/wormhole");
        fs::create_dir_all(state.join("workspaces")).unwrap();
        fs::write(state.join("workspaces/old.code-workspace"), "{}").unwrap();
        fs::write(state.join("workspaces/old:feat--x.code-workspace"), "{}").unwrap();
        fs::create_dir_all(state.join("kv")).unwrap();
        fs::write(state.join("kv/old.json"), r#"{"a":"1"}"#).unwrap();
        fs::write(state.join("kv/old_feat--x.json"), r#"{"b":"2"}"#).unwrap();
        Fixture {
            _dir: dir,
            root,
            repo,
            worktrees,
        }
    }

    fn rename(f: &Fixture) -> Vec<Move> {
        rename_repo(&f.repo, "new", &f.worktrees, false).unwrap()
    }

    fn mv(from: &Path, to: &Path) -> Move {
        Move {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        }
    }

    #[test]
    fn the_repo_and_its_task_worktrees_move_to_the_new_name() {
        let f = fixture();
        rename(&f);
        let repo = f.root.join("src/new");
        let task = git::task_worktree_path(&f.worktrees, "new", "feat/x");
        assert!(!f.repo.exists());
        assert!(!f.worktrees.join("old").exists());
        let listed: Vec<PathBuf> = git::list_worktrees(&repo)
            .into_iter()
            .map(|w| w.path)
            .collect();
        assert_eq!(listed, vec![repo.clone(), task.clone()]);
        // git works in both directions after the move.
        assert!(git::is_git_repo(&task));
        assert!(!git::worktree_gitdir_broken(&task));
    }

    #[test]
    fn the_moves_are_reported_for_whatever_else_records_the_paths() {
        let f = fixture();
        let moves = rename(&f);
        assert_eq!(
            moves,
            vec![
                mv(&f.repo, &f.root.join("src/new")),
                mv(
                    &git::task_worktree_path(&f.worktrees, "old", "feat/x"),
                    &git::task_worktree_path(&f.worktrees, "new", "feat/x"),
                ),
                mv(&f.worktrees.join("old"), &f.worktrees.join("new")),
            ]
        );
    }

    #[test]
    fn a_task_directory_that_git_has_forgotten_moves_too() {
        let f = fixture();
        let orphan = f.worktrees.join("old/gone/old");
        fs::create_dir_all(&orphan).unwrap();
        let moves = rename(&f);
        assert!(f.worktrees.join("new/gone/new").is_dir());
        assert!(moves.contains(&mv(&orphan, &f.worktrees.join("new/gone/new"))));
    }

    #[test]
    fn a_task_directory_whose_worktree_was_removed_reports_its_move() {
        let f = fixture();
        fs::create_dir_all(f.worktrees.join("old/removed")).unwrap();
        let moves = rename(&f);
        assert!(moves.contains(&mv(
            &f.worktrees.join("old/removed/old"),
            &f.worktrees.join("new/removed/new")
        )));
    }

    #[test]
    fn task_instructions_carry_the_new_project_key() {
        let f = fixture();
        rename(&f);
        let task = git::task_worktree_path(&f.worktrees, "new", "feat/x");
        assert_eq!(
            fs::read_to_string(task.join(".task/CLAUDE.md")).unwrap(),
            "\u{1F4D6} new:feat/x\n"
        );
    }

    #[test]
    fn kv_state_is_kept_under_the_new_keys_and_editor_workspaces_are_dropped() {
        let f = fixture();
        rename(&f);
        let state = f.root.join("src/new/.git/wormhole");
        assert_eq!(
            fs::read_to_string(state.join("kv/new.json")).unwrap(),
            r#"{"a":"1"}"#
        );
        assert_eq!(
            fs::read_to_string(state.join("kv/new_feat--x.json")).unwrap(),
            r#"{"b":"2"}"#
        );
        assert!(!state.join("kv/old.json").exists());
        assert_eq!(fs::read_dir(state.join("workspaces")).unwrap().count(), 0);
    }

    #[test]
    fn nothing_moves_when_the_new_name_is_taken() {
        let f = fixture();
        fs::create_dir_all(f.worktrees.join("new")).unwrap();
        assert!(rename_repo(&f.repo, "new", &f.worktrees, false).is_err());
        assert!(f.repo.exists());
        assert!(git::task_worktree_path(&f.worktrees, "old", "feat/x").exists());
    }

    #[test]
    fn a_dry_run_reports_the_moves_and_moves_nothing() {
        let f = fixture();
        let moves = rename_repo(&f.repo, "new", &f.worktrees, true).unwrap();
        assert_eq!(moves.len(), 3);
        assert!(f.repo.exists());
        assert!(!f.root.join("src/new").exists());
    }
}
