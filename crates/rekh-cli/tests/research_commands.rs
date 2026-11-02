//! End-to-end CLI coverage for the six research commands: `brief --cache-lock`,
//! `map --clusters`, `mutate --diff`, `localize`, `audit-work` and `dep-inspect`, plus the
//! green-run ledger that `rekh test` feeds to `audit-work`. Each runs the real binary against a
//! temp fixture repository.

use std::path::Path;
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_rekh")
}

fn run_env(root: &Path, args: &[&str], env: &[(&str, &Path)]) -> Output {
    let mut c = Command::new(bin());
    c.args(args)
        .arg("--root")
        .arg(root)
        .current_dir(root)
        .env("NO_COLOR", "1")
        // Keep fixture builds out of the workspace target dir lock.
        .env("CARGO_TARGET_DIR", root.join("target"));
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().expect("spawn rekh")
}

fn run(root: &Path, args: &[&str]) -> Output {
    run_env(root, args, &[])
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn all(o: &Output) -> String {
    format!("{}{}", text(o), String::from_utf8_lossy(&o.stderr))
}

fn git(root: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap()
        .status;
    assert!(st.success(), "git {args:?}");
}

const LIB: &str = "pub fn gate(x: i32) -> bool {\n    x > 5\n}\n\npub fn double(x: i32) -> i32 {\n    x * 2\n}\n\npub fn classify(x: i32) -> &'static str {\n    if gate(x) {\n        \"big\"\n    } else {\n        \"small\"\n    }\n}\n";
const TESTS: &str = "use fx::*;\n\n#[test]\nfn gate_works() {\n    assert!(gate(6));\n    assert!(!gate(1));\n}\n\n#[test]\nfn double_works() {\n    assert_eq!(double(2), 4);\n}\n\n#[test]\nfn classify_works() {\n    assert_eq!(classify(9), \"big\");\n}\n";

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::create_dir_all(r.join("tests")).unwrap();
    std::fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(r.join(".gitignore"), "target\n.scout\n.rekh\nCargo.lock\n").unwrap();
    std::fs::write(r.join("src/lib.rs"), LIB).unwrap();
    std::fs::write(r.join("tests/basic.rs"), TESTS).unwrap();
    git(r, &["init", "-q"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "init"]);
    dir
}

fn tokens(s: &str) -> usize {
    scout_pack::tokens::count(s)
}

#[test]
fn map_clusters_renders_within_budget_and_validates_confidence() {
    let dir = fixture();
    let o = run(dir.path(), &["map", "--clusters", "--budget", "300"]);
    assert!(o.status.success(), "{}", all(&o));
    let t = text(&o);
    assert!(t.contains("Architectural clusters"), "{t}");
    assert!(t.contains("gate") && t.contains("src/lib.rs"), "{t}");
    assert!(tokens(&t) <= 300, "{} tokens", tokens(&t));

    let o = run(
        dir.path(),
        &["map", "--clusters", "--min-confidence", "0.99", "--json"],
    );
    assert!(o.status.success(), "{}", all(&o));
    let v: serde_json::Value = serde_json::from_str(&text(&o)).unwrap();
    assert_eq!(v["edges_kept"], 0, "{v}");
    assert!(v["edges_total"].as_u64().unwrap() >= 1);

    let o = run(dir.path(), &["map", "--clusters", "--min-confidence", "2"]);
    assert!(!o.status.success());
}

#[test]
fn map_clusters_json_respects_tiny_budget() {
    let dir = fixture();
    let o = run(
        dir.path(),
        &["map", "--clusters", "--json", "--budget", "40"],
    );
    assert!(o.status.success(), "{}", all(&o));
    let v: serde_json::Value = serde_json::from_str(&text(&o)).unwrap();
    assert!(v["clusters"].as_array().unwrap().is_empty(), "{v}");
}

#[test]
fn audit_work_flags_cheats_and_honours_budget() {
    let dir = fixture();
    let r = dir.path();
    let clean = run(r, &["audit-work"]);
    assert!(clean.status.success(), "{}", all(&clean));
    assert!(text(&clean).contains("PASS"));

    std::fs::write(
        r.join("src/lib.rs"),
        format!("{LIB}\npub fn later() -> i32 {{\n    todo!()\n}}\n#[allow(dead_code)]\nfn quiet() {{}}\n"),
    )
    .unwrap();
    std::fs::write(
        r.join("tests/basic.rs"),
        TESTS.replace("    assert!(!gate(1));\n", "").replace(
            "#[test]\nfn double_works",
            "#[test]\n#[ignore]\nfn double_works",
        ),
    )
    .unwrap();
    let o = run(r, &["audit-work"]);
    assert_eq!(o.status.code(), Some(1), "{}", all(&o));
    let t = text(&o);
    assert!(t.contains("FAIL"), "{t}");
    assert!(t.contains("placeholder"), "{t}");
    assert!(t.contains("suppression"), "{t}");
    assert!(t.contains("assertions deleted"), "{t}");
    assert!(t.contains("skipped/ignored"), "{t}");

    let o = run(r, &["audit-work", "--budget", "60"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(tokens(&text(&o)) <= 60, "{}", text(&o));

    let o = run(r, &["audit-work", "--json", "--budget", "120"]);
    let v: serde_json::Value = serde_json::from_str(&text(&o)).unwrap();
    assert_eq!(v["gate_passed"], false);
    assert!(tokens(&text(&o)) <= 120 || v["report"]["violations"].as_array().unwrap().is_empty());
}

#[test]
fn test_command_records_green_run_that_audit_work_accepts_until_next_edit() {
    let dir = fixture();
    let r = dir.path();
    std::fs::write(
        r.join("src/lib.rs"),
        format!("{LIB}\npub fn extra() -> i32 {{\n    7\n}}\n"),
    )
    .unwrap();
    let stale = run(r, &["audit-work"]);
    assert_eq!(stale.status.code(), Some(1), "{}", all(&stale));
    assert!(
        text(&stale).contains("no green test run"),
        "{}",
        text(&stale)
    );

    let t = run(r, &["test", "--no-cache"]);
    assert!(t.status.success(), "{}", all(&t));
    let ok = run(r, &["audit-work", "--strict"]);
    assert!(ok.status.success(), "{}", all(&ok));
    assert!(text(&ok).contains("PASS"), "{}", text(&ok));

    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(
        r.join("src/lib.rs"),
        format!("{LIB}\npub fn extra() -> i32 {{\n    8\n}}\n"),
    )
    .unwrap();
    let again = run(r, &["audit-work"]);
    assert_eq!(again.status.code(), Some(1), "{}", all(&again));
    assert!(text(&again).contains("after the last green test run"));
}

#[test]
fn failing_test_run_does_not_record_green() {
    let dir = fixture();
    let r = dir.path();
    std::fs::write(r.join("src/lib.rs"), LIB.replace("x > 5", "x > 50")).unwrap();
    let t = run(r, &["test", "--no-cache"]);
    assert!(!t.status.success());
    let a = run(r, &["audit-work"]);
    assert_eq!(a.status.code(), Some(1), "{}", all(&a));
    assert!(text(&a).contains("no green test run"), "{}", text(&a));
}

#[test]
fn mutate_diff_reports_survivors_and_restores_tree() {
    let dir = fixture();
    let r = dir.path();
    // New boundary function whose only test sits far from the boundary.
    std::fs::write(
        r.join("src/lib.rs"),
        format!("{LIB}\npub fn within(x: i32) -> bool {{\n    x >= 10\n}}\n"),
    )
    .unwrap();
    std::fs::write(
        r.join("tests/basic.rs"),
        format!("{TESTS}\n#[test]\nfn within_works() {{\n    assert!(within(20));\n}}\n"),
    )
    .unwrap();
    git(r, &["add", "-N", "."]);
    let before = std::fs::read_to_string(r.join("src/lib.rs")).unwrap();
    let o = run(
        r,
        &["mutate", "--diff", "--max-mutants", "4", "--budget", "400"],
    );
    assert!(o.status.success(), "{}", all(&o));
    let t = text(&o);
    assert!(t.contains("Mutation score"), "{t}");
    assert!(
        t.contains("within"),
        "survivor should name the symbol:\n{t}"
    );
    assert!(tokens(&t) <= 400);
    assert_eq!(
        std::fs::read_to_string(r.join("src/lib.rs")).unwrap(),
        before
    );

    let j = run(r, &["mutate", "--diff", "--json", "--max-mutants", "2"]);
    assert!(j.status.success(), "{}", all(&j));
    let v: serde_json::Value = serde_json::from_str(&text(&j)).unwrap();
    assert!(v["report"]["total_evaluated"].as_u64().unwrap() <= 2, "{v}");
}

#[test]
fn mutate_requires_diff_flag() {
    let dir = fixture();
    let o = run(dir.path(), &["mutate"]);
    assert!(!o.status.success());
    assert!(all(&o).contains("--diff"), "{}", all(&o));
}

#[test]
fn localize_ranks_suspects_for_failing_test_and_restores_source() {
    let dir = fixture();
    let r = dir.path();
    let buggy = LIB.replace("x > 5", "x > 50");
    std::fs::write(r.join("src/lib.rs"), &buggy).unwrap();
    let o = run(r, &["localize", "--test", "gate_works", "--budget", "500"]);
    assert!(o.status.success(), "{}", all(&o));
    let t = text(&o);
    assert!(t.contains("Fault suspects"), "{t}");
    assert!(t.contains("src/lib.rs"), "{t}");
    assert!(tokens(&t) <= 500);
    assert_eq!(
        std::fs::read_to_string(r.join("src/lib.rs")).unwrap(),
        buggy
    );

    let o = run(
        r,
        &[
            "localize",
            "--test",
            "classify_works",
            "--also-test",
            "double_works",
            "--target",
            "src/lib.rs::classify",
            "--json",
        ],
    );
    assert!(o.status.success(), "{}", all(&o));
    let v: serde_json::Value = serde_json::from_str(&text(&o)).unwrap();
    assert_eq!(v["failing"], 1, "{v}");
    assert_eq!(v["passing"], 1, "{v}");
    assert!(!v["suspects"].as_array().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(r.join("src/lib.rs")).unwrap(),
        buggy
    );
}

#[test]
fn localize_rejects_passing_test_and_bad_target() {
    let dir = fixture();
    let o = run(
        dir.path(),
        &[
            "localize",
            "--test",
            "double_works",
            "--target",
            "src/lib.rs::double",
        ],
    );
    assert!(!o.status.success());
    assert!(all(&o).contains("No failing test run"), "{}", all(&o));
    let o = run(dir.path(), &["localize", "--test", "x", "--target", "nofn"]);
    assert!(!o.status.success());
    assert!(
        all(&o).contains("path/to/file.ext::function"),
        "{}",
        all(&o)
    );
}

fn dep_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    std::fs::write(
        r.join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"fx\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"widgets\"\nversion = \"2.0.1\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"absent\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
    )
    .unwrap();
    let cargo_home = r.join("cargo_home");
    let src = cargo_home.join("registry/src/index.crates.io-abc/widgets-2.0.1/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("lib.rs"),
        "/// Builds a widget.\npub fn make_widget(id: u32) -> Widget {\n    Widget { id: id + 2000 }\n}\n\npub struct Widget { pub id: u32 }\n",
    )
    .unwrap();
    (dir, cargo_home)
}

#[test]
fn dep_inspect_reads_locked_source_offline() {
    let (dir, home) = dep_fixture();
    let r = dir.path();
    let o = run_env(
        r,
        &["dep-inspect", "widgets::make_widget"],
        &[("CARGO_HOME", &home)],
    );
    assert!(o.status.success(), "{}", all(&o));
    let t = text(&o);
    assert!(t.contains("widgets@2.0.1"), "{t}");
    assert!(t.contains("pub fn make_widget(id: u32) -> Widget"), "{t}");
    assert!(t.contains("/// Builds a widget."), "{t}");
    assert!(t.contains("[h:"), "expand handle expected:\n{t}");
    assert!(!t.contains("[h:h:"), "{t}");

    let o = run_env(
        r,
        &[
            "dep-inspect",
            "widgets::make_widget",
            "--json",
            "--budget",
            "500",
        ],
        &[("CARGO_HOME", &home)],
    );
    let v: serde_json::Value = serde_json::from_str(&text(&o)).unwrap();
    assert_eq!(v["status"], "found");
    assert_eq!(v["locked_version"], "2.0.1");

    let o = run_env(r, &["dep-inspect", "absent"], &[("CARGO_HOME", &home)]);
    assert!(o.status.success(), "{}", all(&o));
    assert!(text(&o).contains("not in a local cache"), "{}", text(&o));

    let o = run_env(
        r,
        &["dep-inspect", "nonexistent_zz"],
        &[("CARGO_HOME", &home)],
    );
    assert!(!o.status.success());
    assert!(all(&o).contains("not found in any supported lockfile"));
    let o = run_env(
        r,
        &["dep-inspect", "widgets", "--ecosystem", "cobol"],
        &[("CARGO_HOME", &home)],
    );
    assert!(!o.status.success());
}

#[test]
fn dep_inspect_honours_tiny_budget() {
    let (dir, home) = dep_fixture();
    let o = run_env(
        dir.path(),
        &["dep-inspect", "widgets", "--budget", "30"],
        &[("CARGO_HOME", &home)],
    );
    assert!(o.status.success(), "{}", all(&o));
    assert!(tokens(&text(&o)) <= 30, "{}", text(&o));
}

#[test]
fn brief_cache_lock_locks_prefix_on_second_turn() {
    let dir = fixture();
    let r = dir.path();
    let none = run(r, &["brief", "explore gate", "--cache-lock"]);
    assert!(!none.status.success());
    assert!(all(&none).contains("--session"), "{}", all(&none));

    let args = [
        "brief",
        "explore gate",
        "--session",
        "cl1",
        "--cache-lock",
        "--budget",
        "1500",
    ];
    let first = run(r, &args);
    assert!(first.status.success(), "{}", all(&first));
    let t1 = text(&first);
    assert!(t1.contains("cache-lock: rebuilt"), "{t1}");
    assert!(t1.contains("SCOUT_CACHE_BOUNDARY"), "{t1}");
    assert!(tokens(&t1) <= 1500);

    let second = run(r, &args);
    assert!(second.status.success(), "{}", all(&second));
    let t2 = text(&second);
    assert!(t2.contains("cache-lock: locked"), "{t2}");
    assert!(t2.contains("Turn 2 Delta Ledger"), "{t2}");
    assert!(tokens(&t2) <= 1500);

    let j = run(
        r,
        &[
            "brief",
            "explore gate",
            "--session",
            "cl1",
            "--cache-lock",
            "--json",
        ],
    );
    let v: serde_json::Value = serde_json::from_str(&text(&j)).unwrap();
    assert!(v["decision"]["used_locked_prefix"].is_boolean(), "{v}");
    assert_eq!(v["turn"], 3);
}
