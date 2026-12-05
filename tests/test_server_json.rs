mod harness;

use harness::init_git_repo;
use serde_json::Value;

/// Tests for server JSON responses.
/// These use the existing test harness which handles tmux setup.
/// Run with: make integration-test-headless

#[test]
fn test_project_list_json_structure() {
    // Use unique port to avoid conflicts with other tests
    let test = harness::WormholeTest::new(18910);

    let response = test.http_get("/project/list").unwrap();
    let json: Value = serde_json::from_str(&response).expect("Should be valid JSON");

    // Should have "current" and "available" arrays
    assert!(json["current"].is_array(), "Should have 'current' array");
    assert!(
        json["available"].is_array(),
        "Should have 'available' array"
    );
}

#[test]
fn test_project_show_returns_json() {
    let test = harness::WormholeTest::new(18911);

    // Create a test project
    let proj = format!("{}json-test", harness::TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    test.create_project(&dir, &proj);

    let response = test.http_get(&format!("/project/show/{}", proj)).unwrap();
    let json: Value = serde_json::from_str(&response).expect("Should be valid JSON");

    // Should have expected fields
    assert!(json["name"].is_string(), "Should have 'name' field");
    assert!(json["path"].is_string(), "Should have 'path' field");
}

#[test]
fn test_task_remove_deletes_kv_file() {
    let test = harness::WormholeTest::new(18912);

    let home_proj = format!("{}kv-cleanup", harness::TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let task_branch = format!("{}cleanup-task", harness::TEST_PREFIX);

    init_git_repo(&home_dir);

    // Create project and task
    test.create_project(&home_dir, &home_proj);
    test.create_task(&task_branch, &home_proj);

    let store_key = test.task_store_key(&task_branch, &home_proj);

    // Set a KV value on the task
    test.http_put(&format!("/kv/{}/test_key", store_key), "test_value")
        .unwrap();

    // Verify KV file exists
    let kv_file = format!(
        "{}/.git/wormhole/kv/{}_{}.json",
        home_dir, home_proj, task_branch
    );
    assert!(
        std::path::Path::new(&kv_file).exists(),
        "KV file should exist before removal: {}",
        kv_file
    );

    // Remove the task
    test.http_post(&format!("/project/close/{}?remove=true", store_key))
        .unwrap();

    // KV file should be deleted
    assert!(
        !std::path::Path::new(&kv_file).exists(),
        "KV file should be deleted after task removal: {}",
        kv_file
    );
}

/// `wormhole project done` with no name sends the current directory: a kv
/// request may identify a task by a path inside its worktree.
#[test]
fn test_kv_set_by_path_inside_task_worktree() {
    let test = harness::WormholeTest::new(18950);

    let home_proj = format!("{}kv-by-path", harness::TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let branch = format!("{}kv-by-path-task", harness::TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&branch, &home_proj);

    let store_key = test.task_store_key(&branch, &home_proj);
    let worktree = test.task_worktree_path(&home_proj, &branch);
    let encoded =
        percent_encoding::utf8_percent_encode(&worktree, percent_encoding::NON_ALPHANUMERIC)
            .to_string();

    test.http_put(&format!("/kv/{}/status", encoded), "done")
        .unwrap();

    assert_eq!(
        test.http_get(&format!("/kv/{}/status", store_key)).unwrap(),
        "done"
    );
}

/// `project close --remove` returns once the worktree is removed, so that the
/// caller can then delete the branch.
#[test]
fn test_close_remove_returns_after_worktree_is_removed() {
    let test = harness::WormholeTest::new(18951);

    let home_proj = format!("{}close-remove-waits", harness::TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let branch = format!("{}close-remove-waits-task", harness::TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&branch, &home_proj);
    let store_key = test.task_store_key(&branch, &home_proj);
    let worktree = test.task_worktree_path(&home_proj, &branch);

    test.cli(&format!("wormhole project close --remove '{}'", store_key))
        .unwrap();

    assert!(
        !std::path::Path::new(&worktree).exists(),
        "worktree should be gone when close --remove returns: {}",
        worktree
    );
    let delete = std::process::Command::new("git")
        .args(["branch", "-D", &branch])
        .current_dir(&home_dir)
        .output()
        .unwrap();
    assert!(
        delete.status.success(),
        "branch should be deletable when close --remove returns: {}",
        String::from_utf8_lossy(&delete.stderr)
    );
}

/// `project close --remove` fails when the worktree cannot be removed.
#[test]
fn test_close_remove_fails_when_worktree_cannot_be_removed() {
    let test = harness::WormholeTest::new(18952);

    let home_proj = format!("{}close-remove-fails", harness::TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let branch = format!("{}close-remove-fails-task", harness::TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&branch, &home_proj);
    let store_key = test.task_store_key(&branch, &home_proj);
    let worktree = test.task_worktree_path(&home_proj, &branch);
    // `git worktree remove --force` refuses a locked worktree.
    let lock = std::process::Command::new("git")
        .args(["worktree", "lock", &worktree])
        .current_dir(&home_dir)
        .output()
        .unwrap();
    assert!(lock.status.success());

    let result = test.cli(&format!("wormhole project close --remove '{}'", store_key));

    let _ = std::process::Command::new("git")
        .args(["worktree", "unlock", &worktree])
        .current_dir(&home_dir)
        .output();
    let error = result.expect_err("close --remove of a locked worktree should fail");
    assert!(error.contains("locked"), "{}", error);
}

/// `project close` (without --remove) leaves the task's worktree on disk, so the
/// task must remain offered by the picker: out of `current`, but in `available`.
#[test]
fn test_closed_task_remains_available() {
    let test = harness::WormholeTest::new(18926);

    let home_proj = format!("{}closed-available", harness::TEST_PREFIX);
    let home_dir = format!("/tmp/{}", home_proj);
    let branch = format!("{}reopen-me", harness::TEST_PREFIX);

    init_git_repo(&home_dir);
    test.create_project(&home_dir, &home_proj);
    test.create_task(&branch, &home_proj);

    let store_key = test.task_store_key(&branch, &home_proj);
    assert!(
        test.task_in_list(&home_proj, &branch),
        "Task should be in 'current' before close"
    );

    test.cli(&format!("wormhole project close '{}'", store_key))
        .unwrap();

    assert!(
        test.wait_until(|| !test.task_in_list(&home_proj, &branch), 10),
        "Closed task should leave 'current'"
    );

    let available = |body: &str| -> Vec<String> {
        let json: Value = serde_json::from_str(body).expect("Should be valid JSON");
        json["available"]
            .as_array()
            .expect("Should have 'available' array")
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect()
    };
    let body = test.http_get("/project/list").unwrap();
    assert!(
        available(&body).contains(&store_key),
        "Closed task '{}' should be in 'available', got: {}",
        store_key,
        body
    );
}

#[test]
fn test_poll_current_json_structure() {
    let test = harness::WormholeTest::new(18913);

    // Poll with short timeout
    let (body, headers) = test
        .http_get_with_header("/project/current/poll", "Prefer: wait=1")
        .unwrap();
    let json: Value = serde_json::from_str(&body).expect("Should be valid JSON");

    // Should have expected fields
    assert!(
        json.get("current").is_some(),
        "Should have 'current' field, got: {}",
        body
    );
    assert!(
        json["changed"].is_boolean(),
        "Should have 'changed' boolean field"
    );

    // Should have Preference-Applied header (case-insensitive)
    assert!(
        headers
            .to_lowercase()
            .contains("preference-applied: wait=1"),
        "Should have Preference-Applied header, got: {}",
        headers
    );
}

#[test]
fn test_poll_current_immediate_on_mismatch() {
    let test = harness::WormholeTest::new(18914);

    // Create a project so there's a current project
    let proj = format!("{}poll-mismatch", harness::TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    test.create_project(&dir, &proj);

    // Poll with a wrong current value - should return immediately
    let start = std::time::Instant::now();
    let (body, _) = test
        .http_get_with_header(
            "/project/current/poll?current=nonexistent",
            "Prefer: wait=30",
        )
        .unwrap();
    let elapsed = start.elapsed();

    let json: Value = serde_json::from_str(&body).expect("Should be valid JSON");

    // Should return immediately (well under 30s timeout)
    assert!(
        elapsed.as_secs() < 2,
        "Should return immediately on mismatch, took {:?}",
        elapsed
    );

    // Should indicate change
    assert_eq!(
        json["changed"].as_bool(),
        Some(true),
        "Should report changed=true on mismatch"
    );

    // Current should be the actual current project
    assert!(
        json["current"].as_str().is_some(),
        "Should return current project"
    );
}

#[test]
fn test_poll_current_timeout_no_change() {
    let test = harness::WormholeTest::new(18915);

    // Create a project
    let proj = format!("{}poll-timeout", harness::TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    test.create_project(&dir, &proj);

    // Poll with the correct current value and short timeout
    let start = std::time::Instant::now();
    let (body, _) = test
        .http_get_with_header(
            &format!("/project/current/poll?current={}", proj),
            "Prefer: wait=1",
        )
        .unwrap();
    let elapsed = start.elapsed();

    let json: Value = serde_json::from_str(&body).expect("Should be valid JSON");

    // Should take approximately the timeout duration
    assert!(
        elapsed.as_millis() >= 800,
        "Should wait near timeout duration, took {:?}",
        elapsed
    );

    // Should indicate no change
    assert_eq!(
        json["changed"].as_bool(),
        Some(false),
        "Should report changed=false on timeout"
    );

    // Current should still be the same
    assert_eq!(
        json["current"].as_str(),
        Some(proj.as_str()),
        "Current should remain unchanged"
    );
}

#[test]
fn test_poll_current_empty_string_treated_as_none() {
    let test = harness::WormholeTest::new(18919);

    // First, get current state without any current param
    let (body1, _) = test
        .http_get_with_header("/project/current/poll", "Prefer: wait=1")
        .unwrap();
    let json1: Value = serde_json::from_str(&body1).expect("Should be valid JSON");

    // Now poll with empty current= param (which JS sends as encodeURIComponent(''))
    // This should be treated identically to no param at all
    let (body2, _) = test
        .http_get_with_header("/project/current/poll?current=", "Prefer: wait=1")
        .unwrap();
    let json2: Value = serde_json::from_str(&body2).expect("Should be valid JSON");

    // Both should return the same result - empty string should be treated as None
    assert_eq!(
        json1["current"], json2["current"],
        "Empty current= should behave same as no current param"
    );
    assert_eq!(
        json1["changed"], json2["changed"],
        "Empty current= should behave same as no current param"
    );
}

#[test]
fn test_file_link_lands_on_the_line_in_the_projects_pr() {
    let test = harness::WormholeTest::new(18929);

    let proj = format!("{}github-pr-link", harness::TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    init_git_repo(&dir);
    std::fs::create_dir_all(format!("{}/src", dir)).unwrap();
    std::fs::write(format!("{}/src/a.go", dir), "package a\n").unwrap();
    test.create_project(&dir, &proj);
    test.http_put(
        &format!("/kv/{}/review_pr_url", proj),
        "https://github.com/o/r/pull/7",
    )
    .unwrap();

    let (_, headers) = test
        .http_get_with_header(
            &format!("/file{}/src/a.go:12?land-in=github-pr", dir),
            "Accept: */*",
        )
        .unwrap();

    // GitHub's anchor for a line of a PR's diff is the SHA-256 of the file's repo-relative path,
    // followed by R and the line number in the new version of the file.
    let sha256_of_src_a_go = "b2eedc85626e3bee5b3ec62bcbfa690a55a361e224785429ca4b9926904d3431";
    let expected = format!("https://github.com/o/r/pull/7/files#diff-{sha256_of_src_a_go}R12");
    assert!(
        headers
            .lines()
            .any(|l| l.eq_ignore_ascii_case(&format!("location: {expected}"))),
        "Expected a redirect to {expected}; got headers:\n{headers}"
    );
}

#[test]
fn test_project_create_without_switching_tmux_or_ring_current() {
    let test = harness::WormholeTest::new(18930);

    let proj = format!("{}create-home", harness::TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    let branch = format!("{}agent-wt", harness::TEST_PREFIX);
    let branch2 = format!("{}agent-wt-2", harness::TEST_PREFIX);

    init_git_repo(&dir);
    test.create_project(&dir, &proj);
    test.assert_tmux_window(&proj);

    // Create task via `wormhole project create repo:branch`
    let store_key = test.task_store_key(&branch, &proj);
    let expected_path = test.task_worktree_path(&proj, &branch);
    let out = test
        .cli(&format!("wormhole project create '{}'", store_key))
        .unwrap();
    assert_eq!(out.trim(), expected_path);
    assert!(std::path::Path::new(&expected_path).is_dir());

    // Must NOT have opened a tmux window or switched away from `proj`
    assert!(!test.tmux_window_exists(&store_key));
    assert_eq!(test.get_tmux_window_name(), proj);

    // Must NOT have displaced `current` in the ring
    let (body, _) = test
        .http_get_with_header("/project/current/poll", "Prefer: wait=1")
        .unwrap();
    let poll: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(poll["current"].as_str(), Some(proj.as_str()));

    // Task must be registered and visible in `/project/list`
    assert!(test.task_in_list(&proj, &branch));

    // `--output json` returns structured project_key + path (and is idempotent)
    let json_out = test
        .cli(&format!(
            "wormhole project create '{}' --output json",
            store_key
        ))
        .unwrap();
    let parsed: Value = serde_json::from_str(&json_out).expect("Should be valid JSON");
    assert_eq!(parsed["project_key"].as_str(), Some(store_key.as_str()));
    assert_eq!(parsed["path"].as_str(), Some(expected_path.as_str()));

    // Bare branch with `--home-project` also works without touching tmux
    let expected_path_2 = test.task_worktree_path(&proj, &branch2);
    let out2 = test
        .cli(&format!(
            "wormhole project create '{}' --home-project '{}'",
            branch2, proj
        ))
        .unwrap();
    assert_eq!(out2.trim(), expected_path_2);
    assert!(!test.tmux_window_exists(&test.task_store_key(&branch2, &proj)));
    assert_eq!(test.get_tmux_window_name(), proj);
}

#[test]
fn test_server_responds_while_task_worktree_is_being_removed() {
    // Make `git worktree remove` slow, as it is for a large worktree.
    let shim_dir = "/tmp/wh-test-slow-git-18931";
    let _ = std::fs::remove_dir_all(shim_dir);
    std::fs::create_dir_all(shim_dir).unwrap();
    let real_git = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real_git = String::from_utf8_lossy(&real_git.stdout).trim().to_string();
    let shim = format!("{}/git", shim_dir);
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\n[ \"$1 $2\" = \"worktree remove\" ] && sleep 3\nexec {} \"$@\"\n",
            real_git
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", shim_dir, std::env::var("PATH").unwrap());

    let test = harness::WormholeTest::new_with_env(18931, &[("PATH", &path)]);

    let proj = format!("{}slow-remove", harness::TEST_PREFIX);
    let dir = format!("/tmp/{}", proj);
    let branch = format!("{}slow-remove-task", harness::TEST_PREFIX);
    init_git_repo(&dir);
    test.create_project(&dir, &proj);
    test.create_task(&branch, &proj);

    test.http_post(&format!(
        "/project/close/{}?remove=true",
        test.task_store_key(&branch, &proj)
    ))
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));

    let start = std::time::Instant::now();
    test.http_get("/project/list").unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "/project/list took {:?} while a worktree was being removed",
        elapsed
    );
}

fn write_hs_shim(shim_dir: &str, log_path: &str, sleep_secs: u64) -> String {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_dir_all(shim_dir);
    std::fs::create_dir_all(shim_dir).unwrap();
    let shim = format!("{}/hs", shim_dir);
    let sleep_line = if sleep_secs > 0 {
        format!("sleep {}\n", sleep_secs)
    } else {
        String::new()
    };
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{}printf 'Alacritty\\n'\n",
            log_path, sleep_line
        ),
    )
    .unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:{}", shim_dir, std::env::var("PATH").unwrap())
}

#[test]
fn test_switch_with_explicit_land_in_does_not_query_hammerspoon() {
    let shim_dir = "/tmp/wh-test-hs-18932";
    let log_path = "/tmp/wh-test-hs-18932/hs.log";
    let path = write_hs_shim(shim_dir, log_path, 0);

    let test = harness::WormholeTest::new_with_env(18932, &[("PATH", &path)]);

    let proj1 = format!("{}hs-skip-1", harness::TEST_PREFIX);
    let proj2 = format!("{}hs-skip-2", harness::TEST_PREFIX);
    let dir1 = format!("/tmp/{}", proj1);
    let dir2 = format!("/tmp/{}", proj2);
    init_git_repo(&dir1);
    init_git_repo(&dir2);
    test.create_project(&dir1, &proj1);
    test.create_project(&dir2, &proj2);

    // Clear any hs invocations from setup, then switch with explicit land-in=terminal.
    let _ = std::fs::remove_file(log_path);
    test.http_get(&format!(
        "/project/switch/{}?land-in=terminal&sync=true",
        proj1
    ))
    .unwrap();

    let logged = std::fs::read_to_string(log_path).unwrap_or_default();
    assert!(
        logged.trim().is_empty(),
        "expected no hammerspoon calls when land-in is explicit (and editor=none), got:\n{}",
        logged
    );
}

#[test]
fn test_switch_queries_frontmost_application_without_blocking_server() {
    let shim_dir = "/tmp/wh-test-hs-18933";
    let log_path = "/tmp/wh-test-hs-18933/hs.log";
    let path = write_hs_shim(shim_dir, log_path, 2);

    let test = harness::WormholeTest::new_with_env(18933, &[("PATH", &path)]);

    let proj1 = format!("{}hs-slow-1", harness::TEST_PREFIX);
    let proj2 = format!("{}hs-slow-2", harness::TEST_PREFIX);
    let dir1 = format!("/tmp/{}", proj1);
    let dir2 = format!("/tmp/{}", proj2);
    init_git_repo(&dir1);
    init_git_repo(&dir2);
    test.create_project(&dir1, &proj1);
    test.create_project(&dir2, &proj2);

    let _ = std::fs::remove_file(log_path);

    // Switch without land-in to an already-open project so wormhole queries Hammerspoon.
    test.http_get(&format!("/project/switch/{}", proj1))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(400));

    let start = std::time::Instant::now();
    test.http_get("/project/list").unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "/project/list took {:?} while hammerspoon was running",
        elapsed
    );

    let logged = std::fs::read_to_string(log_path).unwrap_or_default();
    assert!(
        logged.contains("frontmostApplication"),
        "expected current_application() to use hs.application.frontmostApplication(), got:\n{}",
        logged
    );
    assert!(
        !logged.contains("focusedWindow"),
        "current_application() must not use hs.window.focusedWindow(), got:\n{}",
        logged
    );
}
