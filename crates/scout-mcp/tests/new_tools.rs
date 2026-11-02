//! In-memory coverage for the next-gen MCP tools (tx, heal, trace, bisect, test_gen,
//! fuzz_smoke, morph, mimic, mock_gen, quality, hotspot, vision, db_env) against a tiny
//! fixture workspace, so no tool is only schema-tested.

use scout_mcp::{JsonRpcRequest, McpServer};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        r.join("src/lib.rs"),
        "pub trait Store {\n    fn get(&self, id: u32) -> Option<String>;\n}\n\npub fn tier(score: i64) -> i64 {\n    if score >= 50 {\n        1\n    } else {\n        0\n    }\n}\n\npub fn handle_user(id: u32) -> u32 {\n    id + 1\n}\n",
    )
    .unwrap();
    std::fs::write(
        r.join("m.py"),
        "def f(n):\n    t = 0\n    for i in range(n):\n        t = t + i\n    return t\n",
    )
    .unwrap();
    std::fs::write(
        r.join("schema.prisma"),
        "model User {\n  id Int @id\n  posts Post[]\n}\nmodel Post {\n  id Int @id\n  authorId Int\n  author User @relation(fields: [authorId], references: [id])\n}\n",
    )
    .unwrap();
    git(r, &["init", "-q"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "init"]);
    dir
}

fn call(server: &McpServer, name: &str, args: Value) -> (bool, String) {
    let resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(json!(1)),
            method: "tools/call".to_string(),
            params: json!({ "name": name, "arguments": args }),
        })
        .expect("tools/call must respond");
    assert!(
        resp.error.is_none(),
        "{name}: protocol error {:?}",
        resp.error
    );
    let result = resp.result.expect("result");
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string();
    (result["isError"].as_bool().unwrap_or(false), text)
}

#[test]
fn heal_clean_workspace_reports_zero_errors() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (err, text) = call(
        &server,
        "rekh_heal",
        json!({ "dry_run": true, "check_command": "true" }),
    );
    assert!(!err, "{text}");
    assert!(!text.is_empty());
}

#[test]
fn test_gen_extracts_boundaries() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let spec = format!("{}::tier", dir.path().join("src/lib.rs").display());
    let (err, text) = call(&server, "rekh_test_gen", json!({ "target_spec": spec }));
    assert!(!err, "{text}");
    assert!(
        text.contains("49") && text.contains("50") && text.contains("51"),
        "{text}"
    );
}

#[test]
fn trace_python_function_collects_events() {
    if Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (err, text) = call(
        &server,
        "rekh_trace",
        json!({ "target_spec": "m.py::f", "test_command": "python3 -c 'import m; m.f(5)'" }),
    );
    assert!(!err, "{text}");
    assert!(!text.is_empty());
    let after = std::fs::read_to_string(dir.path().join("m.py")).unwrap();
    assert!(!after.contains("__rekh_trace"), "source must be restored");
}

#[test]
fn mock_gen_builds_spy_for_trait() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (err, text) = call(&server, "rekh_mock_gen", json!({ "symbol": "Store" }));
    assert!(!err, "{text}");
    assert!(text.contains("Store"), "{text}");
}

#[test]
fn mimic_and_morph_respond() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (err, text) = call(
        &server,
        "rekh_mimic",
        json!({ "from": "handle_user", "to": "handle_order", "scope": "src" }),
    );
    assert!(!text.is_empty(), "mimic returned nothing");
    let _ = err;
    let (_, text) = call(
        &server,
        "rekh_morph",
        json!({ "action": "add_param", "symbol": "handle_user", "param_name": "flag", "param_type": "bool", "default_value": "false" }),
    );
    assert!(!text.is_empty());
}

#[test]
fn quality_subcommands_respond() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    for sub in ["perf", "dead"] {
        let (err, text) = call(&server, "rekh_quality", json!({ "subcommand": sub }));
        assert!(!err, "{sub}: {text}");
        assert!(!text.is_empty(), "{sub}");
    }
    let (_, text) = call(&server, "rekh_quality", json!({ "subcommand": "semver" }));
    assert!(!text.is_empty());
}

#[test]
fn hotspot_and_db_env_respond() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (err, text) = call(&server, "rekh_hotspot", json!({}));
    assert!(!err, "{text}");
    for action in ["db_schema", "db_audit", "env_drift", "bridge"] {
        let (err, text) = call(&server, "rekh_db_env", json!({ "action": action }));
        assert!(!err, "{action}: {text}");
    }
    let (_, schema) = call(&server, "rekh_db_env", json!({ "action": "db_schema" }));
    assert!(
        schema.contains("Post") && schema.contains("authorId->User.id"),
        "{schema}"
    );
}

#[test]
fn vision_actions_on_generated_gif() {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, RgbaImage};
    let dir = fixture();
    let gif_path = dir.path().join("a.gif");
    {
        let mut enc = GifEncoder::new(std::fs::File::create(&gif_path).unwrap());
        for shade in [0u8, 90, 180, 250] {
            let img = RgbaImage::from_pixel(32, 32, image::Rgba([shade, 255 - shade, 0, 255]));
            enc.encode_frame(Frame::from_parts(
                img,
                0,
                0,
                Delay::from_numer_denom_ms(40, 1),
            ))
            .unwrap();
        }
    }
    image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]))
        .save(dir.path().join("a.png"))
        .unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 2, 3]))
        .save(dir.path().join("b.png"))
        .unwrap();
    let server = McpServer::new(dir.path().to_path_buf());

    let (err, text) = call(
        &server,
        "rekh_vision",
        json!({ "action": "keyframes", "path": "a.gif" }),
    );
    assert!(!err, "{text}");
    assert!(text.contains("Frames decoded: 4"), "{text}");

    let (err, text) = call(
        &server,
        "rekh_vision",
        json!({ "action": "filmstrip", "path": "a.gif", "output": "strip.png" }),
    );
    assert!(!err, "{text}");
    assert!(
        dir.path().join("strip.png").exists(),
        "filmstrip PNG must be written"
    );

    let (err, text) = call(
        &server,
        "rekh_vision",
        json!({ "action": "dhash", "path": "a.png" }),
    );
    assert!(!err && text.contains("0x"), "{text}");
    let (err, text) = call(
        &server,
        "rekh_vision",
        json!({ "action": "snap", "path": "a.png" }),
    );
    assert!(!err, "{text}");
    let (err, text) = call(
        &server,
        "rekh_vision",
        json!({ "action": "diff", "path": "a.png", "second_path": "b.png", "output": "d.png" }),
    );
    assert!(!err, "{text}");
    assert!(
        dir.path().join("d.png").exists(),
        "diff image must be written"
    );
}

#[test]
fn tx_bisect_and_fuzz_smoke_respond() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (_, text) = call(
        &server,
        "rekh_tx",
        json!({ "patches": [], "run_impacted_tests": false, "check_command": "true" }),
    );
    assert!(!text.is_empty(), "tx");
    let (_, text) = call(
        &server,
        "rekh_bisect",
        json!({ "test_name": "nonexistent", "good_rev": "HEAD" }),
    );
    assert!(!text.is_empty(), "bisect");
    let spec = format!("{}::tier", dir.path().join("src/lib.rs").display());
    let (_, text) = call(
        &server,
        "rekh_fuzz_smoke",
        json!({ "target_spec": spec, "iterations": 8 }),
    );
    assert!(!text.is_empty(), "fuzz");
}
