use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_cli_outline_single_file_and_expand() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let sample_rs = root.join("calculator.rs");
    let code = r#"
pub struct Calculator {
    base: i32,
}

impl Calculator {
    pub fn new(base: i32) -> Self {
        Self { base }
    }

    pub fn compute(&self, x: i32) -> i32 {
        let intermediate = self.base * 2;
        intermediate + x
    }
}
"#;
    fs::write(&sample_rs, code).unwrap();

    let output = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "outline",
            sample_rs.to_str().unwrap(),
        ])
        .output()
        .expect("scout outline command failed");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();

    assert!(stdout.contains("pub struct Calculator"));
    assert!(stdout.contains("pub fn new(base: i32) -> Self { … [h:"));
    assert!(stdout.contains("pub fn compute(&self, x: i32) -> i32 { … [h:"));

    // Extract handle for compute
    let needle = "pub fn compute";
    let compute_pos = stdout.find(needle).unwrap();
    let h_start = stdout[compute_pos..].find("[h:").unwrap() + compute_pos + 1;
    let h_end = stdout[h_start..].find(']').unwrap() + h_start;
    let handle = &stdout[h_start..h_end];

    // Expand the handle
    let expand_output = Command::new(scout_bin())
        .args(["--root", root.to_str().unwrap(), "expand", handle])
        .output()
        .expect("scout expand failed");

    assert!(expand_output.status.success());
    let expand_text = String::from_utf8(expand_output.stdout).unwrap();
    assert!(expand_text.contains("intermediate = self.base * 2"));
}

#[test]
fn test_cli_outline_json_output() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let sample_py = root.join("service.py");
    let code = r#"
class PaymentProcessor:
    def __init__(self, key: str):
        self.key = key

    def process(self, amount: float) -> bool:
        if amount <= 0:
            return False
        return True
"#;
    fs::write(&sample_py, code).unwrap();

    let output = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "outline",
            sample_py.to_str().unwrap(),
        ])
        .output()
        .expect("scout outline --json failed");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(val["handles_count"], 2);
    assert!(val["tokens"].as_u64().unwrap() > 0);
    assert!(val["text"].as_str().unwrap().contains("PaymentProcessor"));
    assert!(val["text"].as_str().unwrap().contains("[h:"));
}

#[test]
fn test_cli_outline_directory_mode() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let src = root.join("src");
    fs::create_dir_all(&src).unwrap();

    fs::write(src.join("a.rs"), "pub fn func_a() -> i32 {\n    12345\n}\n").unwrap();
    fs::write(
        src.join("b.rs"),
        "pub fn func_b() -> &'static str {\n    \"hello world\"\n}\n",
    )
    .unwrap();

    let output = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "outline",
            src.to_str().unwrap(),
            "--budget",
            "1000",
        ])
        .output()
        .expect("scout outline dir failed");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();

    assert!(stdout.contains("func_a"));
    assert!(stdout.contains("func_b"));
    assert!(stdout.contains("[h:"));
}
