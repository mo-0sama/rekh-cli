use std::fs;
use std::process::Command;
use tempfile::tempdir;

#[test]
fn test_budget_precedence_order() {
    let rekh = env!("CARGO_BIN_EXE_rekh");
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
    let idx = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("rekh index");
    assert!(idx.status.success());

    // 1. Built-in default (no flag, no env, no rekh.toml) -> 4000
    let out1 = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("rekh brief default");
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

    // 2. rekh.toml ([budgets] brief = 2222) -> 2222
    fs::write(root.join("rekh.toml"), "[budgets]\nbrief = 2222\n").unwrap();
    let out2 = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("rekh brief rekh.toml");
    assert!(out2.status.success());
    let v2: serde_json::Value = serde_json::from_slice(&out2.stdout).expect("valid json");
    assert_eq!(
        v2["stats"]["budget"], 2222,
        "rekh.toml should override built-in default"
    );

    // 3. Env var (REKH_BUDGET_BRIEF=3333) -> 3333 overrides rekh.toml
    let out3 = Command::new(rekh)
        .env("REKH_BUDGET_BRIEF", "3333")
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("rekh brief env var");
    assert!(out3.status.success());
    let v3: serde_json::Value = serde_json::from_slice(&out3.stdout).expect("valid json");
    assert_eq!(
        v3["stats"]["budget"], 3333,
        "Env var should override rekh.toml"
    );

    // 4. CLI flag (--budget 1111) -> 1111 overrides env var and rekh.toml
    let out4 = Command::new(rekh)
        .env("REKH_BUDGET_BRIEF", "3333")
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
        .expect("rekh brief cli flag");
    assert!(out4.status.success());
    let v4: serde_json::Value = serde_json::from_slice(&out4.stdout).expect("valid json");
    assert_eq!(
        v4["stats"]["budget"], 1111,
        "CLI flag should override everything"
    );
}

#[test]
fn test_ignored_files_absent_from_search() {
    let rekh = env!("CARGO_BIN_EXE_rekh");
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

    // 1. First index without .rekhignore to verify secret_feature.rs is normally searchable
    let idx1 = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("rekh index 1");
    assert!(idx1.status.success());

    let s1 = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_secret_func",
        ])
        .output()
        .expect("rekh search 1");
    assert!(s1.status.success());
    let v1: serde_json::Value = serde_json::from_slice(&s1.stdout).expect("json");
    let items1 = v1["items"].as_array().unwrap();
    assert!(
        !items1.is_empty(),
        "Should initially find secret before ignore"
    );

    // 2. Add .rekhignore ignoring secret_feature.rs
    fs::write(root.join(".rekhignore"), "secret_feature.rs\n").unwrap();

    // Re-index
    let idx2 = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("rekh index 2");
    assert!(idx2.status.success());

    // Search for public feature - should be found
    let s_pub = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_visible_func",
        ])
        .output()
        .expect("rekh search public");
    assert!(s_pub.status.success());
    let v_pub: serde_json::Value = serde_json::from_slice(&s_pub.stdout).expect("json");
    let items_pub = v_pub["items"].as_array().unwrap();
    assert!(!items_pub.is_empty(), "Public file must be found");

    // Search for ignored secret feature - MUST NOT be found
    let s_sec = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_secret_func",
        ])
        .output()
        .expect("rekh search secret");
    assert!(s_sec.status.success());
    let v_sec: serde_json::Value = serde_json::from_slice(&s_sec.stdout).expect("json");
    let items_sec = v_sec["items"].as_array().unwrap();
    assert!(
        items_sec.is_empty(),
        "Ignored file secret_feature.rs must be absent from search results!"
    );

    // 3. Test rekh.toml [index] ignore = ["custom_secret.rs"]
    fs::write(
        root.join("custom_secret.rs"),
        "pub fn zeta_custom_token() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("rekh.toml"),
        "[index]\nignore = [\"custom_secret.rs\"]\n",
    )
    .unwrap();

    let idx3 = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("rekh index 3");
    assert!(idx3.status.success());

    let s_custom = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "zeta_custom_token",
        ])
        .output()
        .expect("rekh search custom");
    assert!(s_custom.status.success());
    let v_custom: serde_json::Value = serde_json::from_slice(&s_custom.stdout).expect("json");
    let items_custom = v_custom["items"].as_array().unwrap();
    assert!(
        items_custom.is_empty(),
        "rekh.toml [index] ignore file must be absent from search results!"
    );
}

#[test]
fn test_legacy_scout_toml_and_scoutignore_fallback() {
    let rekh = env!("CARGO_BIN_EXE_rekh");
    let dir = tempdir().expect("create temp dir");
    let root = dir.path();

    let git_init = Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .expect("git init");
    assert!(git_init.status.success());

    fs::write(root.join("lib.rs"), "pub fn demo() {}").unwrap();
    fs::write(
        root.join("legacy_secret.rs"),
        "pub fn legacy_secret_func() {}",
    )
    .unwrap();

    // 1. scout.toml fallback: sets budget to 2500 when rekh.toml is absent
    fs::write(root.join("scout.toml"), "[budgets]\nbrief = 2500\n").unwrap();
    // 2. .scoutignore fallback: ignores legacy_secret.rs
    fs::write(root.join(".scoutignore"), "legacy_secret.rs\n").unwrap();

    let idx = Command::new(rekh)
        .args(["--root", root.to_str().unwrap(), "index"])
        .output()
        .expect("rekh index");
    assert!(idx.status.success());

    let brief_out = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("rekh brief scout.toml");
    assert!(brief_out.status.success());
    let brief_val: serde_json::Value =
        serde_json::from_slice(&brief_out.stdout).expect("valid json");
    assert_eq!(
        brief_val["stats"]["budget"], 2500,
        "scout.toml should be honoured when rekh.toml is absent"
    );

    // Verify .scoutignore filtered legacy_secret.rs
    let search_out = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "search",
            "legacy_secret_func",
        ])
        .output()
        .expect("rekh search legacy secret");
    assert!(search_out.status.success());
    let search_val: serde_json::Value = serde_json::from_slice(&search_out.stdout).expect("json");
    let items = search_val["items"].as_array().unwrap();
    assert!(
        items.is_empty(),
        ".scoutignore should filter legacy_secret.rs from search results"
    );

    // 3. Adding rekh.toml overrides scout.toml
    fs::write(root.join("rekh.toml"), "[budgets]\nbrief = 3500\n").unwrap();
    let brief_override = Command::new(rekh)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--json",
            "brief",
            "explore repo",
            "--read-only",
        ])
        .output()
        .expect("rekh brief rekh.toml override");
    assert!(brief_override.status.success());
    let val_override: serde_json::Value =
        serde_json::from_slice(&brief_override.stdout).expect("valid json");
    assert_eq!(
        val_override["stats"]["budget"], 3500,
        "rekh.toml must override legacy scout.toml"
    );
}
