use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_run_drain_delta() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // Create script v1 that prints repeated logs
    let script_path = root.join("worker.sh");
    let script_v1 = r#"#!/bin/sh
for i in $(seq 1 30); do
    echo "2026-10-31 12:00:01 INFO [worker-$i] processing job-$i successfully completed in 42ms"
    echo "2026-10-31 12:00:01 DEBUG [cache-$i] lookup hit for key item-$i"
done
"#;
    fs::write(&script_path, script_v1).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).unwrap();
    }

    let session_id = "test-session-drain-delta";

    // Run 1
    let out1 = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "run",
            "--session",
            session_id,
            "--",
            "sh",
            script_path.to_str().unwrap(),
        ])
        .output()
        .expect("run 1 failed");

    assert!(out1.status.success());
    let text1 = String::from_utf8(out1.stdout).unwrap();
    let tok1 = scout_pack::tokens::count(&text1);

    // Edit script to add a new log line (new template)
    let script_v2 = r#"#!/bin/sh
for i in $(seq 1 30); do
    echo "2026-10-31 12:00:01 INFO [worker-$i] processing job-$i successfully completed in 42ms"
    echo "2026-10-31 12:00:01 DEBUG [cache-$i] lookup hit for key item-$i"
done
echo "2026-10-31 12:00:02 CRITICAL [alert-manager] unexpected failure detected in subsystem"
"#;
    fs::write(&script_path, script_v2).unwrap();

    // Run 2
    let out2 = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "run",
            "--session",
            session_id,
            "--",
            "sh",
            script_path.to_str().unwrap(),
        ])
        .output()
        .expect("run 2 failed");

    assert!(out2.status.success());
    let text2 = String::from_utf8(out2.stdout).unwrap();
    let tok2 = scout_pack::tokens::count(&text2);

    // Acceptance criteria:
    // a. Second output shows the new template
    assert!(
        text2.contains("CRITICAL") || text2.contains("unexpected failure detected"),
        "second output should show the new template, got: {text2}"
    );

    // b. Second output shows unchanged summary
    assert!(
        text2.contains("unchanged log template"),
        "second output should show unchanged log templates summary, got: {text2}"
    );

    // c. Uses ≥60% fewer tokens than the first (i.e. tok2 <= tok1 * 40 / 100)
    assert!(
        tok2 * 100 <= tok1 * 40,
        "second output tokens ({tok2}) should be ≥60% fewer than first ({tok1})"
    );
}
