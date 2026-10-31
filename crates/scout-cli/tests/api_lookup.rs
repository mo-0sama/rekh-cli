use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn scout(root: &Path, cargo_home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scout"));
    c.args(["--root", root.to_str().unwrap()])
        .env("SCOUT_STORE", root.join(".scout"))
        .env("CARGO_HOME", cargo_home);
    c
}

#[test]
fn test_api_lookup_with_fake_cargo_home() {
    let d = tempdir().unwrap();
    let root = d.path();

    let cargo_home_dir = tempdir().unwrap();
    let cargo_home = cargo_home_dir.path();

    // Create fake registry structure
    let reg_dir = cargo_home
        .join("registry")
        .join("src")
        .join("index.crates.io-mockhash")
        .join("fast_algo-1.4.2");
    let src_dir = reg_dir.join("src");
    fs::create_dir_all(&src_dir).unwrap();

    let crate_code = r#"
//! Fast algorithms library.

/// Compute fast hash of buffer with seed.
///
/// # Example
/// ```
/// let h = fast_algo::hash_fast("data", 42);
/// ```
pub fn hash_fast<'a>(input: &'a str, seed: u64) -> u64 {
    seed ^ (input.len() as u64)
}

pub struct HashEngine;
"#;
    fs::write(src_dir.join("lib.rs"), crate_code).unwrap();

    // Create Cargo.lock in workspace root
    let lock_content = r#"
version = 3

[[package]]
name = "fast_algo"
version = "1.4.2"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
    fs::write(root.join("Cargo.lock"), lock_content).unwrap();

    // Execute `scout api fast_algo::hash_fast`
    let mut cmd = scout(root, cargo_home);
    cmd.args(["api", "fast_algo::hash_fast"]);
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(stdout.contains("fast_algo 1.4.2"));
    assert!(stdout.contains("src/lib.rs"));
    assert!(stdout.contains("pub fn hash_fast<'a>(input: &'a str, seed: u64) -> u64"));
    assert!(stdout.contains("Compute fast hash of buffer with seed."));
    assert!(stdout.contains("[source:"));
}

#[test]
fn test_api_lookup_json_format() {
    let d = tempdir().unwrap();
    let root = d.path();

    let cargo_home_dir = tempdir().unwrap();
    let cargo_home = cargo_home_dir.path();

    let reg_dir = cargo_home
        .join("registry")
        .join("src")
        .join("index.crates.io-mockhash")
        .join("crypto_utils-0.9.0");
    let src_dir = reg_dir.join("src");
    fs::create_dir_all(&src_dir).unwrap();

    let code = r#"
/// Verify signature token against public key bytes.
pub fn verify_signature(token: &str, key: &[u8]) -> bool {
    true
}
"#;
    fs::write(src_dir.join("lib.rs"), code).unwrap();

    let lock_content = r#"
version = 3

[[package]]
name = "crypto_utils"
version = "0.9.0"
"#;
    fs::write(root.join("Cargo.lock"), lock_content).unwrap();

    let mut cmd = scout(root, cargo_home);
    cmd.args(["--json", "api", "crypto_utils::verify_signature"]);
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);

    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(val["package"], "crypto_utils");
    assert_eq!(val["version"], "0.9.0");
    assert_eq!(val["items"][0]["file"], "src/lib.rs");
    assert!(val["items"][0]["signature"]
        .as_str()
        .unwrap()
        .contains("pub fn verify_signature"));
}

#[test]
fn api_lookup_refuses_names_that_climb_out_of_dependency_dirs() {
    let d = tempdir().unwrap();
    let root = d.path().join("ws");
    fs::create_dir_all(root.join("node_modules")).unwrap();
    let secret = d.path().join("secret");
    fs::create_dir_all(&secret).unwrap();
    fs::write(
        secret.join("leak.d.ts"),
        "export function leaked(): void;\n",
    )
    .unwrap();
    let home = tempdir().unwrap();

    for name in ["../../secret::leaked", "../secret", "/etc", "a\\b"] {
        let out = scout(&root, home.path())
            .args(["api", name])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{name} was accepted");
        let all = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(!all.contains("leaked"), "{name} leaked file content: {all}");
    }
}

#[test]
fn api_lookup_does_not_follow_symlinks_out_of_a_package() {
    let d = tempdir().unwrap();
    let root = d.path().join("ws");
    let pkg = root.join("node_modules").join("lib");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(pkg.join("index.d.ts"), "export function inside(): void;\n").unwrap();
    let outside = d.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("x.d.ts"), "export function escaped(): void;\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, pkg.join("link")).unwrap();
    let home = tempdir().unwrap();

    let out = scout(&root, home.path())
        .args(["api", "lib::escaped"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("escaped(): void"), "{text}");
}

#[test]
fn api_lookup_rust_prefix_does_not_match_sibling_crates() {
    let d = tempdir().unwrap();
    let home = tempdir().unwrap();
    let reg = home.path().join("registry/src/idx");
    for (dir, f) in [
        ("foo-derive-9.9.9", "derive_only"),
        ("foo-1.0.0", "real_item"),
    ] {
        let src = reg.join(dir).join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("lib.rs"), format!("pub fn {f}() {{}}\n")).unwrap();
    }
    let out = scout(d.path(), home.path())
        .args(["api", "foo::real_item"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("real_item") && text.contains("1.0.0"),
        "{text}"
    );
    assert!(!text.contains("derive_only"), "{text}");
}

#[test]
fn api_lookup_reports_python_dist_version_and_npm_lock_mismatch() {
    let d = tempdir().unwrap();
    let root = d.path();
    let home = tempdir().unwrap();

    // Python: version comes from the dist-info directory, not a placeholder.
    let sp = root.join(".venv/lib/python3.12/site-packages");
    fs::create_dir_all(sp.join("widgetlib")).unwrap();
    fs::create_dir_all(sp.join("zzz-1.0.dist-info")).unwrap();
    fs::create_dir_all(sp.join("widgetlib-2.4.1.dist-info")).unwrap();
    fs::write(
        sp.join("widgetlib/__init__.py"),
        "def build_widget(size):\n    \"\"\"Build one.\"\"\"\n    return size\n",
    )
    .unwrap();
    let out = scout(root, home.path())
        .args(["api", "widgetlib.build_widget", "--lang", "py"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("2.4.1"), "{text}");

    // npm: installed 1.0.0 but the lockfile pins 2.0.0 -> warning.
    let pkg = root.join("node_modules/tinylib");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(pkg.join("package.json"), r#"{"version":"1.0.0"}"#).unwrap();
    fs::write(pkg.join("index.d.ts"), "export function tiny(): void;\n").unwrap();
    fs::write(
        root.join("package-lock.json"),
        r#"{"packages":{"node_modules/tinylib":{"version":"2.0.0"}}}"#,
    )
    .unwrap();
    let out = scout(root, home.path())
        .args(["api", "tinylib::tiny", "--lang", "ts"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("warning: installed tinylib 1.0.0 differs"),
        "{text}"
    );
}
