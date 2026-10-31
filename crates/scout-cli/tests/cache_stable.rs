use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_cache_stable_brief_output() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // Set up a mock git repository in tmp
    let _ = Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output();
    let _ = Command::new("git")
        .args(["config", "user.name", "Scout Tester"])
        .current_dir(root)
        .output();
    let _ = Command::new("git")
        .args(["config", "user.email", "tester@example.com"])
        .current_dir(root)
        .output();

    let file1 = root.join("b_file.rs");
    fs::write(&file1, "pub fn z_fn() {}\npub fn a_fn() {}\n").unwrap();
    let file2 = root.join("a_file.rs");
    fs::write(&file2, "pub struct Widget;\npub struct Gadget;\n").unwrap();

    let _ = Command::new("git")
        .args(["add", "."])
        .current_dir(root)
        .output();
    let _ = Command::new("git")
        .args(["commit", "-m", "initial"])
        .current_dir(root)
        .output();

    // Generate brief 1 with --cache-stable
    let out1 = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--cache-stable",
            "brief",
            "test task",
            "--read-only",
        ])
        .output()
        .expect("brief 1 failed");

    assert!(out1.status.success());
    let text1 = String::from_utf8(out1.stdout).unwrap();

    // Sleep a tiny bit to ensure elapsed time changes if non-stable
    std::thread::sleep(std::time::Duration::from_millis(50));

    // Generate brief 2 with --cache-stable
    let out2 = Command::new(scout_bin())
        .current_dir(root)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--cache-stable",
            "brief",
            "test task",
            "--read-only",
        ])
        .output()
        .expect("brief 2 failed");

    assert!(out2.status.success());
    let text2 = String::from_utf8(out2.stdout).unwrap();

    // Isolate part before volatile footer
    let split_footer = |s: &str| -> String {
        if let Some(pos) = s.find("<!-- volatile footer -->") {
            s[..pos].to_string()
        } else if let Some(pos) = s.find("[volatile]") {
            s[..pos].to_string()
        } else {
            s.to_string()
        }
    };

    let before1 = split_footer(&text1);
    let before2 = split_footer(&text2);

    assert!(
        text1.contains("<!-- volatile footer -->") || text1.contains("[volatile]"),
        "text1 should contain volatile footer marker, got: {text1}"
    );
    assert_eq!(
        before1, before2,
        "brief outputs before volatile footer must be byte-identical"
    );
}
