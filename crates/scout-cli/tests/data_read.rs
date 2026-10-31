use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::tempdir;

fn scout(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scout"));
    c.args(["--root", root.to_str().unwrap()])
        .env("SCOUT_STORE", root.join(".scout"));
    c
}

fn with_stdin(mut cmd: Command, input: &str) -> std::process::Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn rows_json(n: usize) -> String {
    let rows: Vec<String> = (0..n)
        .map(|i| {
            format!(
                "{{\"id\":{i},\"name\":\"user{i}\",\"status\":\"{}\"}}",
                if i == 77 { "FAILED" } else { "ok" }
            )
        })
        .collect();
    format!("[{}]", rows.join(","))
}

#[test]
fn data_command_encodes_stdin_within_budget() {
    let d = tempdir().unwrap();
    let mut c = scout(d.path());
    c.args(["data", "--budget", "300"]);
    let out = with_stdin(c, &rows_json(1000));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("FAILED"), "{text}");
    assert!(text.contains("rows omitted"), "{text}");
    assert!(text.contains("[full input: h:"), "{text}");
}

#[test]
fn data_shape_and_query() {
    let d = tempdir().unwrap();
    let mut c = scout(d.path());
    c.args(["data", "--shape"]);
    let out = with_stdin(c, &rows_json(100));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("root: array [100]") && text.contains("status: string"),
        "{text}"
    );

    let mut c = scout(d.path());
    c.args([
        "data",
        "-q",
        ".[] | select(.status == \"FAILED\") | .name",
        "--encoding",
        "json",
    ]);
    let out = with_stdin(c, &rows_json(100));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).lines().next().unwrap(),
        "\"user77\""
    );
}

#[test]
fn data_falls_back_to_text_for_non_data() {
    let d = tempdir().unwrap();
    let mut c = scout(d.path());
    c.args(["data"]);
    let out = with_stdin(c, "just some prose here, nothing structured.\n");
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("falling back"));
}

#[test]
fn run_encodes_a_minified_json_blob_instead_of_dropping_it() {
    let d = tempdir().unwrap();
    fs::write(d.path().join("blob.json"), rows_json(2000)).unwrap();
    let out = scout(d.path())
        .args([
            "run",
            "--budget",
            "400",
            "--",
            "cat",
            d.path().join("blob.json").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("0 of 1 lines"), "{text}");
    assert!(text.contains("FAILED") || text.contains("user0"), "{text}");
    assert!(text.contains("rows omitted"), "{text}");
}

#[test]
fn pack_routes_structured_input_to_the_data_engine() {
    let d = tempdir().unwrap();
    let mut c = scout(d.path());
    c.args(["pack", "--budget", "300"]);
    let out = with_stdin(c, &rows_json(1500));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("rows omitted"), "{text}");
}

#[test]
fn read_picks_a_view_per_file_type_and_dedups_in_session() {
    let d = tempdir().unwrap();
    fs::write(d.path().join("data.json"), rows_json(500)).unwrap();
    fs::write(d.path().join("lib.rs"), "pub fn a() {}\n").unwrap();

    let out = scout(d.path())
        .args(["read", "data.json", "--budget", "250", "--session", "s1"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let first = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        first.contains("# shape") && first.contains("FAILED"),
        "{first}"
    );

    let again = scout(d.path())
        .args(["read", "data.json", "--budget", "250", "--session", "s1"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&again.stdout).contains("unchanged since turn"),
        "{}",
        String::from_utf8_lossy(&again.stdout)
    );

    let code = scout(d.path())
        .args(["--json", "read", "lib.rs"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&code.stdout).unwrap();
    assert_eq!(v["kind"], "code");

    let outside = scout(d.path())
        .args(["read", "/etc/hosts"])
        .output()
        .unwrap();
    assert!(!outside.status.success());
    assert!(String::from_utf8_lossy(&outside.stderr).contains("outside the workspace"));
}

#[test]
fn changes_command_runs_on_a_repo_and_rejects_option_like_revs() {
    let d = tempdir().unwrap();
    let run_git = |args: &[&str]| {
        let o = Command::new("git")
            .args(args)
            .current_dir(d.path())
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    };
    run_git(&["init", "-q"]);
    run_git(&["config", "user.name", "T"]);
    run_git(&["config", "user.email", "t@e.x"]);
    run_git(&["config", "commit.gpgsign", "false"]);
    fs::write(d.path().join("a.rs"), "pub fn alpha() -> i32 {\n    1\n}\n").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "init"]);
    fs::write(d.path().join("a.rs"), "pub fn alpha() -> i32 {\n    2\n}\n").unwrap();
    fs::write(d.path().join("b.rs"), "pub fn beta() {}\n").unwrap();

    let out = scout(d.path()).args(["changes"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("changes vs HEAD: 2 files"), "{text}");
    assert!(text.contains("b.rs:1 beta (function)"), "{text}");
    assert!(text.contains("draft:"), "{text}");

    let bad = scout(d.path())
        .args(["changes", "--since", "--output=/tmp/x"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
}

#[test]
fn json_output_is_compact_unless_pretty() {
    let d = tempdir().unwrap();
    fs::write(
        d.path().join("lib.rs"),
        "pub fn alpha() -> i32 {\n    1\n}\n",
    )
    .unwrap();
    let compact = scout(d.path())
        .args(["--json", "read", "lib.rs"])
        .output()
        .unwrap();
    let pretty = scout(d.path())
        .args(["--json", "--pretty", "read", "lib.rs"])
        .output()
        .unwrap();
    let (c, p) = (
        String::from_utf8_lossy(&compact.stdout).to_string(),
        String::from_utf8_lossy(&pretty.stdout).to_string(),
    );
    assert_eq!(c.trim().lines().count(), 1, "{c}");
    assert!(p.trim().lines().count() > 3, "{p}");
    let (cv, pv): (serde_json::Value, serde_json::Value) = (
        serde_json::from_str(&c).unwrap(),
        serde_json::from_str(&p).unwrap(),
    );
    assert_eq!(cv, pv);
    assert!(scout_pack::tokens::count(&c) < scout_pack::tokens::count(&p));
}
