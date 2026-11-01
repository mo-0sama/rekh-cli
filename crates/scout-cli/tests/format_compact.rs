use std::process::Command;

fn scout_bin() -> &'static str {
    env!("CARGO_BIN_EXE_scout")
}

#[test]
fn test_format_flag_markdown_vs_compact() {
    let output_md = Command::new(scout_bin())
        .arg("--format")
        .arg("markdown")
        .arg("brief")
        .arg("codebase architecture")
        .arg("--read-only")
        .output()
        .expect("scout brief markdown");

    let stdout_md = String::from_utf8_lossy(&output_md.stdout);
    assert!(stdout_md.contains("# Brief:"));
    assert!(stdout_md.contains("## "));
    assert!(stdout_md.contains("> scout ·"));

    let output_compact = Command::new(scout_bin())
        .arg("--format")
        .arg("compact")
        .arg("brief")
        .arg("codebase architecture")
        .arg("--read-only")
        .output()
        .expect("scout brief compact");

    let stdout_compact = String::from_utf8_lossy(&output_compact.stdout);
    assert!(!stdout_compact.lines().any(|l| l.starts_with("# Brief:")));
    assert!(!stdout_compact.lines().any(|l| l.starts_with("## ")));
    assert!(!stdout_compact.lines().any(|l| l.starts_with("> scout ·")));
    assert!(stdout_compact.starts_with("brief:"));
    assert!(stdout_compact.contains('['));
}

#[test]
fn test_format_compact_run_diagnostics() {
    let output = Command::new(scout_bin())
        .arg("--format")
        .arg("compact")
        .arg("run")
        .arg("--")
        .arg("sh")
        .arg("-c")
        .arg("echo 'src/foo.rs:10: error: bad thing'; exit 1")
        .output()
        .expect("scout run compact");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("# Brief:"));
    assert!(!stdout.contains("## "));
    assert!(stdout.contains("src/foo.rs:"));
    assert!(stdout.contains("error: bad thing"));
}
