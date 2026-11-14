use rekh_mcp::{JsonRpcRequest, McpServer};
use serde_json::{json, Value};
use std::fs;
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
    fs::create_dir_all(r.join("src")).unwrap();
    fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        r.join("src/lib.rs"),
        "pub fn calc(x: i32) -> i32 {\n    x + 1\n}\n",
    )
    .unwrap();
    git(r, &["init", "-q"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "init"]);
    dir
}

fn request(server: &McpServer, method: &str, params: Value) -> Value {
    let resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(json!(1)),
            method: method.to_string(),
            params,
        })
        .expect("must respond");
    assert!(resp.error.is_none(), "{method}: {:?}", resp.error);
    resp.result.expect("result")
}

fn call(server: &McpServer, name: &str, args: Value) -> (bool, String) {
    let result = request(
        server,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    (
        result["isError"].as_bool().unwrap_or(false),
        result["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_string(),
    )
}

#[test]
fn test_mcp_edit_tool_happy_and_error_path() {
    let fix = fixture();
    let root = fix.path();
    let server = McpServer::new(root.to_path_buf());

    // 1. Happy path: edit body
    let (is_err, text) = call(
        &server,
        "rekh_edit",
        json!({
            "target": "src/lib.rs::calc",
            "op": "replace-body",
            "content": "x * 10"
        }),
    );
    assert!(!is_err, "edit failed: {text}");
    assert!(text.contains("edited src/lib.rs::calc"));

    let content = fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert!(content.contains("x * 10"));

    // 2. Error path: stale handle
    let (is_err, err_text) = call(
        &server,
        "rekh_edit",
        json!({
            "target": "src/lib.rs::calc",
            "op": "replace-body",
            "content": "x * 20",
            "expect": "h:000000000000"
        }),
    );
    assert!(is_err, "expected error on stale handle");
    assert!(err_text.contains("symbol changed since it was read"));

    // 3. Error path: syntax error
    let (is_err, _) = call(
        &server,
        "rekh_edit",
        json!({
            "target": "src/lib.rs::calc",
            "op": "replace-body",
            "content": "invalid {{{ syntax"
        }),
    );
    assert!(is_err, "expected error on invalid syntax");
}
