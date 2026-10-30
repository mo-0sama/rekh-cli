use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit(root: &Path, msg: &str) {
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", msg]);
}

fn scout(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(scout_bin())
        .args(["--root", root.to_str().unwrap()])
        .args(args)
        .env("SCOUT_STORE", root.join(".scout"))
        .output()
        .expect("scout")
}

fn lib_rs(alpha: &str, beta: &str) -> String {
    format!(
        "pub fn alpha() -> i32 {{\n    {alpha}\n}}\n\npub fn beta() -> i32 {{\n    {beta}\n}}\n"
    )
}

/// alpha is touched by 3 commits (create + 2 edits), beta by 2 (create + 1 edit).
fn setup() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Test User"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(root.join("src")).unwrap();
    let f = root.join("src/lib.rs");

    fs::write(&f, lib_rs("1", "10")).unwrap();
    commit(root, "create alpha and beta");
    fs::write(&f, lib_rs("2", "10")).unwrap();
    commit(root, "alpha: bump to two");
    fs::write(&f, lib_rs("3", "10")).unwrap();
    commit(root, "alpha: bump to three");
    fs::write(&f, lib_rs("3", "20")).unwrap();
    commit(root, "beta: bump to twenty");

    assert!(scout(root, &["index"]).status.success());
    dir
}

#[test]
fn test_history_lists_only_commits_touching_the_symbol() {
    let dir = setup();
    let out = scout(dir.path(), &["--json", "history", "alpha"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let subjects: Vec<&str> = report["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["subject"].as_str().unwrap())
        .collect();

    assert_eq!(
        subjects,
        [
            "alpha: bump to three",
            "alpha: bump to two",
            "create alpha and beta"
        ],
        "newest first, and the beta-only commit must not appear"
    );
    assert!(report["entries"][0]["hunk"]
        .as_str()
        .unwrap()
        .contains("@@"));
    assert_eq!(report["path"], "src/lib.rs");
}

#[test]
fn test_history_of_other_symbol_excludes_alpha_commits() {
    let dir = setup();
    let out = scout(dir.path(), &["--json", "history", "beta"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let subjects: Vec<&str> = report["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["subject"].as_str().unwrap())
        .collect();
    assert_eq!(subjects, ["beta: bump to twenty", "create alpha and beta"]);
}

#[test]
fn test_history_file_line_resolves_to_enclosing_symbol_and_honors_max_commits() {
    let dir = setup();
    // line 2 is inside alpha's body
    let out = scout(
        dir.path(),
        &["--json", "history", "src/lib.rs:2", "--max-commits", "2"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["entries"].as_array().unwrap().len(), 2);
    assert_eq!(report["line_start"], 1);
    assert_eq!(report["line_end"], 3);
}

#[test]
fn test_history_text_output_is_a_budgeted_brief() {
    let dir = setup();
    let out = scout(dir.path(), &["history", "alpha", "--budget", "400"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("alpha: bump to three"), "{text}");
}

#[test]
fn test_history_unknown_symbol_errors_clearly() {
    let dir = setup();
    let out = scout(dir.path(), &["history", "does_not_exist"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not found"));
}
