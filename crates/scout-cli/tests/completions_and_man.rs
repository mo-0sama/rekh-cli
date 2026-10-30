use std::process::Command;

#[test]
fn test_shell_completions_non_empty_and_zsh_contains_brief() {
    let scout = env!("CARGO_BIN_EXE_scout");

    let shells = ["bash", "zsh", "fish", "powershell"];
    for shell in shells {
        let output = Command::new(scout)
            .args(["completions", shell])
            .output()
            .unwrap_or_else(|e| panic!("Failed to execute scout completions {shell}: {e}"));

        assert!(
            output.status.success(),
            "scout completions {shell} failed with stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.trim().is_empty(),
            "scout completions {shell} was empty"
        );

        if shell == "zsh" {
            assert!(
                stdout.contains("brief"),
                "zsh completion output did not contain 'brief'"
            );
        }
    }
}

#[test]
fn test_man_page_generation() {
    let scout = env!("CARGO_BIN_EXE_scout");
    let output = Command::new(scout)
        .arg("man")
        .output()
        .expect("Failed to execute scout man");

    assert!(
        output.status.success(),
        "scout man failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.trim().is_empty(), "scout man was empty");
    assert!(
        stdout.contains(".TH") || stdout.contains("scout"),
        "scout man output unexpected format"
    );
}

#[test]
fn test_completions_and_man_json() {
    let scout = env!("CARGO_BIN_EXE_scout");

    let comp_json = Command::new(scout)
        .args(["--json", "completions", "bash"])
        .output()
        .expect("Failed to execute scout completions bash --json");
    assert!(comp_json.status.success());
    let v: serde_json::Value = serde_json::from_slice(&comp_json.stdout).unwrap();
    assert_eq!(v["shell"], "bash");
    assert!(!v["completions"].as_str().unwrap().is_empty());

    let man_json = Command::new(scout)
        .args(["--json", "man"])
        .output()
        .expect("Failed to execute scout man --json");
    assert!(man_json.status.success());
    let vm: serde_json::Value = serde_json::from_slice(&man_json.stdout).unwrap();
    assert!(!vm["man"].as_str().unwrap().is_empty());
}
