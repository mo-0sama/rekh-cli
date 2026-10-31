use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn scout(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scout"));
    c.args(["--root", root.to_str().unwrap()])
        .env("SCOUT_STORE", root.join(".scout"));
    c
}

#[test]
fn test_data_diff_2000_rows_three_changes() {
    let d = tempdir().unwrap();
    let root = d.path();

    // 2,000-row JSON where three fields changed
    let rows_a: Vec<String> = (0..2000)
        .map(|i| {
            let status = if i == 10 { "ok" } else { "active" };
            let role = if i == 500 { "viewer" } else { "user" };
            let count = if i == 1500 { 42 } else { 0 };
            format!(r#"{{"id":{i},"status":"{status}","role":"{role}","count":{count}}}"#)
        })
        .collect();
    let json_a = format!(r#"{{"users":[{}]}}"#, rows_a.join(","));

    let rows_b: Vec<String> = (0..2000)
        .map(|i| {
            let status = if i == 10 { "FAILED" } else { "active" };
            let role = if i == 500 { "admin" } else { "user" };
            let count = if i == 1500 { 99 } else { 0 };
            format!(r#"{{"id":{i},"status":"{status}","role":"{role}","count":{count}}}"#)
        })
        .collect();
    let json_b = format!(r#"{{"users":[{}]}}"#, rows_b.join(","));

    fs::write(root.join("a.json"), &json_a).unwrap();
    fs::write(root.join("b.json"), &json_b).unwrap();

    // 1. Test `scout data diff a.json b.json`
    let mut cmd = scout(root);
    cmd.args(["data", "diff", "a.json", "b.json"]);
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    // Assert: output names exactly those three paths
    assert!(stdout.contains(".users[id=10].status"));
    assert!(stdout.contains(".users[id=500].role"));
    assert!(stdout.contains(".users[id=1500].count"));

    // Check token count is under 150 tokens
    let tokens = scout_pack::tokens::count(&stdout);
    assert!(tokens < 150, "token count {tokens} must be < 150");

    // 2. Test `scout data a.json --diff-with b.json`
    let mut cmd2 = scout(root);
    cmd2.args(["data", "a.json", "--diff-with", "b.json"]);
    let out2 = cmd2.output().unwrap();
    assert!(
        out2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(stdout2.contains(".users[id=10].status"));
    assert!(stdout2.contains(".users[id=500].role"));
    assert!(stdout2.contains(".users[id=1500].count"));
}

#[test]
fn test_data_diff_toml_and_yaml() {
    let d = tempdir().unwrap();
    let root = d.path();

    let toml_a = r#"
[server]
port = 8080
debug = false
"#;
    let toml_b = r#"
[server]
port = 9000
debug = true
"#;
    fs::write(root.join("a.toml"), toml_a).unwrap();
    fs::write(root.join("b.toml"), toml_b).unwrap();

    let mut cmd = scout(root);
    cmd.args(["data", "diff", "a.toml", "b.toml"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(".server.port"));
    assert!(stdout.contains(".server.debug"));

    let yaml_a = r#"
app:
  name: demo
  replicas: 1
"#;
    let yaml_b = r#"
app:
  name: demo
  replicas: 3
"#;
    fs::write(root.join("a.yaml"), yaml_a).unwrap();
    fs::write(root.join("b.yaml"), yaml_b).unwrap();

    let mut cmd_y = scout(root);
    cmd_y.args(["data", "diff", "a.yaml", "b.yaml"]);
    let out_y = cmd_y.output().unwrap();
    assert!(out_y.status.success());
    let stdout_y = String::from_utf8_lossy(&out_y.stdout);
    assert!(stdout_y.contains(".app.replicas"));
}

#[test]
fn data_diff_never_echoes_secret_values_and_caps_long_strings() {
    let d = tempdir().unwrap();
    std::fs::write(
        d.path().join("a.json"),
        r#"{"db":{"password":"old-hunter2","host":"a"},"author":"Ada","max_tokens":10,"note":"x"}"#,
    )
    .unwrap();
    let long = "y".repeat(500);
    std::fs::write(
        d.path().join("b.json"),
        format!(
            r#"{{"db":{{"password":"new-hunter3","host":"b"}},"author":"Bob","max_tokens":20,"note":"{long}","api_key":"sk-live-abcdef123456"}}"#
        ),
    )
    .unwrap();
    let out = scout(d.path())
        .args(["data", "diff", "a.json", "b.json"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(!text.contains("hunter"), "password leaked: {text}");
    assert!(!text.contains("sk-live"), "api key leaked: {text}");
    assert!(
        text.contains(".db.password"),
        "path should still show: {text}"
    );
    // Non-secret fields keep their values, including `author` and numeric `max_tokens`.
    assert!(text.contains("\"Ada\" → \"Bob\""), "{text}");
    assert!(text.contains("10 → 20"), "{text}");
    assert!(!text.contains(&long), "long value was not capped: {text}");
}

#[test]
fn data_diff_no_redact_shows_values() {
    let d = tempdir().unwrap();
    std::fs::write(d.path().join("a.json"), r#"{"db":{"password":"old-pw"}}"#).unwrap();
    std::fs::write(d.path().join("b.json"), r#"{"db":{"password":"new-pw"}}"#).unwrap();
    let run = |extra: &[&str]| {
        let out = scout(d.path())
            .arg("data")
            // Flags go before `diff`: everything after it is positional.
            .args(extra)
            .args(["diff", "a.json", "b.json"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let redacted = run(&[]);
    assert!(
        !redacted.contains("old-pw") && redacted.contains("<redacted>"),
        "{redacted}"
    );
    let plain = run(&["--no-redact"]);
    assert!(plain.contains("\"old-pw\" → \"new-pw\""), "{plain}");
}
