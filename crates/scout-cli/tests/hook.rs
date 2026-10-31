use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

/// Run `scout hook rewrite <args>` with `input` on stdin; returns (exit success, stdout).
fn rewrite(args: &[&str], input: &str) -> (bool, String) {
    let mut child = Command::new(scout_bin())
        .args(["hook", "rewrite"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn scout hook rewrite");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait");
    (
        out.status.success(),
        String::from_utf8(out.stdout).expect("utf8"),
    )
}

fn bash_payload(command: &str) -> String {
    serde_json::json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": { "command": command }
    })
    .to_string()
}

fn run_hook_cmd(action: &str, settings: &Path, extra: &[&str]) {
    let out = Command::new(scout_bin())
        .args(["hook", action, "--settings", settings.to_str().unwrap()])
        .args(extra)
        .output()
        .unwrap_or_else(|e| panic!("scout hook {action}: {e}"));
    assert!(
        out.status.success(),
        "scout hook {action} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn test_hook_rewrite_asks_by_default() {
    let (ok, stdout) = rewrite(&["--budget", "1200"], &bash_payload("cargo test --all"));
    assert!(ok);
    let val: serde_json::Value = serde_json::from_str(&stdout).expect("stdout should be json");
    assert_eq!(val["hookSpecificOutput"]["permissionDecision"], "ask");
    assert_eq!(
        val["hookSpecificOutput"]["updatedInput"]["command"],
        "scout run --budget 1200 -- cargo test --all"
    );
}

#[test]
fn test_hook_rewrite_allows_only_with_auto_allow() {
    let (ok, stdout) = rewrite(&["--auto-allow"], &bash_payload("cargo test"));
    assert!(ok);
    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(val["hookSpecificOutput"]["permissionDecision"], "allow");
}

#[test]
fn test_hook_never_approves_commands_it_does_not_rewrite() {
    // A destructive command, interactive command, and a chained command: no opinion at all,
    // even when --auto-allow is on, so Claude Code's own permission flow decides.
    for cmd in [
        "rm -rf ./build",
        "vim main.rs",
        "cargo test && rm -rf target",
    ] {
        let (ok, stdout) = rewrite(&["--auto-allow"], &bash_payload(cmd));
        assert!(ok, "{cmd}");
        assert!(stdout.trim().is_empty(), "{cmd} produced output: {stdout}");
    }
}

#[test]
fn test_hook_ignores_non_bash_tools_and_bad_input() {
    let write_payload = serde_json::json!({
        "tool_name": "Write",
        "tool_input": { "file_path": "x", "content": "y" }
    })
    .to_string();
    for input in [write_payload.as_str(), "not json", "{}", ""] {
        let (ok, stdout) = rewrite(&["--auto-allow"], input);
        assert!(ok, "{input}");
        assert!(
            stdout.trim().is_empty(),
            "{input} produced output: {stdout}"
        );
        assert!(!stdout.contains("allow"));
    }
}

#[test]
fn test_hook_install_uninstall_preserves_bytes_existing() {
    let tmp = tempdir().unwrap();
    let settings_path = tmp.path().join("settings.json");

    let original_content = r#"{
  "theme": "dark",
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "echo done"
          }
        ]
      }
    ]
  }
}
"#;
    fs::write(&settings_path, original_content).unwrap();

    run_hook_cmd("install", &settings_path, &[]);
    let installed = fs::read_to_string(&settings_path).unwrap();
    assert!(installed.contains("scout hook rewrite"));
    assert!(installed.contains("PostToolUse"));

    run_hook_cmd("uninstall", &settings_path, &[]);
    assert_eq!(
        fs::read_to_string(&settings_path).unwrap(),
        original_content,
        "settings must be byte-identical after install + uninstall"
    );
}

#[test]
fn test_hook_install_uninstall_absent_file() {
    let tmp = tempdir().unwrap();
    let settings_path = tmp.path().join("subdir").join("settings.json");
    assert!(!settings_path.exists());

    run_hook_cmd("install", &settings_path, &[]);
    assert!(settings_path.exists());

    run_hook_cmd("uninstall", &settings_path, &[]);
    assert!(
        !settings_path.exists(),
        "file scout created should be removed"
    );
}

#[test]
fn test_hook_uninstall_keeps_edits_made_after_install() {
    let tmp = tempdir().unwrap();
    let settings_path = tmp.path().join("settings.json");
    fs::write(&settings_path, "{\n  \"theme\": \"dark\"\n}\n").unwrap();

    run_hook_cmd("install", &settings_path, &[]);

    // The user changes things after install: a new setting and an unrelated PreToolUse hook.
    let mut doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    doc["model"] = serde_json::json!("opus");
    doc["hooks"]["PreToolUse"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "matcher": "Edit",
            "hooks": [{ "type": "command", "command": "my-formatter" }]
        }));
    fs::write(&settings_path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

    run_hook_cmd("uninstall", &settings_path, &[]);

    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(after["theme"], "dark");
    assert_eq!(after["model"], "opus", "post-install setting was lost");
    let text = after.to_string();
    assert!(
        text.contains("my-formatter"),
        "unrelated hook was lost: {text}"
    );
    assert!(
        !text.contains("scout hook rewrite"),
        "scout hook still present: {text}"
    );
}

#[test]
fn test_hook_install_writes_budget_and_auto_allow_and_does_not_duplicate() {
    let tmp = tempdir().unwrap();
    let settings_path = tmp.path().join("settings.json");

    run_hook_cmd("install", &settings_path, &["--budget", "1500"]);
    run_hook_cmd(
        "install",
        &settings_path,
        &["--budget", "900", "--auto-allow"],
    );

    let text = fs::read_to_string(&settings_path).unwrap();
    assert_eq!(text.matches("scout hook rewrite").count(), 1, "{text}");
    assert!(
        text.contains("scout hook rewrite --budget 900 --auto-allow"),
        "{text}"
    );
}

#[test]
fn test_hook_install_refuses_to_overwrite_unparseable_settings() {
    let tmp = tempdir().unwrap();
    let settings_path = tmp.path().join("settings.json");
    let original = "{ // a comment\n  \"theme\": \"dark\"\n}\n";
    fs::write(&settings_path, original).unwrap();

    let out = Command::new(scout_bin())
        .args([
            "hook",
            "install",
            "--settings",
            settings_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(&settings_path).unwrap(), original);
}

fn cat_payload(command: &str, cwd: &Path) -> String {
    serde_json::json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "cwd": cwd,
        "tool_input": { "command": command }
    })
    .to_string()
}

#[test]
fn test_hook_offers_scout_read_for_large_data_files_but_only_asks() {
    let d = tempdir().unwrap();
    let rows: Vec<String> = (0..2000).map(|i| format!("{{\"id\":{i}}}")).collect();
    fs::write(d.path().join("big.json"), format!("[{}]", rows.join(","))).unwrap();
    fs::write(d.path().join("small.json"), "{\"a\":1}").unwrap();
    fs::write(d.path().join("notes.txt"), "x".repeat(40_000)).unwrap();

    // Even with --auto-allow the cat rewrite is a suggestion backed by "allow" only when asked
    // for; by default it asks.
    let (ok, out) = rewrite(&["--budget", "900"], &cat_payload("cat big.json", d.path()));
    assert!(ok);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "ask");
    assert_eq!(
        v["hookSpecificOutput"]["updatedInput"]["command"],
        "scout read --budget 900 big.json"
    );

    for cmd in [
        "cat small.json",
        "cat notes.txt",
        "cat -n big.json",
        "cat big.json small.json",
        "cat big.json | head",
        "cat /etc/hosts",
        "cat ../big.json",
        "cat *.json",
    ] {
        let (ok, out) = rewrite(&["--auto-allow"], &cat_payload(cmd, d.path()));
        assert!(ok, "{cmd}");
        assert!(out.trim().is_empty(), "{cmd} was rewritten: {out}");
    }
}
