use std::path::{Path, PathBuf};

/// A directory that a rename moved, and where it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Rename the repo at `repo_path` to `new_name`, with its task worktrees.
pub fn rename_repo(
    _repo_path: &Path,
    _new_name: &str,
    _worktree_dir: &Path,
    _dry_run: bool,
) -> Result<Vec<Move>, String> {
    Err("not implemented".into())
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
