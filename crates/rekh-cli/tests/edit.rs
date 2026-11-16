use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::tempdir;

fn rekh_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rekh")
}

#[test]
fn test_cli_edit_flow() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // Init git repo
    Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .expect("git init failed");
    Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(root)
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(root)
        .output()
        .unwrap();

    let sample_file = root.join("calc.rs");
    let initial_code = r#"pub struct Calculator;

impl Calculator {
    pub fn compute(&self, a: i32, b: i32) -> i32 {
        let x = a * 2;
        x + b
    }
}
"#;
    fs::write(&sample_file, initial_code).unwrap();
    Command::new("git")
        .args(["add", "."])
        .current_dir(root)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "initial"])
        .current_dir(root)
        .output()
        .unwrap();

    // 1. Outline file and extract handle
    let outline_out = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "outline",
            sample_file.to_str().unwrap(),
        ])
        .output()
        .expect("outline failed");
    assert!(outline_out.status.success());
    let stdout = String::from_utf8(outline_out.stdout).unwrap();
    let h_idx = stdout.find("[h:").expect("handle in outline");
    let h_end = stdout[h_idx..].find(']').expect("handle end") + h_idx;
    let handle = &stdout[h_idx + 1..h_end]; // "h:xxxx"

    // 2. Dry run prints diff and leaves file unchanged
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "edit",
            "calc.rs::Calculator::compute",
            "--op",
            "replace-body",
            "--dry-run",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    child.stdin.as_mut().unwrap().write_all(b"a * b\n").unwrap();
    let dry_res = child.wait_with_output().unwrap();
    assert!(dry_res.status.success());
    let dry_stdout = String::from_utf8(dry_res.stdout).unwrap();
    assert!(dry_stdout.contains("--- a/calc.rs"));
    assert!(dry_stdout.contains("+++ b/calc.rs"));
    assert!(dry_stdout.contains("+        a * b"));
    assert_eq!(fs::read_to_string(&sample_file).unwrap(), initial_code);

    // 3. Edit with correct handle succeeds
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "edit",
            "calc.rs::Calculator::compute",
            "--op",
            "replace-body",
            "--expect",
            handle,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    child.stdin.as_mut().unwrap().write_all(b"a * b\n").unwrap();
    let edit_res = child.wait_with_output().unwrap();
    assert!(edit_res.status.success());
    let edit_stdout = String::from_utf8(edit_res.stdout).unwrap();
    assert!(edit_stdout.contains("edited calc.rs::Calculator::compute"));
    let new_content = fs::read_to_string(&sample_file).unwrap();
    assert!(new_content.contains("a * b"));

    // 4. Second run with the old handle fails and leaves file unchanged
    let before_second_attempt = fs::read_to_string(&sample_file).unwrap();
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "edit",
            "calc.rs::Calculator::compute",
            "--op",
            "replace-body",
            "--expect",
            handle,
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    child.stdin.as_mut().unwrap().write_all(b"a + b\n").unwrap();
    let fail_res = child.wait_with_output().unwrap();
    assert_eq!(fail_res.status.code(), Some(2));
    assert_eq!(
        fs::read_to_string(&sample_file).unwrap(),
        before_second_attempt
    );

    // 5. Syntax-breaking content exits 1/2 and file is byte-identical
    let before_bad_syntax = fs::read_to_string(&sample_file).unwrap();
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "edit",
            "calc.rs::Calculator::compute",
            "--op",
            "replace-body",
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"invalid syntax {{{(\n")
        .unwrap();
    let bad_res = child.wait_with_output().unwrap();
    assert!(!bad_res.status.success());
    assert_eq!(fs::read_to_string(&sample_file).unwrap(), before_bad_syntax);

    // 6. JSON output shape verification
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "edit",
            "calc.rs::Calculator::compute",
            "--op",
            "replace-body",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    child.stdin.as_mut().unwrap().write_all(b"100\n").unwrap();
    let json_res = child.wait_with_output().unwrap();
    assert!(json_res.status.success());
    let json_stdout = String::from_utf8(json_res.stdout).unwrap();
    let val: serde_json::Value = serde_json::from_str(json_stdout.trim()).expect("valid JSON");
    assert_eq!(val["path"], "calc.rs");
    assert_eq!(val["symbol"], "calc.rs::Calculator::compute");
    assert_eq!(val["op"], "replace-body");
    assert!(val["old_range"].is_array());
    assert!(val["new_range"].is_array());
    assert!(val["handle"].as_str().unwrap().starts_with("h:"));
    assert!(val["tokens_written"].is_number());
}

#[test]
fn test_edit_and_patch_apply_bracket_balance_ts_repro() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .expect("git init failed");
    Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(root)
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(root)
        .output()
        .unwrap();

    let sample_file = root.join("t.ts");
    let initial_code = r#"export function load(id: number) {
  return fetch('http://example.com/api/' + id);
}
export function other() { return 1; }
"#;
    fs::write(&sample_file, initial_code).unwrap();
    Command::new("git")
        .args(["add", "."])
        .current_dir(root)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "initial"])
        .current_dir(root)
        .output()
        .unwrap();

    // 1. Dry run of replace-body on other()
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "edit",
            "t.ts::other",
            "--op",
            "replace-body",
            "--dry-run",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"return 2;\n")
        .unwrap();
    let dry_res = child.wait_with_output().unwrap();
    assert!(
        dry_res.status.success(),
        "dry-run edit failed: stderr={}",
        String::from_utf8_lossy(&dry_res.stderr)
    );

    // 2. rekh patch apply t.ts d.diff --validate-ast
    let diff_file = root.join("d.diff");
    let diff_content = r#"--- a/t.ts
+++ b/t.ts
@@ -4,1 +4,1 @@
-export function other() { return 1; }
+export function other() { return 2; }
"#;
    fs::write(&diff_file, diff_content).unwrap();

    let patch_res = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "patch",
            "apply",
            "t.ts",
            diff_file.to_str().unwrap(),
            "--validate-ast",
        ])
        .output()
        .expect("patch apply failed");
    assert!(
        patch_res.status.success(),
        "patch apply failed: stderr={}",
        String::from_utf8_lossy(&patch_res.stderr)
    );
}

#[test]
fn test_cli_edit_json_fields_and_compact() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(root)
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(root)
        .output()
        .unwrap();

    let sample_file = root.join("calc.rs");
    fs::write(
        &sample_file,
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    )
    .unwrap();
    Command::new("git")
        .args(["add", "."])
        .current_dir(root)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(root)
        .output()
        .unwrap();

    // 1. Test single-line JSON by default
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "edit",
            "calc.rs::add",
            "--op",
            "replace-body",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"a + b + 1\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout.trim().lines().count(),
        1,
        "expected single-line compact JSON by default, got:\n{}",
        stdout
    );

    // 2. Test --json-fields path,op
    let mut child = Command::new(rekh_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "--json-fields",
            "path,op",
            "edit",
            "calc.rs::add",
            "--op",
            "replace-body",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"a + b + 2\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let val: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let map = val.as_object().unwrap();
    assert_eq!(
        map.len(),
        2,
        "expected exactly 2 fields in filtered JSON, got: {:?}",
        map
    );
    assert!(map.contains_key("path"));
    assert!(map.contains_key("op"));
    assert!(!map.contains_key("tokens_written"));
    assert!(!map.contains_key("old_range"));
}
