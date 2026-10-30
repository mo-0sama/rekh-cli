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

fn init_repo(root: &Path) {
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Test User"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
}

fn commit_all(root: &Path, msg: &str) {
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", msg]);
}

fn search(root: &Path, extra: &[&str]) -> (bool, String, String) {
    let mut args = vec![
        "--root",
        root.to_str().unwrap(),
        "--json",
        "search",
        "frobnicate",
    ];
    args.extend_from_slice(extra);
    let out = Command::new(scout_bin())
        .args(&args)
        .env("SCOUT_STORE", root.join(".scout"))
        .output()
        .expect("scout search");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn setup() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_repo(root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/old.rs"),
        "pub fn frobnicate_old() -> i32 {\n    1\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/stable.rs"),
        "pub fn frobnicate_stable() -> i32 {\n    2\n}\n",
    )
    .unwrap();
    commit_all(root, "initial");
    // second commit touches only recent.rs
    fs::write(
        root.join("src/recent.rs"),
        "pub fn frobnicate_recent() -> i32 {\n    3\n}\n",
    )
    .unwrap();
    commit_all(root, "add recent");
    let idx = Command::new(scout_bin())
        .args(["--root", root.to_str().unwrap(), "index"])
        .env("SCOUT_STORE", root.join(".scout"))
        .output()
        .unwrap();
    assert!(idx.status.success());
    dir
}

#[test]
fn test_search_changed_filters_to_uncommitted_files() {
    let dir = setup();
    let root = dir.path();

    // Unstaged modification (` M`) is the case the porcelain parser used to corrupt.
    fs::write(
        root.join("src/old.rs"),
        "pub fn frobnicate_old() -> i32 {\n    100\n}\n",
    )
    .unwrap();
    // Untracked file (`??`).
    fs::write(
        root.join("src/fresh.rs"),
        "pub fn frobnicate_fresh() -> i32 {\n    4\n}\n",
    )
    .unwrap();
    Command::new(scout_bin())
        .args(["--root", root.to_str().unwrap(), "index"])
        .env("SCOUT_STORE", root.join(".scout"))
        .output()
        .unwrap();

    let (ok, stdout, stderr) = search(root, &["--changed"]);
    assert!(ok, "stderr: {stderr}");
    assert!(stdout.contains("old.rs"), "modified file missing: {stdout}");
    assert!(
        stdout.contains("fresh.rs"),
        "untracked file missing: {stdout}"
    );
    assert!(
        !stdout.contains("stable.rs"),
        "unchanged file leaked: {stdout}"
    );
    assert!(
        !stdout.contains("recent.rs"),
        "committed file leaked: {stdout}"
    );
}

#[test]
fn test_search_since_rev_filters_to_files_changed_since() {
    let dir = setup();
    let root = dir.path();

    let (ok, stdout, stderr) = search(root, &["--since", "HEAD~1"]);
    assert!(ok, "stderr: {stderr}");
    assert!(
        stdout.contains("recent.rs"),
        "file changed since rev missing: {stdout}"
    );
    assert!(
        !stdout.contains("old.rs"),
        "file untouched since rev leaked: {stdout}"
    );
    assert!(
        !stdout.contains("stable.rs"),
        "file untouched since rev leaked: {stdout}"
    );
}

#[test]
fn test_search_changed_errors_outside_git_repo() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.rs"), "pub fn frobnicate() {}\n").unwrap();

    let (ok, _stdout, stderr) = search(root, &["--changed"]);
    assert!(!ok, "expected failure outside a git repo");
    assert!(
        stderr.contains("not a git repository"),
        "unclear error: {stderr}"
    );
}

#[test]
fn test_search_since_bad_rev_is_a_clear_error() {
    let dir = setup();
    let (ok, _stdout, stderr) = search(dir.path(), &["--since", "no-such-rev"]);
    assert!(!ok);
    assert!(
        stderr.contains("no-such-rev"),
        "error should name the rev: {stderr}"
    );
}
