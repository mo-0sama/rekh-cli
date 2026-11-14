use std::fs;
use std::process::Command;
use tempfile::tempdir;

#[test]
fn test_doctor_healthy_temp_repo() {
    let rekh = env!("CARGO_BIN_EXE_rekh");
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    // Init git repo
    let git_init = Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .expect("git init");
    assert!(git_init.status.success());

    // Create a dummy file
    fs::write(root.join("hello.rs"), "fn main() { println!(\"hello\"); }").unwrap();

    // Run rekh index
    let idx_out = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("rekh index");
    assert!(
        idx_out.status.success(),
        "rekh index failed: {}",
        String::from_utf8_lossy(&idx_out.stderr)
    );

    // Run rekh doctor
    let doc_out = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "doctor"])
        .output()
        .expect("rekh doctor");

    assert!(
        doc_out.status.success(),
        "rekh doctor should exit 0 for healthy repo, got stderr: {}",
        String::from_utf8_lossy(&doc_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&doc_out.stdout);
    assert!(stdout.contains("All checks passed."));
    assert!(stdout.contains("[✓] workspace_root:"));
    assert!(stdout.contains("[✓] git:"));
    assert!(stdout.contains("[✓] store:"));
    assert!(stdout.contains("[✓] index:"));
    assert!(stdout.contains("[✓] supported_grammars:"));
    assert!(stdout.contains("[✓] mcp schema tokens:"));
    assert!(stdout.contains("core="));

    // Run rekh doctor --json
    let json_out = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "--json", "doctor"])
        .output()
        .expect("rekh doctor --json");
    assert!(json_out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&json_out.stdout).expect("valid json");
    assert_eq!(report["ok"], true);
    assert!(report["checks"].as_array().unwrap().len() >= 6);
}

#[test]
fn test_doctor_missing_index() {
    let rekh = env!("CARGO_BIN_EXE_rekh");
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    // Init git repo without running rekh index
    let git_init = Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .expect("git init");
    assert!(git_init.status.success());

    fs::write(root.join("unindexed.rs"), "fn test() {}").unwrap();

    // Run rekh doctor
    let doc_out = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "doctor"])
        .output()
        .expect("rekh doctor");

    assert!(
        !doc_out.status.success(),
        "rekh doctor should fail (exit 1) when index is missing"
    );
    let stdout = String::from_utf8_lossy(&doc_out.stdout);
    assert!(stdout.contains("[✗]"));
    assert!(stdout.contains("Fix: Run 'rekh index'"));

    // Check JSON output
    let json_out = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "--json", "doctor"])
        .output()
        .expect("rekh doctor --json");
    assert!(!json_out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&json_out.stdout).expect("valid json");
    assert_eq!(report["ok"], false);
    let checks = report["checks"].as_array().unwrap();
    let has_fail = checks
        .iter()
        .any(|c| c["ok"] == false && c["fix"].as_str().unwrap_or("").contains("rekh index"));
    assert!(
        has_fail,
        "Expected failing check with rekh index fix in report"
    );
}
