use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_gain_telemetry() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // Create a data file
    let json_data = r#"{"users": [{"id": 1, "name": "Alice", "role": "admin"}, {"id": 2, "name": "Bob", "role": "user"}]}"#;
    let data_file = root.join("data.json");
    fs::write(&data_file, json_data).unwrap();

    // Create a code file
    let code = r#"
pub fn calculate_sum(a: i32, b: i32) -> i32 {
    a + b
}
pub fn calculate_diff(a: i32, b: i32) -> i32 {
    a - b
}
"#;
    let code_file = root.join("lib.rs");
    fs::write(&code_file, code).unwrap();

    let session = "gain-test-session";

    // Command 1: scout data
    let out1 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "data",
            data_file.to_str().unwrap(),
        ])
        .output()
        .expect("data failed");
    assert!(out1.status.success());

    // Command 2: scout read
    let out2 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "read",
            code_file.to_str().unwrap(),
            "--session",
            session,
        ])
        .output()
        .expect("read failed");
    assert!(out2.status.success());

    // Command 3: scout read again (dedup unchanged)
    let out3 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "read",
            code_file.to_str().unwrap(),
            "--session",
            session,
        ])
        .output()
        .expect("read 2 failed");
    assert!(out3.status.success());

    // Call scout gain
    let out_gain = Command::new(scout_bin())
        .args(["--root", root.to_str().unwrap(), "gain", "--json"])
        .output()
        .expect("gain failed");

    assert!(out_gain.status.success());
    let stdout = String::from_utf8(out_gain.stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout).expect("gain output must be JSON");

    let rows = json["rows"].as_array().expect("rows array");
    assert!(!rows.is_empty(), "gain should have telemetry rows");

    let mut total_raw = 0usize;
    let mut total_out = 0usize;
    for r in rows {
        let raw = r["raw_tokens"].as_u64().unwrap() as usize;
        let out = r["out_tokens"].as_u64().unwrap() as usize;
        total_raw += raw;
        total_out += out;
    }

    assert!(total_raw > 0, "total raw tokens should be > 0");
    let expected_savings_pct = if total_raw > 0 {
        100.0 - (total_out as f64 / total_raw as f64 * 100.0)
    } else {
        0.0
    };

    // Also call plain text gain to check tabular output
    let out_gain_text = Command::new(scout_bin())
        .args(["--root", root.to_str().unwrap(), "gain"])
        .output()
        .expect("gain text failed");

    let text_gain = String::from_utf8(out_gain_text.stdout).unwrap();
    assert!(
        text_gain.contains("TOTAL"),
        "gain text output should contain TOTAL"
    );
    assert!(
        text_gain.contains("saved%"),
        "gain text output should contain saved%"
    );

    // Verify manual math matches within 0.1%
    let expected_str = format!("{:.1}%", expected_savings_pct);
    assert!(
        text_gain.contains(&expected_str),
        "gain text output should match expected savings % {expected_str}, got:\n{text_gain}"
    );
}
