use scout_read::changes::{changes, ChangesOptions};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn cargo_lock(serde: &str, extra: &str) -> String {
    format!(
        "version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"serde\",\n]\n\n[[package]]\nname = \"serde\"\nversion = \"{serde}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n{extra}"
    )
}

const HEAVY: &str = "pub fn heavy(input: &str) -> usize {\n    let trimmed = input.trim();\n    let count = trimmed.split(',').count();\n    count * 2\n}\n";

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    git(r, &["init", "-q"]);
    git(r, &["config", "user.name", "T"]);
    git(r, &["config", "user.email", "t@e.x"]);
    git(r, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(r.join("crates/core/src")).unwrap();
    fs::create_dir_all(r.join("vendor")).unwrap();
    fs::write(
        r.join("crates/core/src/a.rs"),
        "pub fn alpha(x: i32) -> i32 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n\npub fn beta() -> i32 {\n    40\n}\n",
    )
    .unwrap();
    fs::write(
        r.join("crates/core/src/fmt.rs"),
        "pub fn tidy(a: i32, b: i32) -> i32 { a + b }\n",
    )
    .unwrap();
    fs::write(r.join("crates/core/src/mover.rs"), HEAVY).unwrap();
    fs::write(
        r.join("Cargo.lock"),
        cargo_lock(
            "1.0.190",
            "[[package]]\nname = \"oldpkg\"\nversion = \"0.1.0\"\nsource = \"registry+x\"\n",
        ),
    )
    .unwrap();
    fs::write(r.join("vendor/lib.js"), "var a = 1;\n".repeat(50)).unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-q", "-m", "base"]);

    // Working tree edits.
    fs::write(
        r.join("crates/core/src/a.rs"),
        "pub fn alpha(x: i64) -> i64 {\n    let y = x + 1;\n    let z = y * 2;\n    z - 3\n}\n\npub fn beta() -> i32 {\n    40\n}\n",
    )
    .unwrap();
    fs::write(
        r.join("crates/core/src/fmt.rs"),
        "pub fn tidy(\n    a: i32,\n    b: i32,\n) -> i32 {\n    a + b\n}\n"
            .replace("b: i32,\n)", "b: i32\n)"),
    )
    .unwrap();
    fs::remove_file(r.join("crates/core/src/mover.rs")).unwrap();
    fs::write(r.join("crates/core/src/moved_here.rs"), HEAVY).unwrap();
    git(r, &["add", "crates/core/src/moved_here.rs"]);
    fs::write(
        r.join("Cargo.lock"),
        cargo_lock(
            "1.0.193",
            "[[package]]\nname = \"tokio\"\nversion = \"1.40.0\"\nsource = \"registry+x\"\n",
        ),
    )
    .unwrap();
    fs::write(r.join("vendor/lib.js"), "var b = 2;\n".repeat(80)).unwrap();
    fs::write(
        r.join("crates/core/src/new.rs"),
        "pub fn brand_new() -> u8 {\n    1\n}\n",
    )
    .unwrap();
    dir
}

fn run(root: &Path, budget: usize) -> scout_read::changes::Changes {
    changes(root, None, &ChangesOptions { rev: None, budget }).unwrap()
}

#[test]
fn lockfile_churn_becomes_a_version_list() {
    let d = setup();
    let c = run(d.path(), 2000);
    assert!(c.text.contains("serde 1.0.190 → 1.0.193"), "{}", c.text);
    assert!(c.text.contains("+ tokio 1.40.0"), "{}", c.text);
    assert!(c.text.contains("- oldpkg 0.1.0"), "{}", c.text);
    assert!(
        !c.text.contains("checksum"),
        "raw lockfile lines leaked:\n{}",
        c.text
    );
}

#[test]
fn generated_vendored_files_collapse_to_one_line() {
    let d = setup();
    let c = run(d.path(), 2000);
    assert!(
        c.text.contains("generated/vendored (hidden): 1 files"),
        "{}",
        c.text
    );
    assert!(!c.text.contains("var b = 2"), "{}", c.text);
}

#[test]
fn reformatted_files_are_named_not_diffed() {
    let d = setup();
    let c = run(d.path(), 2000);
    assert!(
        c.text
            .contains("formatting only (1): crates/core/src/fmt.rs"),
        "{}",
        c.text
    );
    assert!(
        !c.text.contains("tidy"),
        "formatting-only symbols must not be listed:\n{}",
        c.text
    );
}

#[test]
fn moved_symbols_are_not_reported_as_delete_plus_add() {
    let d = setup();
    let c = run(d.path(), 2000);
    assert!(
        c.text
            .contains("heavy: crates/core/src/mover.rs → crates/core/src/moved_here.rs"),
        "{}",
        c.text
    );
    let removed_section = c.text.split("removed:").nth(1).unwrap_or("");
    assert!(!removed_section.contains("heavy"), "{}", c.text);
}

#[test]
fn signature_changes_rank_as_risky_and_untracked_files_are_included() {
    let d = setup();
    let c = run(d.path(), 2000);
    assert!(
        c.text.contains(
            "risky (modified):\n  crates/core/src/a.rs:1 alpha (function) signature changed"
        ),
        "{}",
        c.text
    );
    assert!(
        c.text.contains("brand_new"),
        "untracked file missing:\n{}",
        c.text
    );
}

#[test]
fn commit_draft_has_type_scope_and_names() {
    let d = setup();
    let c = run(d.path(), 2000);
    assert!(
        c.text.contains("draft: feat(core): add brand_new"),
        "{}",
        c.text
    );
}

#[test]
fn output_is_smaller_than_the_plain_diff_and_respects_the_budget() {
    let d = setup();
    // Bulk up the lockfile so the plain diff is large.
    let extra: String = (0..400)
        .map(|i| format!("[[package]]\nname = \"dep{i}\"\nversion = \"1.{i}.0\"\nsource = \"registry+x\"\nchecksum = \"deadbeef{i}\"\n\n"))
        .collect();
    fs::write(d.path().join("Cargo.lock"), cargo_lock("1.0.193", &extra)).unwrap();
    let c = run(d.path(), 220);
    assert!(c.tokens <= 260, "{} tokens\n{}", c.tokens, c.text);
    assert!(
        c.tokens * 5 < c.raw_tokens,
        "{} vs plain {}",
        c.tokens,
        c.raw_tokens
    );
    assert!(
        c.text.contains("… +"),
        "truncation marker missing:\n{}",
        c.text
    );
    assert!(
        c.text.contains("draft:"),
        "draft must survive truncation:\n{}",
        c.text
    );
}

#[test]
fn revisions_are_validated_and_clean_trees_are_quiet() {
    let d = setup();
    assert!(changes(
        d.path(),
        None,
        &ChangesOptions {
            rev: Some("--output=/tmp/x"),
            budget: 500
        }
    )
    .is_err());
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-q", "-m", "all"]);
    let c = run(d.path(), 500);
    assert_eq!(c.files, 0, "{}", c.text);
}
