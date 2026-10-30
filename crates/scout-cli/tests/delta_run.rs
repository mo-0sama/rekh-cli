use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_delta_run_with_temp_cargo_crate() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // Create a minimal Cargo.toml
    let cargo_toml = r#"
[package]
name = "temp_delta_crate"
version = "0.1.0"
edition = "2021"
"#;
    fs::write(root.join("Cargo.toml"), cargo_toml).unwrap();

    let src = root.join("src");
    fs::create_dir_all(&src).unwrap();

    // Run 1: Two errors (mismatched type and unknown function)
    let code_v1 = r#"
fn main() {
    let a: i32 = "type_error_string";
    non_existent_function_call();
}
"#;
    fs::write(src.join("main.rs"), code_v1).unwrap();

    let session_id = "test-delta-session-crate";

    let out1 = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "run",
            "--session",
            session_id,
            "--",
            "cargo",
            "check",
        ])
        .output()
        .expect("run 1 failed to execute");

    let stdout1 = String::from_utf8(out1.stdout).unwrap();
    let tokens1 = scout_pack::tokens::count(&stdout1);

    assert!(
        stdout1.contains("type_error_string") || stdout1.contains("mismatched"),
        "run 1 should report error 1"
    );
    assert!(
        stdout1.contains("non_existent_function_call") || stdout1.contains("cannot find function"),
        "run 1 should report error 2"
    );

    // Partially fix: fix error 1 (type mismatch), leave error 2 (unknown function)
    let code_v2 = r#"
fn main() {
    let a: i32 = 42;
    let _ = a;
    non_existent_function_call();
}
"#;
    fs::write(src.join("main.rs"), code_v2).unwrap();

    // Run 2: Re-run same command in same session
    let out2 = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "run",
            "--session",
            session_id,
            "--",
            "cargo",
            "check",
        ])
        .output()
        .expect("run 2 failed to execute");

    let stdout2 = String::from_utf8(out2.stdout).unwrap();
    let tokens2 = scout_pack::tokens::count(&stdout2);

    // Verify correct groups are shown
    assert!(
        stdout2.contains("Fixed:"),
        "run 2 should report Fixed group, got:\n{}",
        stdout2
    );
    assert!(
        stdout2.contains("Still failing: 1 unchanged diagnostic"),
        "run 2 should report Still failing count, got:\n{}",
        stdout2
    );

    // Verify token reduction
    assert!(
        tokens2 < tokens1,
        "run 2 tokens ({}) must be strictly less than run 1 tokens ({})",
        tokens2,
        tokens1
    );
}

#[test]
fn test_delta_run_json_output() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let cargo_toml = r#"
[package]
name = "temp_delta_json"
version = "0.1.0"
edition = "2021"
"#;
    fs::write(root.join("Cargo.toml"), cargo_toml).unwrap();

    let src = root.join("src");
    fs::create_dir_all(&src).unwrap();

    let code_v1 = r#"
fn main() {
    let err_one = non_existent_symbol_call();
    let err_two: bool = 123;
}
"#;
    fs::write(src.join("main.rs"), code_v1).unwrap();

    let session_id = "test-delta-json-sess";

    // Run 1
    let _ = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "run",
            "--session",
            session_id,
            "--",
            "cargo",
            "check",
        ])
        .output()
        .unwrap();

    // Fix err_one
    let code_v2 = r#"
fn main() {
    let err_one = 1;
    let _ = err_one;
    let err_two: bool = 123;
}
"#;
    fs::write(src.join("main.rs"), code_v2).unwrap();

    // Run 2 with --json
    let out2 = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "run",
            "--session",
            session_id,
            "--",
            "cargo",
            "check",
        ])
        .output()
        .unwrap();

    let stdout2 = String::from_utf8(out2.stdout).unwrap();
    let val: serde_json::Value = serde_json::from_str(&stdout2).unwrap();

    let delta = &val["delta"];
    assert!(delta.is_object(), "delta should be present in JSON output");
    assert_eq!(delta["still_failing_count"], 1);
    assert!(!delta["fixed_diagnostics"].as_array().unwrap().is_empty());
}
