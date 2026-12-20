//! End-to-end CLI coverage for the next-gen commands: heal, tx, trace, morph, mimic, http,
//! regex, archive, audit-licenses, gif. Each runs the real binary against a temp fixture.

use std::io::{Read, Write};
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

fn out(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn git(root: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap()
        .status;
    assert!(st.success());
}

fn crate_fixture(lib: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), lib).unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-q", "-m", "init"]);
    dir
}

#[test]
fn heal_applies_compiler_suggestion_and_reports() {
    // Passing `&x` where `i32` is expected: rustc suggests removing the borrow (machine-applicable).
    let lib = "fn g(a: i32) -> i32 {\n    a\n}\n\npub fn f(x: i32) -> i32 {\n    g(&x)\n}\n";
    let dir = crate_fixture(lib);
    let o = run(dir.path(), &["heal", "--dry-run"]);
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap(),
        lib
    );
    let o = run(dir.path(), &["heal"]);
    assert!(o.status.success(), "{}", out(&o));
    let src = std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap();
    assert!(src.contains("g(x)"), "suggestion should be applied:\n{src}");
}

#[test]
fn heal_with_custom_check_command_clean() {
    let dir = crate_fixture("pub fn f() {}\n");
    let o = run(dir.path(), &["heal", "--check-cmd", "true"]);
    assert!(o.status.success(), "{}", out(&o));
}

#[test]
fn heal_with_cmd_alias_and_json_clean() {
    let dir = crate_fixture("pub fn f() {}\n");
    let o = run(dir.path(), &["heal", "--cmd", "true", "--json"]);
    assert!(o.status.success(), "{}", out(&o));
    let stdout = String::from_utf8_lossy(&o.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("valid json output");
    assert_eq!(v["success"], true);
    assert_eq!(v["initial_error_count"], 0);
    assert_eq!(v["final_error_count"], 0);
    assert_eq!(v["applied_fixes_count"], 0);
    assert_eq!(v["rolled_back"], false);
    assert!(v["summary"].as_str().unwrap().contains("Auto-Heal Report"));
    assert!(v["applied_fixes"].is_array());
}

#[test]
fn heal_with_cmd_alias_applies_fix_json() {
    let lib = "fn g(a: i32) -> i32 {\n    a\n}\n\npub fn f(x: i32) -> i32 {\n    g(&x)\n}\n";
    let dir = crate_fixture(lib);
    let o = run(
        dir.path(),
        &[
            "heal",
            "--cmd",
            "cargo check --message-format=json --all-targets",
            "--json",
        ],
    );
    assert!(o.status.success(), "{}", out(&o));
    let stdout = String::from_utf8_lossy(&o.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("valid json output");
    assert_eq!(v["success"], true);
    assert!(v["initial_error_count"].as_u64().unwrap() > 0);
    assert_eq!(v["final_error_count"], 0);
    assert!(v["applied_fixes_count"].as_u64().unwrap() > 0);
    assert_eq!(v["rolled_back"], false);
    assert!(v["applied_fixes"].is_array());
}

#[test]
fn tx_dry_run_and_rollback_leave_tree_untouched() {
    let dir = crate_fixture("pub fn f() {}\n");
    let before = std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap();
    let o = run(dir.path(), &["tx", "dry-run"]);
    assert!(o.status.success(), "{}", out(&o));
    let o = run(dir.path(), &["tx", "rollback"]);
    let _ = o; // rollback with an empty log may legitimately report nothing to do
    assert_eq!(
        std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap(),
        before
    );
}

#[test]
fn trace_python_function_restores_source() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = "def f(n):\n    t = 0\n    for i in range(n):\n        t = t + i\n    return t\n";
    std::fs::write(dir.path().join("m.py"), src).unwrap();
    let o = run(
        dir.path(),
        &[
            "trace",
            "m.py::f",
            "--test",
            "python3 -c 'import m; m.f(4)'",
        ],
    );
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("m.py")).unwrap(),
        src
    );
}

#[test]
fn morph_add_param_updates_signature_and_call_sites() {
    let dir = crate_fixture(
        "pub fn greet(name: &str) -> String {\n    format!(\"hi {name}\")\n}\n\npub fn caller() -> String {\n    greet(\"x\")\n}\n",
    );
    assert!(run(dir.path(), &["index"]).status.success());
    let o = run(
        dir.path(),
        &[
            "morph",
            "add-param",
            "greet",
            "--param-name",
            "loud",
            "--param-type",
            "bool",
            "--default-val",
            "false",
        ],
    );
    assert!(o.status.success(), "{}", out(&o));
    let src = std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap();
    assert!(src.contains("loud: bool"), "{src}");
    assert!(src.contains("greet(\"x\", false)"), "{src}");
}

#[test]
fn mimic_clones_pattern() {
    let dir = crate_fixture("pub mod user;\n");
    std::fs::write(
        dir.path().join("src/user.rs"),
        "pub struct User {\n    pub id: u32,\n}\n\npub fn create_user() -> User {\n    User { id: 1 }\n}\n",
    )
    .unwrap();
    let o = run(dir.path(), &["mimic", "user", "order"]);
    assert!(o.status.success(), "{}", out(&o));
    let created = std::fs::read_to_string(dir.path().join("src/order.rs")).unwrap_or_default();
    assert!(
        created.contains("Order") || out(&o).contains("Files created: 1"),
        "{}",
        out(&o)
    );
}

#[test]
fn regex_redos_detection() {
    let dir = tempfile::tempdir().unwrap();
    for (pat, flagged) in [
        ("(a+)+$", true),
        ("(.*)*x", true),
        ("(a|aa)+$", true),
        ("a+b", false),
    ] {
        let o = run(dir.path(), &["regex", "test", pat, "aab", "--check-redos"]);
        assert!(o.status.success(), "{}", out(&o));
        let text = out(&o);
        assert_eq!(
            text.contains("ReDoS Vulnerability"),
            flagged,
            "{pat}: {text}"
        );
    }
}

#[test]
fn archive_list_and_read_zip_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let zpath = dir.path().join("a.zip");
    {
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&zpath).unwrap());
        zw.start_file("inner/hello.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"hello from the archive").unwrap();
        zw.finish().unwrap();
    }
    let o = run(dir.path(), &["archive", "list", "a.zip"]);
    assert!(
        o.status.success() && out(&o).contains("hello.txt"),
        "{}",
        out(&o)
    );
    let o = run(dir.path(), &["archive", "read", "a.zip", "inner/hello.txt"]);
    assert!(out(&o).contains("hello from the archive"), "{}", out(&o));
    assert!(
        !dir.path().join("inner").exists(),
        "nothing extracted to disk"
    );
}

#[test]
fn audit_licenses_flags_denied_license() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("package-lock.json"),
        r#"{"packages":{"node_modules/copyleft":{"version":"1.0.0","license":"GPL-3.0-only"},"node_modules/fine":{"version":"1.0.0","license":"MIT"}}}"#,
    )
    .unwrap();
    let o = run(dir.path(), &["audit-licenses"]);
    let text = out(&o);
    assert!(text.contains("copyleft"), "{text}");
    assert!(!text.contains("| `fine`"), "{text}");
}

#[test]
fn http_redacts_sensitive_headers_and_shapes_json() {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let handle = std::thread::spawn(move || {
        // Bounded wait so a failing client can never hang the suite.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut s = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
                Err(_) => return,
            }
        };
        s.set_nonblocking(false).unwrap();
        let mut buf = [0u8; 2048];
        let _ = s.read(&mut buf);
        let body = r#"{"items":[{"id":1,"name":"a"},{"id":2,"name":"b"}],"total":2}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: session=topsecret\r\nX-Api-Key: k-12345\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        s.write_all(resp.as_bytes()).unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{port}/x");
    let o = run(
        dir.path(),
        &[
            "http",
            "GET",
            &url,
            "-H",
            "Cookie: mine=hunter2",
            "-H",
            "X-Api-Key: abc999",
            "--shape",
        ],
    );
    handle.join().unwrap();
    let text = out(&o);
    assert!(o.status.success(), "{text}");
    for secret in ["topsecret", "k-12345", "hunter2", "abc999"] {
        assert!(!text.contains(secret), "leaked {secret}:\n{text}");
    }
    assert!(text.contains("[REDACTED]"), "{text}");
    assert!(
        text.contains("items"),
        "shape view should name fields:\n{text}"
    );
}

#[test]
fn gif_keyframes_and_filmstrip_decode_all_frames() {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, RgbaImage};
    let dir = tempfile::tempdir().unwrap();
    {
        let mut enc = GifEncoder::new(std::fs::File::create(dir.path().join("a.gif")).unwrap());
        for shade in [0u8, 80, 160, 240] {
            let img = RgbaImage::from_pixel(24, 24, image::Rgba([shade, 0, 255 - shade, 255]));
            enc.encode_frame(Frame::from_parts(
                img,
                0,
                0,
                Delay::from_numer_denom_ms(40, 1),
            ))
            .unwrap();
        }
    }
    let o = run(dir.path(), &["vision", "keyframes", "a.gif"]);
    assert!(out(&o).contains("Frames decoded: 4"), "{}", out(&o));
    let o = run(
        dir.path(),
        &["gif", "filmstrip", "a.gif", "-o", "strip.png"],
    );
    assert!(o.status.success(), "{}", out(&o));
    assert!(dir.path().join("strip.png").exists());
    let mut png = Vec::new();
    std::fs::File::open(dir.path().join("strip.png"))
        .unwrap()
        .read_to_end(&mut png)
        .unwrap();
    assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
}
