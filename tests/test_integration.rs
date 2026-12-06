mod harness;
use harness::{init_git_repo, Focus::*, TEST_PREFIX};
use serde_json::Value;
use std::process::Command;
use std::time::Duration;

fn editor_is_none() -> bool {
    std::env::var("WORMHOLE_EDITOR").ok().as_deref() == Some("none")
}

#[test]
fn test_open_project() {
    // open-project preserves application by default, but respects land-in (from query parameter and
    // from kv).
    let test = harness::WormholeTest::new(8932);

    let proj_a = format!("{}proj-a", TEST_PREFIX);
    let proj_b = format!("{}proj-b", TEST_PREFIX);
    let dir_a = format!("/tmp/{}", proj_a);
    let dir_b = format!("/tmp/{}", proj_b);

    init_git_repo(&dir_a);
    init_git_repo(&dir_b);

    test.create_project(&dir_a, &proj_a);
    test.create_project(&dir_b, &proj_b);

    // Initially, editor gains focus.
    test.cli(&format!("wormhole open {}", proj_a)).unwrap();
    test.assert_focus(Editor(&proj_a));
    test.assert_tmux_cwd(&dir_a);

    // Switching stays with editor.
    test.cli(&format!("wormhole open {}", proj_b)).unwrap();
    test.assert_focus(Editor(&proj_b));
    test.assert_tmux_cwd(&dir_b);

    // Now focus the terminal.
    test.focus_terminal();

    // Switching now stays with terminal.
    test.cli(&format!("wormhole open {}", proj_a)).unwrap();
    test.assert_focus(Terminal(&proj_a));
    test.assert_tmux_cwd(&dir_a);

    // land-in=editor overrides: even though we're in terminal, we land in editor
    test.cli(&format!("wormhole open {} --land-in editor", proj_b))
        .unwrap();
    test.assert_focus(Editor(&proj_b));

    // land-in=terminal overrides: even though we're now in editor, we land in terminal
    test.cli(&format!("wormhole open {} --land-in terminal", proj_a))
        .unwrap();
    test.assert_focus(Terminal(&proj_a));

    // land-in is also respected from project kv store.
    test.cli(&format!("wormhole kv set {} land-in editor", proj_b))
        .unwrap();
    test.cli(&format!("wormhole open {}", proj_b)).unwrap();
    test.assert_focus(Editor(&proj_b));
}

#[test]
fn test_open_land_in_none_keeps_tmux_window() {
    let test = harness::WormholeTest::new(8969);

    let proj_a = format!("{}bg-a", TEST_PREFIX);
    let proj_b = format!("{}bg-b", TEST_PREFIX);
    let dir_a = format!("/tmp/{}", proj_a);
    let dir_b = format!("/tmp/{}", proj_b);

    init_git_repo(&dir_a);
    init_git_repo(&dir_b);

    test.create_project(&dir_a, &proj_a);
    test.create_project(&dir_b, &proj_b);

    test.cli(&format!("wormhole open {}", proj_a)).unwrap();
    test.assert_tmux_window(&proj_a);

    // Window does not yet exist: it is created, but not selected.
    test.cli(&format!("wormhole open {} --land-in none", proj_b))
        .unwrap();
    assert!(test.wait_until(|| test.tmux_window_exists(&proj_b), 5));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(test.get_tmux_window_name(), proj_a);

    // Window already exists: it is not selected.
    test.cli(&format!("wormhole open {}", proj_b)).unwrap();
    test.assert_tmux_window(&proj_b);
    test.cli(&format!("wormhole open {} --land-in none", proj_a))
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(test.get_tmux_window_name(), proj_b);
}

#[test]
fn test_previous_project_and_next_project() {
    let test = harness::WormholeTest::new(8936);

    let proj_a = format!("{}proj-a", TEST_PREFIX);
    let proj_b = format!("{}proj-b", TEST_PREFIX);
    let dir_a = format!("/tmp/{}", proj_a);
    let dir_b = format!("/tmp/{}", proj_b);

    init_git_repo(&dir_a);
    init_git_repo(&dir_b);

    test.create_project(&dir_a, &proj_a);
    test.create_project(&dir_b, &proj_b);

    // Start in (a, editor)
    test.cli(&format!("wormhole open {}", proj_a)).unwrap();
    test.assert_focus(Editor(&proj_a));

    // Transition to (b, editor)
    test.cli(&format!("wormhole open {}", proj_b)).unwrap();
    test.assert_focus(Editor(&proj_b));

    for _ in 0..2 {
        // Previous should transition to (a, editor)
        test.cli("wormhole project previous").unwrap();
        test.assert_focus(Editor(&proj_a));

        // Next should transition to (b, editor)
        test.cli("wormhole project next").unwrap();
        test.assert_focus(Editor(&proj_b));
    }

    // Set land-in=terminal for proj_a via KV
    test.cli(&format!("wormhole kv set {} land-in terminal", proj_a))
        .unwrap();

    // Previous should respect land-in KV and transition to (a, terminal)
    test.cli("wormhole project previous").unwrap();
    test.assert_focus(Terminal(&proj_a));

    // Next should go back to (b, editor) - no KV set, so stays in editor
    test.cli("wormhole project next").unwrap();
    test.assert_focus(Editor(&proj_b));

    // And back to (a, terminal) - KV respected
    test.cli("wormhole project previous").unwrap();
    test.assert_focus(Terminal(&proj_a));
}

#[test]
fn test_extension_receives_message() {
    if editor_is_none() {
        return;
    }
    let test = harness::WormholeTest::new(8963);

    let proj = format!("{}msg-recv", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);

    init_git_repo(&dir);

    test.create_project(&dir, &proj);
    test.cli(&format!("wormhole open {}", proj)).unwrap();
    test.assert_focus(Editor(&proj));

    std::thread::sleep(Duration::from_secs(3));

    test.publish_message(&proj, "echo", "editor").unwrap();

    assert!(
        test.wait_for_kv(&proj, "last-message", "echo", 10),
        "Extension should echo received message back to KV"
    );
}

#[test]
fn test_close_project() {
    let test = harness::WormholeTest::new(8933);

    let proj = format!("{}close-proj", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);

    init_git_repo(&dir);

    test.create_project(&dir, &proj);
    test.cli(&format!("wormhole open {}", proj)).unwrap();
    test.assert_focus(Editor(&proj));

    std::thread::sleep(Duration::from_secs(3));

    test.cli(&format!("wormhole project close {}", proj))
        .unwrap();

    assert!(
        test.wait_until(|| !test.window_exists(&proj), 10),
        "Editor window should be closed"
    );
}

#[test]
fn test_project_list_sorted() {
    let test = harness::WormholeTest::new(8944);

    let proj_b = format!("{}sort-beta", TEST_PREFIX);
    let proj_a = format!("{}sort-alpha", TEST_PREFIX);
    let dir_b = format!("/tmp/{}", proj_b);
    let dir_a = format!("/tmp/{}", proj_a);
    let task_b1 = format!("{}SORT-B1", TEST_PREFIX);
    let task_a1 = format!("{}SORT-A1", TEST_PREFIX);

    // Create projects in reverse order
    for (dir, proj) in [(&dir_b, &proj_b), (&dir_a, &proj_a)] {
        init_git_repo(dir);
        test.create_project(dir, proj);
    }

    // Create tasks - task_id is now the branch name
    test.create_task(&task_b1, &proj_b);
    test.create_task(&task_a1, &proj_a);

    // Open all in reverse alphabetical order using store_key format for tasks
    let task_b1_key = test.task_store_key(&task_b1, &proj_b);
    let task_a1_key = test.task_store_key(&task_a1, &proj_a);
    test.cli(&format!("wormhole open {}", task_b1_key)).unwrap();
    test.cli(&format!("wormhole open {}", proj_b)).unwrap();
    test.cli(&format!("wormhole open {}", task_a1_key)).unwrap();
    test.cli(&format!("wormhole open {}", proj_a)).unwrap();

    // Get project list via curl (Hammerspoon can timeout with many rapid calls)
    let output = Command::new("curl")
        .args(["-s", "http://127.0.0.1:8944/project/list"])
        .output()
        .expect("curl failed");
    let list_json = String::from_utf8_lossy(&output.stdout);
    let list: Value = serde_json::from_str(&list_json).expect("invalid JSON from /project/list");
    let current = list["current"].as_array().expect("missing 'current' array");

    // Extract project keys, filtering to test projects only
    let identifiers: Vec<String> = current
        .iter()
        .filter_map(|e| {
            let project_key = e["project_key"].as_str()?;
            if project_key.starts_with(TEST_PREFIX) {
                Some(project_key.to_string())
            } else {
                None
            }
        })
        .collect();

    // Lexicographic by store_key: each project immediately precedes its tasks.
    let expected: Vec<String> = vec![
        proj_a.clone(),
        task_a1_key.clone(),
        proj_b.clone(),
        task_b1_key.clone(),
    ];
    assert_eq!(
        identifiers, expected,
        "Expected order: lexicographic by store_key (project then its tasks)"
    );
}

#[test]
fn test_task_window_tagged_with_project() {
    // Regression: the main task window must be tagged with the @project window
    // option so auxiliary windows can be reaped on close. The store_key contains
    // a ':' (repo:branch), which must not be passed as a tmux `-t` target (it
    // would be parsed as session:window and fail with "no such window").
    let test = harness::WormholeTest::new(8966);

    let home_proj = format!("{}tag-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_id = format!("{}spk/saa-operator", TEST_PREFIX);

    init_git_repo(&home_dir);

    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_id, &home_proj);

    let store_key = test.task_store_key(&task_id, &home_proj);

    assert_eq!(
        test.tmux_window_option(&store_key, "@project").as_deref(),
        Some(store_key.as_str()),
        "Task window '{}' should be tagged with @project={}",
        store_key,
        store_key
    );
}

#[test]
fn test_close_task_removes_from_list() {
    let test = harness::WormholeTest::new(8943);

    let home_proj = format!("{}close-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_id = format!("{}CLOSE-TASK", TEST_PREFIX);

    init_git_repo(&home_dir);

    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_id, &home_proj);

    // Task is now identified by (repo, branch). The store_key is "repo:branch".
    let store_key = test.task_store_key(&task_id, &home_proj);

    // Switch to task so it appears in project list (already switched in create_task)
    // Cursor window title shows the folder name (branch), not the store_key
    test.assert_focus(Editor(&task_id));

    // Verify task is in project list (check name == repo AND branch == task_id)
    assert!(
        test.task_in_list(&home_proj, &task_id),
        "Task should be in list before close"
    );

    // Wait for the VSCode extension to connect and start polling
    std::thread::sleep(Duration::from_secs(3));

    // Close the task using store_key format
    test.cli(&format!("wormhole project close '{}'", store_key))
        .unwrap();

    // Wait for window to close (window name is store_key)
    assert!(
        test.wait_until(|| !test.window_exists(&store_key), 10),
        "Task window should be closed"
    );

    // Verify task is NOT in project list
    assert!(
        !test.task_in_list(&home_proj, &task_id),
        "Task should NOT be in list after close"
    );
}

#[test]
fn test_open_github_url() {
    let test = harness::WormholeTest::new(8934);

    let proj = format!("{}github-proj", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    let file = format!("{}/src/main.rs", dir);

    init_git_repo(&dir);
    std::fs::create_dir_all(format!("{}/src", dir)).unwrap();
    std::fs::write(&file, "fn main() {}").unwrap();

    test.create_project(&dir, &proj);

    // GitHub URL format: /<owner>/<repo>/blob/<branch>/<path>
    // The repo name should match the project name
    test.http_get(&format!("/owner/{}/blob/main/src/main.rs", proj))
        .unwrap();
    test.assert_focus(Editor(&proj));
}

#[test]
fn test_open_file() {
    let test = harness::WormholeTest::new(8931);

    let proj = format!("{}file-proj2", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    let file = format!("{}/test.rs", dir);

    init_git_repo(&dir);
    std::fs::write(&file, "fn main() {}").unwrap();

    test.create_project(&dir, &proj);
    test.cli(&format!("wormhole open {}", file)).unwrap();
    test.assert_focus(Editor(&proj));
}

#[test]
fn test_open_file_with_line_number() {
    let test = harness::WormholeTest::new(8955);

    let proj = format!("{}file-line", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    let file = format!("{}/test.rs", dir);

    init_git_repo(&dir);
    std::fs::write(&file, "line1\nline2\nline3\n").unwrap();

    test.create_project(&dir, &proj);
    // Open file with line number using CLI path:line syntax
    test.cli(&format!("wormhole open {}:3", file)).unwrap();
    test.assert_focus(Editor(&proj));
}

#[test]
fn test_pin() {
    // Test that /pin/ sets the land-in KV based on current application.
    // The actual effect of land-in on navigation is tested in test_open_project.
    if editor_is_none() {
        return; // Pin relies on detecting focused GUI app
    }
    let test = harness::WormholeTest::new(8935);

    let proj = format!("{}pin-proj", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);

    init_git_repo(&dir);

    test.create_project(&dir, &proj);

    // Go to project in editor
    test.cli(&format!("wormhole open {}", proj)).unwrap();
    test.assert_focus(Editor(&proj));

    // Pin while in editor - should set land-in=editor
    test.cli("wormhole project pin").unwrap();
    assert!(
        test.wait_for_kv(&proj, "land-in", "editor", 10),
        "Expected land-in=editor after pinning in editor"
    );

    // Wait for the pin alert animation to finish (0.5s) before changing focus
    std::thread::sleep(std::time::Duration::from_millis(600));

    // Focus terminal and pin again
    test.focus_terminal();
    test.assert_focus(Terminal(&proj));

    test.cli("wormhole project pin").unwrap();
    assert!(
        test.wait_for_kv(&proj, "land-in", "terminal", 5),
        "Expected land-in=terminal after pinning in terminal"
    );
}

#[test]
fn test_task_switching() {
    let test = harness::WormholeTest::new(8937);

    let home_proj = format!("{}task-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_1 = format!("{}TASK-1", TEST_PREFIX);
    let task_2 = format!("{}TASK-2", TEST_PREFIX);

    init_git_repo(&home_dir);

    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_1, &home_proj);
    test.create_task(&task_2, &home_proj);

    let task_1_key = test.task_store_key(&task_1, &home_proj);
    let task_2_key = test.task_store_key(&task_2, &home_proj);
    let task_1_dir = test.task_worktree_path(&home_proj, &task_1);
    let task_2_dir = test.task_worktree_path(&home_proj, &task_2);

    // Table-driven: (switch_key, window_title, expected_cwd)
    let cases = [
        (&home_proj, &home_proj, &home_dir),
        (&task_1_key, &task_1, &task_1_dir),
        (&task_2_key, &task_2, &task_2_dir),
        (&home_proj, &home_proj, &home_dir),
        (&task_1_key, &task_1, &task_1_dir),
    ];

    for (switch_key, window_title, expected_cwd) in cases {
        test.cli(&format!("wormhole open '{}'", switch_key))
            .unwrap();
        test.assert_focus(Editor(window_title));
        test.assert_tmux_cwd(expected_cwd);
    }
}

#[test]
fn test_task_in_submodule() {
    let test = harness::WormholeTest::new(8939);

    let parent_name = format!("{}submod-parent", TEST_PREFIX);
    let parent_dir = format!("/tmp/{}", parent_name);
    let child_src = format!("/tmp/{}submod-src", TEST_PREFIX);
    // Use a name matching the submodule directory for window title matching
    let submodule_name = format!("{}submod-child", TEST_PREFIX);
    let submodule_dirname = submodule_name.clone();
    let submodule_dir = format!("{}/{}", parent_dir, submodule_dirname);
    let task_id = format!("{}SUB-TASK", TEST_PREFIX);

    // Create source repo (will become submodule)
    init_git_repo(&child_src);

    // Create parent repo
    init_git_repo(&parent_dir);

    // Add as submodule with name matching our project name
    Command::new("git")
        .args([
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &child_src,
            &submodule_dirname,
        ])
        .current_dir(&parent_dir)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "add submodule"])
        .current_dir(&parent_dir)
        .output()
        .unwrap();

    // Register submodule as a wormhole project
    test.create_project(&submodule_dir, &submodule_name);

    // Create a task in the submodule
    test.create_task(&task_id, &submodule_name);

    let task_dir = test.task_worktree_path(&submodule_name, &task_id);

    // Switch between submodule project and task
    test.cli(&format!("wormhole open {}", submodule_name))
        .unwrap();
    test.assert_focus(Editor(&submodule_name));
    test.assert_tmux_cwd(&submodule_dir);

    // Switch to task using store_key format
    // Cursor window title shows the folder name (branch), not the store_key
    let store_key = test.task_store_key(&task_id, &submodule_name);
    test.cli(&format!("wormhole open '{}'", store_key)).unwrap();
    test.assert_focus(Editor(&task_id));
    test.assert_tmux_cwd(&task_dir);
}

#[test]
fn test_task_switching_updates_ring_order() {
    // Verify that switching to a task updates the ring for navigation.
    // The project list is sorted, but previous/next commands use the ring order.
    let test = harness::WormholeTest::new(8941);

    let home_proj = format!("{}ring-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_id = format!("{}RING-TASK", TEST_PREFIX);

    init_git_repo(&home_dir);

    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_id, &home_proj);

    // Task store key for the new model
    let store_key = test.task_store_key(&task_id, &home_proj);

    // Switch to home project first
    test.cli(&format!("wormhole open {}", home_proj)).unwrap();
    test.assert_focus(Editor(&home_proj));

    // Switch to task using store_key
    // Cursor window title shows the folder name (branch), not the store_key
    test.cli(&format!("wormhole open '{}'", store_key)).unwrap();
    test.assert_focus(Editor(&task_id));

    // Verify both are in the list
    assert!(
        test.project_in_list(&home_proj),
        "Home project should be in list"
    );
    assert!(
        test.task_in_list(&home_proj, &task_id),
        "Task should be in list"
    );

    // Toggle back via previous - should go to home project
    test.cli("wormhole project previous").unwrap();
    test.assert_focus(Editor(&home_proj));

    // Toggle forward via next - should go to task
    test.cli("wormhole project next").unwrap();
    test.assert_focus(Editor(&task_id));
}

#[test]
fn test_project_status() {
    let test = harness::WormholeTest::new(8938);

    let proj = format!("{}status-proj", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);

    init_git_repo(&dir);
    std::fs::write(format!("{}/CLAUDE.md", dir), "# Claude").unwrap();

    test.create_project(&dir, &proj);
    test.assert_focus(Editor(&proj));

    // Get info by name
    let status = test
        .cli(&format!("wormhole project show {}", proj))
        .unwrap();
    assert!(status.contains(&proj), "Status should contain project name");

    // Get current project info (via HTTP - CLI uses cwd which isn't the test project)
    let status = test.http_get("/project/show").unwrap();
    assert!(
        status.contains(&proj),
        "Current status should contain project name"
    );

    // Get JSON format
    let status = test
        .cli(&format!("wormhole project show {} -o json", proj))
        .unwrap();
    assert!(status.contains("\"name\""), "JSON should have name field");
    assert!(
        status.contains("\"kv\""),
        "JSON should have kv field, got: {}",
        status
    );
}

#[test]
fn test_task_respects_land_in_kv() {
    // Tests that switching to a task respects the land-in KV value.
    // This is a regression test: open_task() was not reading the KV.
    let test = harness::WormholeTest::new(8942);

    let home_proj = format!("{}kv-task-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_id = format!("{}KV-TASK", TEST_PREFIX);

    init_git_repo(&home_dir);

    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_id, &home_proj);

    // Store key is now "repo:branch"
    let store_key = test.task_store_key(&task_id, &home_proj);

    // Directly set land-in=terminal for the task using store_key
    test.cli(&format!("wormhole kv set '{}' land-in terminal", store_key))
        .unwrap();

    // Switch to home project first (so we're not on the task)
    test.cli(&format!("wormhole open {}", home_proj)).unwrap();
    test.assert_focus(Editor(&home_proj));

    // Switch to task - should respect land-in=terminal
    test.cli(&format!("wormhole open '{}'", store_key)).unwrap();
    test.assert_focus(Terminal(&store_key));
}

#[test]
fn test_tasks_persist_after_tmux_window_closed() {
    // Tasks should remain in project list even after their tmux window is closed.
    // This allows users to see all their tasks after restarting tmux or wormhole.
    let test = harness::WormholeTest::new(8945);

    let home_proj = format!("{}list-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_1 = format!("{}LIST-T1", TEST_PREFIX);
    let task_2 = format!("{}LIST-T2", TEST_PREFIX);

    init_git_repo(&home_dir);

    // Create home project and two tasks
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_1, &home_proj);
    test.create_task(&task_2, &home_proj);

    let task_1_key = test.task_store_key(&task_1, &home_proj);
    let task_2_key = test.task_store_key(&task_2, &home_proj);

    // Switch to both tasks to ensure they're in the ring and have tmux windows
    test.cli(&format!("wormhole open '{}'", task_1_key))
        .unwrap();
    test.cli(&format!("wormhole open '{}'", task_2_key))
        .unwrap();

    // Verify both tasks are in the project list
    assert!(
        test.task_in_list(&home_proj, &task_1),
        "Task 1 should be in list initially"
    );
    assert!(
        test.task_in_list(&home_proj, &task_2),
        "Task 2 should be in list initially"
    );

    // Kill task 1's tmux window directly (bypassing wormhole's close_project)
    test.kill_tmux_window(&task_1_key);

    // Wait for window to be gone
    assert!(
        test.wait_until(|| !test.tmux_window_exists(&task_1_key), 5),
        "Task 1 tmux window should be closed"
    );

    // Both tasks should STILL be in the list (tasks persist regardless of tmux windows)
    assert!(
        test.task_in_list(&home_proj, &task_1),
        "Task 1 should STILL be in list after tmux window closed"
    );
    assert!(
        test.task_in_list(&home_proj, &task_2),
        "Task 2 should still be in list"
    );
}

#[test]
fn test_neighbors_returns_project_key() {
    // Verify /project/neighbors returns project_key for each item in the ring.
    // Tasks have project_key containing ':', regular projects don't.
    let test = harness::WormholeTest::new(8946);

    let home_proj = format!("{}neighbors-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_1 = format!("{}NBR-T1", TEST_PREFIX);
    let task_2 = format!("{}NBR-T2", TEST_PREFIX);

    init_git_repo(&home_dir);

    // Create home project and two tasks from the same repo
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_1, &home_proj);
    test.create_task(&task_2, &home_proj);

    let task_1_key = test.task_store_key(&task_1, &home_proj);
    let task_2_key = test.task_store_key(&task_2, &home_proj);

    // Switch to both tasks to add them to the ring
    test.cli(&format!("wormhole open '{}'", task_1_key))
        .unwrap();
    test.cli(&format!("wormhole open '{}'", task_2_key))
        .unwrap();

    // Get neighbors endpoint
    let neighbors_json = test.http_get("/project/neighbors").unwrap();
    let neighbors: Value = serde_json::from_str(&neighbors_json).unwrap();
    let ring = neighbors["ring"]
        .as_array()
        .expect("ring should be an array");

    // Collect all project_keys
    let keys: Vec<&str> = ring
        .iter()
        .filter_map(|e| e["project_key"].as_str())
        .collect();

    // Verify tasks are in ring with colon-separated keys
    assert!(
        keys.contains(&task_1_key.as_str()),
        "Task 1 key '{}' should be in ring, got: {:?}",
        task_1_key,
        keys
    );
    assert!(
        keys.contains(&task_2_key.as_str()),
        "Task 2 key '{}' should be in ring, got: {:?}",
        task_2_key,
        keys
    );

    // Verify regular project is in ring without colon
    assert!(
        keys.contains(&home_proj.as_str()),
        "Project '{}' should be in ring, got: {:?}",
        home_proj,
        keys
    );
}

#[test]
fn test_tasks_appear_without_terminal_windows() {
    // Tasks should appear in project list even without active terminal windows.
    let test = harness::WormholeTest::new(8951);

    let home_proj = format!("{}tasks-no-term", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}task-branch", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);

    test.create_worktree_directly(&home_dir, &home_proj, &task_branch);

    test.cli("wormhole refresh").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));

    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "Task '{}:{}' should appear in project list even without terminal window",
        home_proj,
        task_branch
    );
}

#[test]
fn test_switch_to_project_when_task_exists() {
    // Regression test: switching to a project by name should open the PROJECT
    // directory, not a task directory, even when both exist for the same repo.
    let test = harness::WormholeTest::new(8953);

    let home_proj = format!("{}switch-proj", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}task-exists", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);

    let task_dir = test.create_worktree_directly(&home_dir, &home_proj, &task_branch);

    test.http_post("/project/refresh-tasks").unwrap();

    // Verify task is discovered
    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "Task should be discovered after refresh"
    );

    // Switch to the task first (so it's the most recent)
    let task_key = test.task_store_key(&task_branch, &home_proj);
    test.cli(&format!("wormhole open '{}'", task_key)).unwrap();
    test.assert_tmux_cwd(&task_dir);

    // Now switch to the PROJECT by name (not the task)
    // The bug would cause this to stay in task dir or return wrong project
    test.cli(&format!("wormhole open {}", home_proj)).unwrap();

    // Verify we're in the PROJECT directory, not the task worktree
    test.assert_tmux_cwd(&home_dir);

    // Also verify the project (not task) is in the list
    assert!(
        test.project_in_list(&home_proj),
        "Project '{}' (without branch) should be in list after switching to it",
        home_proj
    );

    // PART 2: Test switching by absolute PATH (not name)
    // This exercises a different code path in resolve_project that also had the bug.

    // Switch to task first
    test.cli(&format!("wormhole open '{}'", task_key)).unwrap();
    test.assert_tmux_cwd(&task_dir);

    // Now switch by absolute path to the project directory
    test.cli(&format!("wormhole open {}", home_dir)).unwrap();

    // Should be in project dir, not task dir
    test.assert_tmux_cwd(&home_dir);
}

#[test]
fn test_open_worktree_path_resolves_to_task() {
    // Regression test: `wormhole open <worktree-dir>` should resolve to the task,
    // not the base project whose repo_name matches the leaf directory.
    let test = harness::WormholeTest::new(8964);

    let home_proj = format!("{}wt-path", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}wt-branch", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);

    let task_dir = test.create_worktree_directly(&home_dir, &home_proj, &task_branch);

    test.http_post("/project/refresh-tasks").unwrap();

    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "Task should be discovered after refresh"
    );

    // Open by absolute worktree path — this is what `wormhole open .` does from a worktree dir.
    test.cli(&format!("wormhole open {}", task_dir)).unwrap();

    // Should land in the task worktree, not the base project dir.
    test.assert_tmux_cwd(&task_dir);

    // The task (not the base project) should be the current entry in the ring.
    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "Task '{}:{}' should be in project list after opening by worktree path",
        home_proj,
        task_branch
    );
}

#[test]
fn test_file_opens_in_project_not_task() {
    // Regression test: /file/ endpoint should open files in the correct project,
    // not a task from the same repo.
    let test = harness::WormholeTest::new(8954);

    let home_proj = format!("{}file-proj", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}file-task", TEST_PREFIX);

    init_git_repo(&home_dir);

    let test_file = format!("{}/src/main.rs", home_dir);
    std::fs::create_dir_all(format!("{}/src", home_dir)).unwrap();
    std::fs::write(&test_file, "fn main() {}").unwrap();

    test.create_project(&home_dir, &home_proj);

    Command::new("git")
        .args(["add", "."])
        .current_dir(&home_dir)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "add src"])
        .current_dir(&home_dir)
        .output()
        .unwrap();

    test.create_worktree_directly(&home_dir, &home_proj, &task_branch);

    test.http_post("/project/refresh-tasks").unwrap();

    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "Task should be discovered"
    );

    let task_key = test.task_store_key(&task_branch, &home_proj);
    test.cli(&format!("wormhole open '{}'", task_key)).unwrap();

    test.cli(&format!("wormhole open {}", test_file)).unwrap();

    test.assert_focus(Editor(&home_proj));
    test.assert_tmux_cwd(&home_dir);
}

#[test]
fn test_project_list_active_flag() {
    // `wormhole project list --active` should only show projects with tmux windows.
    // Tasks without terminal windows should be excluded.
    let test = harness::WormholeTest::new(8956);

    let home_proj = format!("{}active-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_with_window = format!("{}ACTIVE-WIN", TEST_PREFIX);
    let task_no_window = format!("{}ACTIVE-NOWIN", TEST_PREFIX);

    init_git_repo(&home_dir);

    // Create home project (has tmux window)
    test.create_project(&home_dir, &home_proj);

    // Create a task via wormhole (will have tmux window)
    test.create_task(&task_with_window, &home_proj);

    // Create a worktree directly with git (no tmux window)
    test.create_worktree_directly(&home_dir, &home_proj, &task_no_window);

    // Refresh to discover the new task
    test.cli("wormhole refresh").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));

    // Verify both tasks are in the regular list
    assert!(
        test.task_in_list(&home_proj, &task_with_window),
        "Task with window should be in regular list"
    );
    assert!(
        test.task_in_list(&home_proj, &task_no_window),
        "Task without window should be in regular list"
    );

    // Get project list with --active flag
    let active_output = test
        .cli("wormhole project list --active --name-only")
        .unwrap();
    let active_lines: Vec<&str> = active_output.lines().collect();

    let task_with_window_key = test.task_store_key(&task_with_window, &home_proj);
    let task_no_window_key = test.task_store_key(&task_no_window, &home_proj);

    // Task with window should appear in --active list
    assert!(
        active_lines
            .iter()
            .any(|l| l.contains(&task_with_window_key)),
        "Task with tmux window '{}' should appear in --active list, got: {:?}",
        task_with_window_key,
        active_lines
    );

    // Task without window should NOT appear in --active list
    assert!(
        !active_lines.iter().any(|l| l.contains(&task_no_window_key)),
        "Task without tmux window '{}' should NOT appear in --active list, got: {:?}",
        task_no_window_key,
        active_lines
    );

    // Home project should appear (it has a tmux window)
    assert!(
        active_lines.iter().any(|l| *l == home_proj),
        "Home project '{}' should appear in --active list, got: {:?}",
        home_proj,
        active_lines
    );
}

#[test]
fn test_next_and_previous_are_inverses() {
    // Fundamental invariant: next followed by previous (or vice versa)
    // should return to the starting project.
    let test = harness::WormholeTest::new(8957);

    let proj_a = format!("{}inv-a", TEST_PREFIX);
    let proj_b = format!("{}inv-b", TEST_PREFIX);
    let dir_a = format!("/tmp/{}", proj_a);
    let dir_b = format!("/tmp/{}", proj_b);

    init_git_repo(&dir_a);
    init_git_repo(&dir_b);

    test.create_project(&dir_a, &proj_a);
    test.create_project(&dir_b, &proj_b);

    // Start at B (most recently opened)
    test.assert_focus(Editor(&proj_b));

    // next then previous should return to B
    test.cli("wormhole project next").unwrap();
    test.cli("wormhole project previous").unwrap();
    test.assert_focus(Editor(&proj_b));

    // previous then next should return to B
    test.cli("wormhole project previous").unwrap();
    test.cli("wormhole project next").unwrap();
    test.assert_focus(Editor(&proj_b));
}

#[test]
fn test_switch_creates_task_from_colon_syntax() {
    // `w project switch repo:branch` should create the task if it doesn't exist
    let test = harness::WormholeTest::new(8952);

    let home_proj = format!("{}colon-create", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}new-task", TEST_PREFIX);

    // Clean up and create home directory
    init_git_repo(&home_dir);

    // Register home project
    test.create_project(&home_dir, &home_proj);

    // Use colon syntax to create a NEW task (not --home-project/--branch)
    let task_key = format!("{}:{}", home_proj, task_branch);
    test.cli(&format!("wormhole open '{}'", task_key)).unwrap();

    // Give time for task creation
    std::thread::sleep(std::time::Duration::from_millis(500));

    // Verify the worktree was created
    let worktree_path = test.task_worktree_path(&home_proj, &task_branch);
    assert!(
        std::path::Path::new(&worktree_path).exists(),
        "Worktree should be created at {}",
        worktree_path
    );

    // Refresh and verify task appears in list
    test.cli("wormhole refresh").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));

    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "Task '{}' should be created via colon syntax",
        task_key
    );
}

#[test]
fn test_default_project_branch_resolution() {
    let default_project = format!("{}default-project", TEST_PREFIX);
    let other_project = format!("{}other-project", TEST_PREFIX);
    let default_dir = format!("/tmp/{}", default_project);
    let other_dir = format!("/tmp/{}", other_project);
    let existing_branch = format!("{}existing-branch", TEST_PREFIX);
    let new_branch = format!("{}new-default-branch", TEST_PREFIX);
    let test = harness::WormholeTest::new_with_env(
        18926,
        &[("WORMHOLE_DEFAULT_PROJECT", &default_project)],
    );

    init_git_repo(&default_dir);
    init_git_repo(&other_dir);
    test.create_project(&default_dir, &default_project);
    test.create_project(&other_dir, &other_project);
    test.create_task(&existing_branch, &other_project);

    test.cli(&format!("wormhole open ':{}'", existing_branch))
        .unwrap();
    test.assert_tmux_cwd(&test.task_worktree_path(&other_project, &existing_branch));

    test.cli(&format!("wormhole open ':{}'", new_branch))
        .unwrap();
    assert!(
        test.task_in_list(&default_project, &new_branch),
        "new branch-only task should be created in the default project"
    );
}

#[test]
fn test_remove_task_deletes_worktree_from_disk() {
    let test = harness::WormholeTest::new(8958);

    let home_proj = format!("{}rm-task", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}RM-BRANCH", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_branch, &home_proj);

    let store_key = test.task_store_key(&task_branch, &home_proj);
    let worktree_path = test.task_worktree_path(&home_proj, &task_branch);
    assert!(
        std::path::Path::new(&worktree_path).exists(),
        "Worktree should exist before removal"
    );

    test.http_post(&format!("/project/close/{}?remove=true", store_key))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));

    assert!(
        !std::path::Path::new(&worktree_path).exists(),
        "Worktree directory should be deleted after removal"
    );
    assert!(
        !test.task_in_list(&home_proj, &task_branch),
        "Task should not appear in list after removal"
    );
}

#[test]
fn test_task_with_slash_in_branch() {
    let test = harness::WormholeTest::new(8959);

    let home_proj = format!("{}slash-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}feat/slash-test", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_branch, &home_proj);

    let store_key = test.task_store_key(&task_branch, &home_proj);

    // Task should be listed
    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "Task with / in branch should appear in list"
    );

    test.cli(&format!("wormhole open '{}'", store_key)).unwrap();
    test.assert_tmux_window(&task_branch);
    test.assert_editor_window(&task_branch.replace('/', "--"));
}

#[test]
fn test_dashboard_renders_card_md() {
    let test = harness::WormholeTest::new(8960);

    let home_proj = format!("{}dash-card", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}CARD-MD", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_branch, &home_proj);

    // card.md lives in the worktree's git directory
    let worktree_path = test.task_worktree_path(&home_proj, &task_branch);
    let git_dir = Command::new("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(&worktree_path)
        .output()
        .unwrap();
    let card_dir = format!(
        "{}/wormhole",
        String::from_utf8_lossy(&git_dir.stdout).trim()
    );
    std::fs::create_dir_all(&card_dir).unwrap();
    std::fs::write(
        format!("{}/card.md", card_dir),
        "[my link](https://example.com)\n",
    )
    .unwrap();

    let html = test.http_get("/").unwrap();

    assert!(
        html.contains("card-content"),
        "Dashboard should contain card-content div"
    );
    assert!(
        html.contains("https://example.com"),
        "Dashboard should contain rendered link from card.md"
    );
    assert!(
        html.contains("my link"),
        "Dashboard should contain link text from card.md"
    );
}

#[test]
fn test_task_worktree_contains_only_the_checkout() {
    // Task creation must not add files to the worktree, nor replace a tracked
    // CLAUDE.md.
    let test = harness::WormholeTest::new(8961);

    let home_proj = format!("{}agent-inst", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}AGENT-INST", TEST_PREFIX);

    init_git_repo(&home_dir);

    // Add a tracked CLAUDE.md to the repo before task creation
    std::fs::write(format!("{}/CLAUDE.md", home_dir), "# Original").unwrap();
    Command::new("git")
        .args(["add", "CLAUDE.md"])
        .current_dir(&home_dir)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "add CLAUDE.md"])
        .current_dir(&home_dir)
        .output()
        .unwrap();

    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_branch, &home_proj);

    let worktree_path = test.task_worktree_path(&home_proj, &task_branch);

    let status = Command::new("git")
        .args(["status", "--porcelain", "--ignored"])
        .current_dir(&worktree_path)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), "");
    assert!(!std::path::Path::new(&format!("{}/CLAUDE.md", worktree_path)).is_symlink());
}

#[test]
fn test_close_publishes_editor_close_message() {
    // Verify that `project close` publishes editor/close to the message channel
    // with the correct project key, so the VSCode extension can close the window.
    // This test works in headless mode (no real editor needed).
    let test = harness::WormholeTest::new(8965);

    let home_proj = format!("{}close-msg", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}CLOSE-MSG", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_branch, &home_proj);

    let store_key = test.task_store_key(&task_branch, &home_proj);

    // Register a message consumer for this task's editor role
    let msgs = test
        .http_get(&format!(
            "/project/messages/{}?role=editor&wait=0",
            store_key
        ))
        .unwrap();
    assert_eq!(msgs, "[]", "No messages before close");

    // Close the task
    test.cli(&format!("wormhole project close '{}'", store_key))
        .unwrap();

    // Poll for the editor/close message (wait up to 5s for delivery)
    let msgs_raw = test
        .http_get(&format!(
            "/project/messages/{}?role=editor&wait=5",
            store_key
        ))
        .unwrap();
    let msgs: Vec<Value> = serde_json::from_str(&msgs_raw).expect("valid JSON");
    assert!(
        msgs.iter().any(|m| m["method"] == "editor/close"),
        "project close should publish editor/close message, got: {}",
        msgs_raw
    );
}

#[test]
fn test_close_zen_mode_window() {
    // Verify that editor close works even in zen mode, where Hammerspoon-based
    // close fails. Requires the wormhole VSCode extension to be installed.
    if editor_is_none() {
        return;
    }
    let test = harness::WormholeTest::new(8962);

    let proj = format!("{}zen-close", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);

    init_git_repo(&dir);

    test.create_project(&dir, &proj);
    test.cli(&format!("wormhole open {}", proj)).unwrap();
    test.assert_focus(Editor(&proj));

    // Wait for the VSCode extension to connect and start polling
    std::thread::sleep(Duration::from_secs(3));

    // Enter zen mode via the message channel
    test.publish_message(&proj, "editor/toggleZenMode", "editor")
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));

    // Close the project — server publishes editor/close via messages
    test.cli(&format!("wormhole project close {}", proj))
        .unwrap();

    assert!(
        test.wait_until(|| !test.window_exists(&proj), 10),
        "Editor window should be closed even in zen mode"
    );
}

#[test]
fn test_branch_renamed_in_worktree_keeps_its_project() {
    // The worktree directory encodes the project's branch, and that is the
    // project's identity whatever is checked out there, even once the
    // directory's branch no longer exists. Renaming the branch in place leaves
    // the project where it was, and `doctor conform` leaves the worktree alone.
    let test = harness::WormholeTest::new(8967);

    let home_proj = format!("{}mismatch-home", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let old_branch = "feature";
    let new_branch = "feature-renamed";

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);

    let worktree = test.create_worktree_directly(&home_dir, &home_proj, old_branch);
    Command::new("git")
        .args(["branch", "-m", old_branch, new_branch])
        .current_dir(&worktree)
        .output()
        .unwrap();

    test.cli("wormhole refresh").unwrap();
    assert!(
        test.task_in_list(&home_proj, old_branch),
        "the project should keep the branch its worktree directory encodes"
    );
    assert!(
        !test.task_in_list(&home_proj, new_branch),
        "the renamed branch must not become a project of its own"
    );

    test.cli("wormhole doctor conform").unwrap();
    assert!(
        std::path::Path::new(&worktree).is_dir(),
        "conform should leave the worktree at {}",
        worktree
    );
    assert!(
        !std::path::Path::new(&test.task_worktree_path(&home_proj, new_branch)).exists(),
        "conform should not create a worktree for the renamed branch"
    );

    let key = test.task_store_key(old_branch, &home_proj);
    test.cli(&format!("wormhole open '{}'", key)).unwrap();
    test.assert_tmux_cwd(&worktree);
}

#[test]
fn test_configured_panes_open_with_project_window() {
    // `[project_layout]` in wormhole.toml: a new project window is split as the
    // entries matching the project say (and not as the others say), each
    // command reaches a shell that has the WORMHOLE_* variables, and focus
    // lands where the config says. Opening the project again finds the window
    // as it is and adds nothing.
    let port = 18928;
    let config = format!("/tmp/wh-test-config-{}.toml", port);
    std::fs::write(
        &config,
        r#"
[project_layout]
"*" = [
    { split = "right", command = "printf PANE:%s\\n \"$WORMHOLE_PROJECT_NAME\"; sleep 300" },
    { split = "below", size = "5", focus = false },
]
"some-other-project:*" = [
    { split = "below" },
]
"#,
    )
    .unwrap();
    let test = harness::WormholeTest::new_with_env(port, &[("WORMHOLE_CONFIG", &config)]);

    let proj = format!("{}panes", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    let panes_before = test.pane_count();
    test.create_project(&dir, &proj);

    let expected = format!("PANE:{}", proj);
    assert!(
        test.wait_until(|| test.pane_showing(&expected).is_some(), 10),
        "expected {:?} on screen in some pane of {}",
        expected,
        test.pane_listing()
    );
    let command_pane = test.pane_showing(&expected).unwrap();
    assert_eq!(
        test.pane_count(),
        panes_before + 3,
        "the shell plus two configured panes, in {}",
        test.pane_listing()
    );
    assert_eq!(
        test.focused_pane(),
        command_pane,
        "a pane that declines focus leaves it with the pane before it"
    );

    test.cli(&format!("wormhole open {}", proj)).unwrap();
    assert_eq!(
        test.pane_count(),
        panes_before + 3,
        "reopening an open project must not add panes: {}",
        test.pane_listing()
    );
}

#[test]
fn test_run_in_terminal() {
    // A command run in a project's terminal, in a directory of the caller's
    // choosing. The pane existing proves nothing — what is asserted is that the
    // command reached a shell and ran there, which is what silently failed when
    // the daemon composed the command itself and chose the directory itself.
    let test = harness::WormholeTest::new(8968);

    let proj = format!("{}terminal-run", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    let elsewhere = format!("{}/deeper", dir);
    init_git_repo(&dir);
    std::fs::create_dir_all(&elsewhere).unwrap();
    test.create_project(&dir, &proj);

    let cmd = "printf RAN:%s\\\\n \"$PWD\"; sleep 300";
    let query = format!(
        "project={}&cwd={}&cmd={}",
        proj,
        urlencode(&elsewhere),
        urlencode(cmd)
    );
    test.http_post(&format!("/terminal/run?{}", query)).unwrap();

    let expected = format!("RAN:{}", elsewhere);
    assert!(
        test.wait_until(|| test.pane_showing(&expected).is_some(), 10),
        "expected {:?} on screen in some pane of {}",
        expected,
        test.pane_listing()
    );
    let pane = test.pane_showing(&expected).unwrap();

    // A pid says the thing is already running: its pane is focused, and nothing
    // is run a second time.
    let pid = test.pane_foreground_pid(&pane);
    let panes = test.pane_count();
    test.http_post(&format!("/terminal/run?{}&pid={}", query, pid))
        .unwrap();
    assert!(
        test.wait_until(|| test.focused_pane() == pane, 10),
        "a pid names a pane to focus, and this is {}",
        test.pane_listing()
    );
    assert_eq!(
        test.pane_count(),
        panes,
        "focusing is instead of running, not as well: {}",
        test.pane_listing()
    );
    assert_eq!(
        test.capture_pane(&pane).matches(&expected).count(),
        1,
        "the pane it is running in must not be typed into"
    );

    // Without a pid there is nothing to focus, so it runs, in a pane of its own.
    test.http_post(&format!("/terminal/run?{}", query)).unwrap();
    assert!(
        test.wait_until(|| test.pane_count() == panes + 1, 10),
        "expected a pane of its own: {}",
        test.pane_listing()
    );
}

#[test]
fn test_terminal_run_defaults_cwd_to_working_tree_with_cors() {
    let test = harness::WormholeTest::new(18930);

    let proj = format!("{}terminal-run-default-cwd", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    let canonical_dir = std::fs::canonicalize(&dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    test.create_project(&dir, &proj);

    let cmd = "printf RAN:%s\\\\n \"$PWD\"; sleep 300";
    let url = format!(
        "http://127.0.0.1:18930/terminal/run?project={}&cmd={}",
        proj,
        urlencode(cmd)
    );
    let output = Command::new("curl")
        .args(["-s", "-i", "-X", "POST", &url])
        .output()
        .unwrap();
    let response = String::from_utf8_lossy(&output.stdout);
    assert!(
        response.starts_with("HTTP/1.1 200 "),
        "expected 200 OK without cwd, got:\n{}",
        response
    );
    assert!(
        response
            .to_lowercase()
            .contains("access-control-allow-origin: *"),
        "expected CORS header on /terminal/run, got:\n{}",
        response
    );

    let expected = format!("RAN:{}", canonical_dir);
    assert!(
        test.wait_until(
            || test.pane_showing(&expected).is_some()
                || test.pane_showing(&format!("RAN:{}", dir)).is_some(),
            10
        ),
        "expected {:?} on screen in some pane of {}",
        expected,
        test.pane_listing()
    );
}

#[test]
fn test_terminal_run_reuses_existing_pane_running_command() {
    let test = harness::WormholeTest::new(18931);

    let proj = format!("{}terminal-run-reuse", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    test.create_project(&dir, &proj);

    let cmd = "printf '%s_%s\\n' REUSE OK; /bin/sleep 300";
    let query = format!(
        "project={}&cmd={}&reuse=sleep",
        proj,
        urlencode(cmd)
    );
    test.http_post(&format!("/terminal/run?{}", query)).unwrap();

    assert!(
        test.wait_until(|| test.pane_showing("REUSE_OK").is_some(), 10),
        "expected REUSE_OK on screen in {}",
        test.pane_listing()
    );
    let pane = test.pane_showing("REUSE_OK").unwrap();
    let panes = test.pane_count();

    // Switch focus away from the sleep pane so we verify reuse focuses it back.
    test.http_post(&format!(
        "/terminal/run?project={}&cmd={}",
        proj,
        urlencode("true")
    ))
    .unwrap();
    assert!(
        test.wait_until(|| test.pane_count() == panes + 1 && test.focused_pane() != pane, 10),
        "expected focus to move to another pane in {}",
        test.pane_listing()
    );
    let panes_before_reuse = test.pane_count();

    // Calling /terminal/run again with reuse=sleep focuses the existing pane
    // rather than splitting another one.
    test.http_post(&format!("/terminal/run?{}", query)).unwrap();
    assert!(
        test.wait_until(|| test.focused_pane() == pane, 10),
        "expected existing pane {} to be focused in {}",
        pane,
        test.pane_listing()
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(
        test.pane_count(),
        panes_before_reuse,
        "reuse=sleep should not open a second pane: {}",
        test.pane_listing()
    );
}

#[test]
fn test_terminal_focus_returns_cors_ok() {
    let _test = harness::WormholeTest::new(18932);
    let output = Command::new("curl")
        .args([
            "-s",
            "-i",
            "-X",
            "POST",
            "http://127.0.0.1:18932/terminal/focus?message=Opening%20PR",
        ])
        .output()
        .unwrap();
    let response = String::from_utf8_lossy(&output.stdout);
    assert!(
        response.starts_with("HTTP/1.1 200 "),
        "expected 200 OK from /terminal/focus, got:\n{}",
        response
    );
    assert!(
        response
            .to_lowercase()
            .contains("access-control-allow-origin: *"),
        "expected CORS header on /terminal/focus, got:\n{}",
        response
    );
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{:02X}", b),
        })
        .collect()
}

#[test]
fn test_branch_created_in_worktree_belongs_to_its_project() {
    // A branch belongs to the project in whose worktree it is checked out:
    // after `git checkout -b other` inside the worktree of `repo:feature`, the
    // project is still `repo:feature`, and opening `repo:other` or `:other`
    // lands in that worktree rather than creating a second one.
    let test = harness::WormholeTest::new(18927);

    let home_proj = format!("{}checked-out-branch", TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}feature", TEST_PREFIX);
    let other_branch = format!("{}other", TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_branch, &home_proj);
    let worktree = test.task_worktree_path(&home_proj, &task_branch);

    let checkout = std::process::Command::new("git")
        .args(["checkout", "-b", &other_branch])
        .current_dir(&worktree)
        .output()
        .unwrap();
    assert!(
        checkout.status.success(),
        "checkout failed: {}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    test.cli("wormhole refresh").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        test.task_in_list(&home_proj, &task_branch),
        "the project should keep its identity after a branch is created in its worktree"
    );
    assert!(
        !test.task_in_list(&home_proj, &other_branch),
        "the checked-out branch must not become a project of its own"
    );

    test.cli(&format!("wormhole open '{}:{}'", home_proj, other_branch))
        .unwrap();
    test.assert_tmux_cwd(&worktree);
    assert!(
        !std::path::Path::new(&test.task_worktree_path(&home_proj, &other_branch)).exists(),
        "no worktree should be created for a branch checked out in an existing project"
    );

    let resolved = test
        .http_get(&format!("/project/switch/:{}?sync=1", other_branch))
        .unwrap();
    assert!(resolved.contains("ok"), "unexpected response: {}", resolved);
    test.assert_tmux_cwd(&worktree);
}

#[test]
fn test_switcher_highlights_shown_project_after_closing_current() {
    let test = harness::WormholeTest::new(18928);

    let [proj_a, proj_b, proj_c] = ["a", "b", "c"].map(|s| format!("{}hl-{}", TEST_PREFIX, s));
    for proj in [&proj_a, &proj_b, &proj_c] {
        let dir = format!("/tmp/{}", proj);
        init_git_repo(&dir);
        test.create_project(&dir, proj);
        test.cli(&format!("wormhole open {}", proj)).unwrap();
        test.assert_focus(Editor(proj));
    }
    test.cli("wormhole project previous").unwrap();
    test.assert_focus(Editor(&proj_b));

    test.cli(&format!("wormhole project close {}", proj_b))
        .unwrap();
    assert!(
        test.wait_until(|| !test.tmux_window_exists(&proj_b), 5),
        "{} window should be closed",
        proj_b
    );

    let highlighted = || {
        let neighbors: Value =
            serde_json::from_str(&test.http_get("/project/neighbors?active=true").unwrap())
                .unwrap();
        neighbors["ring"][0]["project_key"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    assert!(
        test.wait_until(|| highlighted() == test.get_tmux_window_name(), 5),
        "switcher highlights {} but tmux shows {}",
        highlighted(),
        test.get_tmux_window_name()
    );
}

#[test]
fn test_task_creates_configured_worktree_links() {
    // A repo under a directory in `[worktree_links]` gets the configured
    // symlinks in the directory holding its task worktrees, so that agents
    // started in any of those worktrees find them in a parent directory.
    let port = 18929;
    let target = format!("/tmp/wh-test-link-target-{}.md", port);
    std::fs::write(&target, "instructions").unwrap();
    let config = format!("/tmp/wh-test-config-{}.toml", port);
    std::fs::write(
        &config,
        format!(
            r#"
[worktree_links."/tmp"]
"AGENTS.md" = "{target}"
"#
        ),
    )
    .unwrap();
    let test = harness::WormholeTest::new_with_env(port, &[("WORMHOLE_CONFIG", &config)]);

    let proj = format!("{}links", TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    test.create_project(&dir, &proj);
    let branch = format!("{}LINKS", TEST_PREFIX);
    test.create_task(&branch, &proj);

    let worktree = std::path::PathBuf::from(test.task_worktree_path(&proj, &branch));
    let link = worktree
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("AGENTS.md");
    assert_eq!(
        std::fs::read_link(&link).ok(),
        Some(std::path::PathBuf::from(&target)),
        "{} should be a symlink to {target}",
        link.display()
    );
}
