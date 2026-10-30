use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_expand_dedup_across_turns() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let file_path = root.join("calculator.rs");
    let code_v1 = r#"
pub struct Calculator {
    value: i32,
}

impl Calculator {
    pub fn add(&mut self, x: i32) {
        self.value += x;
    }
}
"#;
    fs::write(&file_path, code_v1).unwrap();

    let session_id = "test-session-dedup";

    // Turn 1: Initial expand
    let out1 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "expand",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("expand turn 1 failed");

    assert!(out1.status.success());
    let text1 = String::from_utf8(out1.stdout).unwrap();
    assert!(text1.contains("pub struct Calculator"));
    assert!(text1.contains("self.value += x;"));
    assert!(!text1.contains("unchanged since turn"));

    // Turn 2: Repeat expand in same session without file change
    let out2 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "expand",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("expand turn 2 failed");

    assert!(out2.status.success());
    let text2 = String::from_utf8(out2.stdout).unwrap();
    assert!(
        text2.contains("unchanged since turn 1 [h:"),
        "expected 'unchanged since turn 1 [h:...]', got: {}",
        text2
    );
    assert!(!text2.contains("pub struct Calculator"));

    // Turn 3: Modify file and re-expand in same session
    let code_v2 = r#"
pub struct Calculator {
    value: i32,
}

impl Calculator {
    pub fn add(&mut self, x: i32) {
        self.value += x;
    }

    pub fn multiply(&mut self, y: i32) {
        self.value *= y;
    }
}
"#;
    fs::write(&file_path, code_v2).unwrap();

    let out3 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "expand",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("expand turn 3 failed");

    assert!(out3.status.success());
    let text3 = String::from_utf8(out3.stdout).unwrap();
    assert!(text3.contains("pub struct Calculator"));
    assert!(text3.contains("pub fn multiply"));
    assert!(!text3.contains("unchanged since turn"));
}

#[test]
fn test_outline_dedup_across_turns() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let file_path = root.join("service.rs");
    let code_v1 = r#"
pub struct UserService;
impl UserService {
    pub fn get_user(&self, id: u64) -> String {
        format!("user-{}", id)
    }
}
"#;
    fs::write(&file_path, code_v1).unwrap();

    let session_id = "test-outline-dedup";

    // Turn 1
    let out1 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "outline",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("outline turn 1 failed");

    assert!(out1.status.success());
    let text1 = String::from_utf8(out1.stdout).unwrap();
    assert!(text1.contains("pub fn get_user"));
    assert!(text1.contains("[h:"));

    // Turn 2: Repeat without file change
    let out2 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "outline",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("outline turn 2 failed");

    assert!(out2.status.success());
    let text2 = String::from_utf8(out2.stdout).unwrap();
    assert!(
        text2.contains("unchanged since turn 1 [h:"),
        "expected 'unchanged since turn 1 [h:...]', got: {}",
        text2
    );

    // Turn 3: Modify file
    let code_v2 = r#"
pub struct UserService;
impl UserService {
    pub fn get_user(&self, id: u64) -> String {
        format!("user-{}", id)
    }
    pub fn delete_user(&self, id: u64) {
        println!("deleted");
    }
}
"#;
    fs::write(&file_path, code_v2).unwrap();

    let out3 = Command::new(scout_bin())
        .args([
            "--root",
            root.to_str().unwrap(),
            "outline",
            file_path.to_str().unwrap(),
            "--session",
            session_id,
        ])
        .output()
        .expect("outline turn 3 failed");

    assert!(out3.status.success());
    let text3 = String::from_utf8(out3.stdout).unwrap();
    assert!(text3.contains("pub fn delete_user"));
    assert!(!text3.contains("unchanged since turn"));
}
