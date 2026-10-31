use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_symbol_level_delta_read() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // 1. Create a file with 30 functions.
    let mut fns = Vec::new();
    for i in 1..=30 {
        fns.push(format!(
            "pub fn func_{i}() -> i32 {{\n    let x = {i};\n    let y = x * 2;\n    y + {i}\n}}"
        ));
    }
    let code_v1 = fns.join("\n\n");
    let file_path = root.join("lib.rs");
    fs::write(&file_path, &code_v1).unwrap();

    let session_id = "test-session-delta-read";

    // 2. Read turn 1
    let out1 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "read",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("read turn 1 failed");

    assert!(out1.status.success());
    let text1 = String::from_utf8(out1.stdout).unwrap();
    let tok1 = scout_pack::tokens::count(&text1);

    // 3. Edit exactly one function (func_15)
    let mut fns_v2 = Vec::new();
    for i in 1..=30 {
        if i == 15 {
            fns_v2.push(
                "pub fn func_15() -> i32 {\n    let updated_marker_12345 = 999;\n    updated_marker_12345\n}".to_string(),
            );
        } else {
            fns_v2.push(format!(
                "pub fn func_{i}() -> i32 {{\n    let x = {i};\n    let y = x * 2;\n    y + {i}\n}}"
            ));
        }
    }
    let code_v2 = fns_v2.join("\n\n");
    fs::write(&file_path, &code_v2).unwrap();

    // 4. Read turn 2
    let out2 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "read",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("read turn 2 failed");

    assert!(out2.status.success());
    let text2 = String::from_utf8(out2.stdout).unwrap();
    let tok2 = scout_pack::tokens::count(&text2);

    // Verify acceptance criteria:
    // a. Output token count under 25% of full read
    assert!(
        tok2 < tok1 * 25 / 100,
        "delta output tokens ({tok2}) should be < 25% of full read ({tok1})"
    );

    // b. Contains the new body
    assert!(
        text2.contains("updated_marker_12345"),
        "delta should contain new body of modified function"
    );

    // c. Contains NO unchanged body
    for i in 1..=30 {
        if i != 15 {
            assert!(
                !text2.contains(&format!("let y = x * 2;\n    y + {i}")),
                "delta should NOT contain unchanged body of func_{i}"
            );
        }
    }
}
