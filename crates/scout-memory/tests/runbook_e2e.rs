use std::fs;
use std::process::Command;
use tempfile::tempdir;

#[test]
fn test_runbook_auto_harvesting_end_to_end() {
    let dir = tempdir().unwrap();
    let td = dir.path();

    let run_cmd = |cmd: &str, args: &[&str]| {
        let out = Command::new(cmd)
            .args(args)
            .current_dir(td)
            .output()
            .expect("command execution failed");
        assert!(
            out.status.success(),
            "Command {:?} failed: {:?}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    // 1. Setup git repo
    run_cmd("git", &["init"]);
    run_cmd("git", &["config", "user.name", "Tester"]);
    run_cmd("git", &["config", "user.email", "test@example.com"]);

    // Create broken Cargo crate
    fs::write(
        td.join("Cargo.toml"),
        "[package]\nname = \"broken_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::create_dir_all(td.join("src")).unwrap();
    fs::write(
        td.join("src/main.rs"),
        "fn main() {\n    missing_helper();\n}\n",
    )
    .unwrap();

    run_cmd("git", &["add", "."]);
    run_cmd("git", &["commit", "-m", "initial commit with broken main"]);

    // Locate release or debug scout binary
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let scout_bin = std::path::Path::new(&manifest_dir)
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/release/scout");

    let scout_bin_path = if scout_bin.exists() {
        scout_bin
    } else {
        std::path::Path::new(&manifest_dir)
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("target/debug/scout")
    };

    let sid = "runbook_e2e_session_test";

    // Turn 1: Failing Brief
    let out1 = Command::new(&scout_bin_path)
        .args(["brief", "fix the build", "--session", sid])
        .current_dir(td)
        .output()
        .expect("scout brief failed");
    let stdout1 = String::from_utf8_lossy(&out1.stdout);
    assert!(
        !stdout1.contains("Historical Fixes & Runbooks"),
        "Turn 1 must not contain historical fixes yet"
    );

    // Turn 2: Apply fix & run green
    fs::write(
        td.join("src/main.rs"),
        "fn missing_helper() {}\nfn main() {\n    missing_helper();\n}\n",
    )
    .unwrap();
    let out2 = Command::new(&scout_bin_path)
        .args(["brief", "fix the build", "--session", sid])
        .current_dir(td)
        .output()
        .expect("scout brief failed");
    assert!(out2.status.success(), "Turn 2 should exit with 0");

    // Turn 3: Reintroduce error
    fs::write(
        td.join("src/main.rs"),
        "fn main() {\n    missing_helper();\n}\n",
    )
    .unwrap();
    let out3 = Command::new(&scout_bin_path)
        .args(["brief", "fix the build", "--session", sid])
        .current_dir(td)
        .output()
        .expect("scout brief failed");
    let stdout3 = String::from_utf8_lossy(&out3.stdout);
    assert!(
        stdout3.contains("Historical Fixes & Runbooks"),
        "Turn 3 must inject Historical Fixes & Runbooks!"
    );
    assert!(
        stdout3.contains("missing_helper"),
        "Historical fix must show the resolved helper diff"
    );
}
