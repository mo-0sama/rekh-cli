use std::fs;
use std::process::Command;
use tempfile::tempdir;

#[test]
fn test_budget_precedence_order() {
    let scout = env!("CARGO_BIN_EXE_scout");
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    // Init git repo
    let git_init = Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .expect("git init");
    assert!(git_init.status.success());
    fs::write(root.join("lib.rs"), "pub fn demo() {}").unwrap();

    // Index so brief read-only can run
    let idx = Command::new(scout)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("scout index");
    assert!(idx.status.success());

    // 1. Built-in default (no flag, no env, no scout.toml) -> 4000
    let out1 = Command::new(scout)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("scout brief default");
    assert!(
        out1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let v1: serde_json::Value = serde_json::from_slice(&out1.stdout).expect("valid json");
    assert_eq!(
        v1["stats"]["budget"], 4000,
        "Should use built-in default budget 4000"
    );

    // 2. scout.toml ([budgets] brief = 2222) -> 2222
    fs::write(root.join("scout.toml"), "[budgets]\nbrief = 2222\n").unwrap();
    let out2 = Command::new(scout)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("scout brief scout.toml");
    assert!(out2.status.success());
    let v2: serde_json::Value = serde_json::from_slice(&out2.stdout).expect("valid json");
    assert_eq!(
        v2["stats"]["budget"], 2222,
        "scout.toml should override built-in default"
    );

    // 3. Env var (SCOUT_BUDGET_BRIEF=3333) -> 3333 overrides scout.toml
    let out3 = Command::new(scout)
        .env("SCOUT_BUDGET_BRIEF", "3333")
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("scout brief env var");
    assert!(out3.status.success());
    let v3: serde_json::Value = serde_json::from_slice(&out3.stdout).expect("valid json");
    assert_eq!(
        v3["stats"]["budget"], 3333,
        "Env var should override scout.toml"
    );

    // 4. CLI flag (--budget 1111) -> 1111 overrides env var and scout.toml
    let out4 = Command::new(scout)
        .env("SCOUT_BUDGET_BRIEF", "3333")
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
            "--budget",
            "1111",
        ])
        .output()
        .expect("scout brief cli flag");
    assert!(out4.status.success());
    let v4: serde_json::Value = serde_json::from_slice(&out4.stdout).expect("valid json");
    assert_eq!(
        v4["stats"]["budget"], 1111,
        "CLI flag should override everything"
    );
}

#[test]
fn test_ignored_files_absent_from_search() {
    let scout = env!("CARGO_BIN_EXE_scout");
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    // Init git repo
    let git_init = Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .expect("git init");
    assert!(git_init.status.success());

    // Create allowed file and ignored file
    fs::write(
        root.join("public_feature.rs"),
        "pub fn zeta_visible_func() {\n    println!(\"public\");\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("secret_feature.rs"),
        "pub fn zeta_secret_func() {\n    println!(\"secret\");\n}\n",
    )
    .unwrap();

    // 1. First index without .scoutignore to verify secret_feature.rs is normally searchable
    let idx1 = Command::new(scout)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("scout index 1");
    assert!(idx1.status.success());

    let s1 = Command::new(scout)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_secret_func",
        ])
        .output()
        .expect("scout search 1");
    assert!(s1.status.success());
    let v1: serde_json::Value = serde_json::from_slice(&s1.stdout).expect("json");
    let items1 = v1["items"].as_array().unwrap();
    assert!(
        !items1.is_empty(),
        "Should initially find secret before ignore"
    );

    // 2. Add .scoutignore ignoring secret_feature.rs
    fs::write(root.join(".scoutignore"), "secret_feature.rs\n").unwrap();

    // Re-index
    let idx2 = Command::new(scout)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("scout index 2");
    assert!(idx2.status.success());

    // Search for public feature - should be found
    let s_pub = Command::new(scout)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_visible_func",
        ])
        .output()
        .expect("scout search public");
    assert!(s_pub.status.success());
    let v_pub: serde_json::Value = serde_json::from_slice(&s_pub.stdout).expect("json");
    let items_pub = v_pub["items"].as_array().unwrap();
    assert!(!items_pub.is_empty(), "Public file must be found");

    // Search for ignored secret feature - MUST NOT be found
    let s_sec = Command::new(scout)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_secret_func",
        ])
        .output()
        .expect("scout search secret");
    assert!(s_sec.status.success());
    let v_sec: serde_json::Value = serde_json::from_slice(&s_sec.stdout).expect("json");
    let items_sec = v_sec["items"].as_array().unwrap();
    assert!(
        items_sec.is_empty(),
        "Ignored file secret_feature.rs must be absent from search results!"
    );

    // 3. Test scout.toml [index] ignore = ["custom_secret.rs"]
    fs::write(
        root.join("custom_secret.rs"),
        "pub fn zeta_custom_token() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("scout.toml"),
        "[index]\nignore = [\"custom_secret.rs\"]\n",
    )
    .unwrap();

    let idx3 = Command::new(scout)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("scout index 3");
    assert!(idx3.status.success());

    let s_custom = Command::new(scout)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_custom_token",
        ])
        .output()
        .expect("scout search custom");
    assert!(s_custom.status.success());
    let v_custom: serde_json::Value = serde_json::from_slice(&s_custom.stdout).expect("json");
    let items_custom = v_custom["items"].as_array().unwrap();
    assert!(
        items_custom.is_empty(),
        "scout.toml [index] ignore file must be absent from search results!"
    );
}
