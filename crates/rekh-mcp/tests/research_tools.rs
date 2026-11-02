//! In-memory MCP coverage for the six research tools (rekh_prefix_brief, rekh_clusters,
//! rekh_mutate_diff, rekh_localize, rekh_audit_work, rekh_dep_inspect): `tools/list` names and
//! schemas, plus a real `tools/call` per tool against a temp fixture repository.

use scout_mcp::{JsonRpcRequest, McpServer};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

const NEW_TOOLS: [&str; 6] = [
    "rekh_prefix_brief",
    "rekh_clusters",
    "rekh_mutate_diff",
    "rekh_localize",
    "rekh_audit_work",
    "rekh_dep_inspect",
];

const LIB: &str = "pub fn gate(x: i32) -> bool {\n    x > 5\n}\n\npub fn double(x: i32) -> i32 {\n    x * 2\n}\n\npub fn classify(x: i32) -> &'static str {\n    if gate(x) {\n        \"big\"\n    } else {\n        \"small\"\n    }\n}\n";
const TESTS: &str = "use fx::*;\n\n#[test]\nfn gate_works() {\n    assert!(gate(6));\n    assert!(!gate(1));\n}\n\n#[test]\nfn double_works() {\n    assert_eq!(double(2), 4);\n}\n\n#[test]\nfn classify_works() {\n    assert_eq!(classify(9), \"big\");\n}\n";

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
    std::fs::create_dir_all(r.join("tests")).unwrap();
    std::fs::write(
        r.join("Cargo.toml"),
        "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(r.join(".gitignore"), "target\n.scout\n.rekh\nCargo.lock\n").unwrap();
    std::fs::write(r.join("src/lib.rs"), LIB).unwrap();
    std::fs::write(r.join("tests/basic.rs"), TESTS).unwrap();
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

fn tokens(s: &str) -> usize {
    scout_pack::tokens::count(s)
}

#[test]
fn tools_list_has_41_tools_including_the_six_research_tools() {
    let server = McpServer::new(std::env::temp_dir());
    let result = request(&server, "tools/list", json!({}));
    let tools = result["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 41);
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), names.len(), "duplicate tool names");
    for n in NEW_TOOLS {
        let t = tools
            .iter()
            .find(|t| t["name"] == n)
            .unwrap_or_else(|| panic!("missing {n}"));
        assert_eq!(t["inputSchema"]["type"], "object", "{n}");
        assert!(!t["description"].as_str().unwrap().is_empty(), "{n}");
    }
    for n in &names {
        assert!(n.starts_with("rekh_"), "{n}");
    }
}

#[test]
fn clusters_tool_honours_budget_and_confidence() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (err, text) = call(&server, "rekh_clusters", json!({ "budget": 300 }));
    assert!(!err, "{text}");
    assert!(text.contains("Architectural clusters"), "{text}");
    assert!(tokens(&text) <= 300);
    let (err, text) = call(&server, "rekh_clusters", json!({ "min_confidence": 5.0 }));
    assert!(err, "{text}");
}

#[test]
fn audit_work_tool_flags_stub_and_records_green_via_rekh_run() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let (err, text) = call(&server, "rekh_audit_work", json!({}));
    assert!(!err, "{text}");
    assert!(text.contains("PASS"), "{text}");

    std::fs::write(
        dir.path().join("src/lib.rs"),
        format!("{LIB}\npub fn later() -> i32 {{\n    todo!()\n}}\n"),
    )
    .unwrap();
    let (err, text) = call(&server, "rekh_audit_work", json!({ "budget": 200 }));
    assert!(!err, "{text}");
    assert!(
        text.contains("FAIL") && text.contains("placeholder"),
        "{text}"
    );
    assert!(tokens(&text) <= 200);

    // A fresh green `rekh_run cargo test` clears the staleness finding but not the stub.
    let (err, run_text) = call(
        &server,
        "rekh_run",
        json!({ "command": "cargo test", "no_cache": true }),
    );
    assert!(!err, "{run_text}");
    let (_, text) = call(&server, "rekh_audit_work", json!({ "strict": true }));
    assert!(text.contains("placeholder"), "{text}");
    assert!(!text.contains("no green test run"), "{text}");
    assert!(!text.contains("after the last green test run"), "{text}");
}

#[test]
fn mutate_diff_tool_reports_survivors_and_restores_tree() {
    let dir = fixture();
    let r = dir.path();
    std::fs::write(
        r.join("src/lib.rs"),
        format!("{LIB}\npub fn within(x: i32) -> bool {{\n    x >= 10\n}}\n"),
    )
    .unwrap();
    std::fs::write(
        r.join("tests/basic.rs"),
        format!("{TESTS}\n#[test]\nfn within_works() {{\n    assert!(within(20));\n}}\n"),
    )
    .unwrap();
    git(r, &["add", "-N", "."]);
    let before = std::fs::read_to_string(r.join("src/lib.rs")).unwrap();
    let server = McpServer::new(r.to_path_buf());
    let (err, text) = call(
        &server,
        "rekh_mutate_diff",
        json!({ "max_mutants": 4, "budget": 400 }),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("Mutation score") && text.contains("within"),
        "{text}"
    );
    assert!(tokens(&text) <= 400);
    assert_eq!(
        std::fs::read_to_string(r.join("src/lib.rs")).unwrap(),
        before
    );
}

#[test]
fn localize_tool_ranks_suspects_and_validates_input() {
    let dir = fixture();
    let r = dir.path();
    let buggy = LIB.replace("x > 5", "x > 50");
    std::fs::write(r.join("src/lib.rs"), &buggy).unwrap();
    let server = McpServer::new(r.to_path_buf());
    let (err, text) = call(
        &server,
        "rekh_localize",
        json!({ "test": "gate_works", "budget": 500 }),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("Fault suspects") && text.contains("src/lib.rs"),
        "{text}"
    );
    assert!(tokens(&text) <= 500);
    assert_eq!(
        std::fs::read_to_string(r.join("src/lib.rs")).unwrap(),
        buggy
    );

    let (err, text) = call(&server, "rekh_localize", json!({}));
    assert!(err && text.contains("missing test"), "{text}");
    let (err, text) = call(
        &server,
        "rekh_localize",
        json!({ "test": "x", "targets": ["nofn"] }),
    );
    assert!(err && text.contains("path/to/file.ext::function"), "{text}");
}

#[test]
fn dep_inspect_tool_reads_locked_source_offline() {
    let dir = fixture();
    let r = dir.path();
    std::fs::write(
        r.join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"widgets\"\nversion = \"2.0.1\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
    )
    .unwrap();
    let home = r.join("cargo_home");
    let src = home.join("registry/src/index.crates.io-abc/widgets-2.0.1/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("lib.rs"),
        "/// Builds a widget.\npub fn make_widget(id: u32) -> u32 {\n    id + 2000\n}\n",
    )
    .unwrap();
    let server = McpServer::new(r.to_path_buf());
    let (err, text) = call(
        &server,
        "rekh_dep_inspect",
        json!({ "package": "widgets::make_widget", "budget": 400, "cargo_home": home }),
    );
    assert!(!err, "{text}");
    assert!(
        text.contains("pub fn make_widget(id: u32) -> u32"),
        "{text}"
    );
    assert!(text.contains("/// Builds a widget."), "{text}");
    assert!(tokens(&text) <= 400);
    let (err, text) = call(&server, "rekh_dep_inspect", json!({ "package": "nope_zz" }));
    assert!(
        err && text.contains("not found in any supported lockfile"),
        "{text}"
    );
    let (err, _) = call(
        &server,
        "rekh_dep_inspect",
        json!({ "package": "widgets", "ecosystem": "cobol" }),
    );
    assert!(err);
}

#[test]
fn prefix_brief_tool_locks_on_second_call_within_budget() {
    let dir = fixture();
    let server = McpServer::new(dir.path().to_path_buf());
    let args = json!({ "task": "explore gate", "session": "mcp1", "budget": 1500 });
    let (err, first) = call(&server, "rekh_prefix_brief", args.clone());
    assert!(!err, "{first}");
    assert!(first.contains("cache-lock: rebuilt"), "{first}");
    assert!(tokens(&first) <= 1500);
    let (err, second) = call(&server, "rekh_prefix_brief", args);
    assert!(!err, "{second}");
    assert!(second.contains("cache-lock: locked"), "{second}");
    assert!(second.contains("Turn 2 Delta Ledger"), "{second}");
    assert!(tokens(&second) <= 1500);

    let (err, text) = call(&server, "rekh_prefix_brief", json!({ "task": "x" }));
    assert!(err && text.contains("missing session"), "{text}");
}
