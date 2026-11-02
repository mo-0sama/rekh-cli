use std::process::Command;

#[test]
fn test_shell_completions_non_empty_and_zsh_contains_brief() {
    let rekh = env!("CARGO_BIN_EXE_rekh");

    let shells = ["bash", "zsh", "fish", "powershell"];
    for shell in shells {
        let output = Command::new(rekh)
            .args(["completions", shell])
            .output()
            .unwrap_or_else(|e| panic!("Failed to execute rekh completions {shell}: {e}"));

        assert!(
            output.status.success(),
            "rekh completions {shell} failed with stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.trim().is_empty(),
            "rekh completions {shell} was empty"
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
    let rekh = env!("CARGO_BIN_EXE_rekh");
    let output = Command::new(rekh)
        .arg("man")
        .output()
        .expect("Failed to execute rekh man");

    assert!(
        output.status.success(),
        "rekh man failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.trim().is_empty(), "rekh man was empty");
    assert!(
        stdout.contains(".TH") || stdout.contains("rekh"),
        "rekh man output unexpected format"
    );
}

#[test]
fn test_completions_and_man_json() {
    let rekh = env!("CARGO_BIN_EXE_rekh");

    let comp_json = Command::new(rekh)
        .args(["--json", "completions", "bash"])
        .output()
        .expect("Failed to execute rekh completions bash --json");
    assert!(comp_json.status.success());
    let v: serde_json::Value = serde_json::from_slice(&comp_json.stdout).unwrap();
    assert_eq!(v["shell"], "bash");
    assert!(!v["completions"].as_str().unwrap().is_empty());

    let man_json = Command::new(rekh)
        .args(["--json", "man"])
        .output()
        .expect("Failed to execute rekh man --json");
    assert!(man_json.status.success());
    let vm: serde_json::Value = serde_json::from_slice(&man_json.stdout).unwrap();
    assert!(!vm["man"].as_str().unwrap().is_empty());
}
