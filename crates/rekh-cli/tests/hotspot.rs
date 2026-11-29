use std::path::Path;
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_rekh")
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .arg("--root")
        .arg(root)
        .current_dir(root)
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn rekh")
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("src/lib.rs"),
        "pub fn f(x: i32) -> i32 { if x > 0 { if x == 1 { 10 } else { 20 } } else { 0 } }\n",
    )
    .unwrap();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    Command::new("git")
        .args(["add", "-A"])
        .current_dir(root)
        .status()
        .unwrap();
    Command::new("git")
        .args(["commit", "-q", "-m", "init", "--author", "test <t@t>"])
        .current_dir(root)
        .status()
        .unwrap();
    dir
}

#[test]
fn hotspot_cli_default_since() {
    let dir = fixture();
    let out = run(dir.path(), &["hotspot"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("in 180d"),
        "Default should specify 180d: {stdout}"
    );
}

#[test]
fn hotspot_cli_custom_since() {
    let dir = fixture();
    let out = run(dir.path(), &["hotspot", "--since", "30"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("in 30d"), "Should reflect 30d: {stdout}");
}

#[test]
fn hotspot_cli_json_output() {
    let dir = fixture();
    let out = run(dir.path(), &["hotspot", "--since", "60", "--json"]);
    assert!(out.status.success());
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid json");
    assert_eq!(val["since_days"], 60);
    assert!(val["top_hotspots"].as_array().is_some());
    let first = &val["top_hotspots"][0];
    assert_eq!(first["file"], "src/lib.rs");
    assert_eq!(first["since_days"], 60);
    assert!(first["commits"].as_u64().unwrap() >= 1);
}

#[test]
fn hotspot_cli_invalid_since_rejected() {
    let dir = fixture();
    let out = run(dir.path(), &["hotspot", "--since=invalid"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("invalid value"));

    let out_neg = run(dir.path(), &["hotspot", "--since=-5"]);
    assert!(!out_neg.status.success());
}
