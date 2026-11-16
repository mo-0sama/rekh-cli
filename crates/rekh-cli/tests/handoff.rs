use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::tempdir;

fn rekh_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rekh")
}

#[test]
fn test_cli_handoff_worktree_and_last() {
    let tmp = tempdir().unwrap();
    let main_repo = tmp.path().join("main_repo");
    fs::create_dir_all(&main_repo).unwrap();

    // 1. Initialize git repo in main_repo
    Command::new("git")
        .args(["init"])
        .current_dir(&main_repo)
        .output()
        .expect("git init failed");
    Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(&main_repo)
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(&main_repo)
        .output()
        .unwrap();

    let file_path = main_repo.join("lib.rs");
    fs::write(&file_path, "pub fn add(a: i32, b: i32) -> i32 { a + b }\n").unwrap();
    Command::new("git")
        .args(["add", "."])
        .current_dir(&main_repo)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "initial"])
        .current_dir(&main_repo)
        .output()
        .unwrap();

    // 2. Add a linked git worktree
    let worktree_dir = tmp.path().join("worktree_1");
    let wt_out = Command::new("git")
        .args(["worktree", "add", worktree_dir.to_str().unwrap()])
        .current_dir(&main_repo)
        .output()
        .unwrap();
    assert!(wt_out.status.success());

    // 3. Test: --last with no handoff exits 0 with empty stdout
    let no_handoff_out = Command::new(rekh_bin())
        .args(["handoff", "--session", "test-worktree-session", "--last"])
        .current_dir(&main_repo)
        .output()
        .expect("failed to run rekh");
    assert!(no_handoff_out.status.success());
    assert!(String::from_utf8_lossy(&no_handoff_out.stdout)
        .trim()
        .is_empty());

    // Also with --json
    let no_handoff_json = Command::new(rekh_bin())
        .args([
            "handoff",
            "--session",
            "test-worktree-session",
            "--last",
            "--json",
        ])
        .current_dir(&main_repo)
        .output()
        .expect("failed to run rekh");
    assert!(no_handoff_json.status.success());
    let parsed_json: serde_json::Value =
        serde_json::from_slice(&no_handoff_json.stdout).expect("valid json");
    assert_eq!(parsed_json["found"], false);

    // 4. Create handoff in the linked worktree
    let transcript = r#"{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}
{"type":"tool_result","is_error":true,"content":"error: test failed in worktree"}
I will retry in next attempt.
"#;
    let mut child = Command::new(rekh_bin())
        .args([
            "handoff",
            "--session",
            "test-worktree-session",
            "--goal",
            "Fix test in worktree",
            "--transcript",
            "-",
        ])
        .current_dir(&worktree_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn rekh handoff");

    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(transcript.as_bytes())
        .unwrap();
    let create_out = child.wait_with_output().unwrap();
    assert!(
        create_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&create_out.stderr)
    );
    let create_stdout = String::from_utf8_lossy(&create_out.stdout);
    assert!(create_stdout.contains("Fix test in worktree"));

    // 5. Read it back with --last from the MAIN checkout
    let read_main_out = Command::new(rekh_bin())
        .args(["handoff", "--session", "test-worktree-session", "--last"])
        .current_dir(&main_repo)
        .output()
        .expect("failed to read from main");
    assert!(read_main_out.status.success());
    let read_stdout = String::from_utf8_lossy(&read_main_out.stdout);
    assert!(read_stdout.contains("Fix test in worktree"));
    assert!(read_stdout.contains("test failed in worktree"));

    // 6. Read it back with --last --json from MAIN checkout
    let read_json_out = Command::new(rekh_bin())
        .args([
            "handoff",
            "--session",
            "test-worktree-session",
            "--last",
            "--json",
        ])
        .current_dir(&main_repo)
        .output()
        .expect("failed to read json from main");
    assert!(read_json_out.status.success());
    let json_val: serde_json::Value = serde_json::from_slice(&read_json_out.stdout).unwrap();
    assert_eq!(json_val["found"], true);
    assert!(json_val["markdown"]
        .as_str()
        .unwrap()
        .contains("Fix test in worktree"));
    assert!(json_val["tokens"].as_u64().unwrap() > 0);
}

#[test]
fn test_cli_handoff_json_fields_and_compact() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // 1. Create a handoff with --json: verify single-line by default
    let create_out = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "handoff",
            "--session",
            "test-sess-compact",
            "--goal",
            "Test goal for compact handoff",
        ])
        .output()
        .expect("failed to run handoff");
    assert!(create_out.status.success());
    let stdout = String::from_utf8(create_out.stdout).unwrap();
    assert_eq!(
        stdout.trim().lines().count(),
        1,
        "expected single-line JSON by default, got:\n{}",
        stdout
    );

    // 2. Read back with --json-fields markdown,found
    let read_out = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "--json-fields",
            "markdown,found",
            "handoff",
            "--session",
            "test-sess-compact",
            "--last",
        ])
        .output()
        .expect("failed to run handoff --last");
    assert!(read_out.status.success());
    let stdout = String::from_utf8(read_out.stdout).unwrap();
    assert_eq!(
        stdout.trim().lines().count(),
        1,
        "expected single-line JSON by default, got:\n{}",
        stdout
    );
    let val: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let map = val.as_object().unwrap();
    assert_eq!(
        map.len(),
        2,
        "expected exactly 2 fields in filtered JSON, got: {:?}",
        map
    );
    assert!(map.contains_key("markdown"));
    assert!(map.contains_key("found"));
    assert!(!map.contains_key("tokens"));
    assert!(!map.contains_key("raw_tokens"));
    assert!(!map.contains_key("transcript_handle"));
}
