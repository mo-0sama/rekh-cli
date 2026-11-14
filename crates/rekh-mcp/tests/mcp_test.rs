use rekh_core::find_root;
use rekh_mcp::{JsonRpcRequest, McpServer};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
fn test_mcp_in_memory_flow() {
    let cwd = std::env::current_dir().unwrap();
    let root = find_root(&cwd);
    let server = McpServer::new(root);

    // 1. Initialize
    let init_req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(json!(1)),
        method: "initialize".to_string(),
        params: json!({}),
    };
    let resp = server
        .handle_request(init_req)
        .expect("must respond to initialize");
    assert_eq!(resp.id, Some(json!(1)));
    let result = resp.result.expect("result must be present");
    assert_eq!(result["serverInfo"]["name"], "rekh");

    // 2. Tools list
    let list_req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(json!(2)),
        method: "tools/list".to_string(),
        params: json!({}),
    };
    let resp = server
        .handle_request(list_req)
        .expect("must respond to tools/list");
    let result = resp.result.expect("result must be present");
    let tools = result["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 43);

    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(tool_names.contains(&"rekh_edit"));
    assert!(tool_names.contains(&"rekh_handoff"));
    assert!(tool_names.contains(&"rekh_search"));
    assert!(tool_names.contains(&"rekh_api"));
    assert!(tool_names.contains(&"rekh_map"));
    assert!(tool_names.contains(&"rekh_run"));
    assert!(tool_names.contains(&"rekh_brief"));
    assert!(tool_names.contains(&"rekh_expand"));
    assert!(tool_names.contains(&"rekh_web_search"));
    assert!(tool_names.contains(&"rekh_web_fetch"));
    assert!(tool_names.contains(&"rekh_recall"));
    assert!(tool_names.contains(&"rekh_remember"));
    assert!(tool_names.contains(&"rekh_slice"));
    assert!(tool_names.contains(&"rekh_impact"));
    assert!(tool_names.contains(&"rekh_graph"));
    assert!(tool_names.contains(&"rekh_patch"));
    assert!(tool_names.contains(&"rekh_contracts"));
    assert!(tool_names.contains(&"rekh_merge"));
    assert!(tool_names.contains(&"rekh_outline"));
    assert!(tool_names.contains(&"rekh_history"));

    // Next-Gen 13 Tools
    assert!(tool_names.contains(&"rekh_tx"));
    assert!(tool_names.contains(&"rekh_heal"));
    assert!(tool_names.contains(&"rekh_trace"));
    assert!(tool_names.contains(&"rekh_bisect"));
    assert!(tool_names.contains(&"rekh_test_gen"));
    assert!(tool_names.contains(&"rekh_fuzz_smoke"));
    assert!(tool_names.contains(&"rekh_morph"));
    assert!(tool_names.contains(&"rekh_mimic"));
    assert!(tool_names.contains(&"rekh_mock_gen"));
    assert!(tool_names.contains(&"rekh_quality"));
    assert!(tool_names.contains(&"rekh_hotspot"));
    assert!(tool_names.contains(&"rekh_vision"));
    assert!(tool_names.contains(&"rekh_db_env"));
    for name in [
        "rekh_prefix_brief",
        "rekh_clusters",
        "rekh_mutate_diff",
        "rekh_localize",
        "rekh_audit_work",
        "rekh_dep_inspect",
    ] {
        assert!(tool_names.contains(&name), "missing {name}");
    }

    // 3. Tools call rekh_search
    let call_req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(json!(3)),
        method: "tools/call".to_string(),
        params: json!({
            "name": "rekh_search",
            "arguments": {
                "query": "RouterService",
                "budget": 1000
            }
        }),
    };
    let resp = server
        .handle_request(call_req)
        .expect("must respond to tools/call");
    assert_eq!(resp.id, Some(json!(3)));
    let result = resp.result.expect("result must be present");
    assert_eq!(result["isError"], false);
    let content = result["content"].as_array().expect("content array");
    let text = content[0]["text"].as_str().expect("text string");
    assert!(text.contains("RouterService") || text.contains("Search:"));
}

#[test]
fn test_mcp_spawn_stdio_flow() {
    let cwd = std::env::current_dir().unwrap();
    let root = find_root(&cwd);

    // Always build: a leftover binary from an older source tree would silently test stale code.
    let target_dir = std::env::var("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| root.join("engine/target"));
    let rekh_bin = target_dir.join("debug/rekh");
    let mut build_cmd = Command::new("cargo");
    build_cmd
        .args(["build", "-q", "-p", "rekh-cli"])
        .current_dir(root.join("engine"));
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        build_cmd.env("CARGO_TARGET_DIR", td);
    }
    let status = build_cmd.status().expect("cargo build failed");
    assert!(status.success());

    let mut child = Command::new(&rekh_bin)
        .arg("mcp")
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn rekh mcp");

    let mut stdin = child.stdin.take().expect("failed to get stdin");
    let stdout = child.stdout.take().expect("failed to get stdout");
    let mut reader = BufReader::new(stdout);

    // 1. Send initialize
    let init_msg = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {}
    });
    writeln!(stdin, "{}", init_msg).unwrap();

    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let resp: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(resp["id"], 1);
    assert_eq!(resp["result"]["serverInfo"]["name"], "rekh");

    // 2. Send tools/list
    let list_msg = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });
    writeln!(stdin, "{}", list_msg).unwrap();

    line.clear();
    reader.read_line(&mut line).unwrap();
    let resp: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(resp["id"], 2);
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 43);

    // 3. Send tools/call rekh_search
    let call_msg = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "rekh_search",
            "arguments": {
                "query": "RouterService",
                "budget": 1000
            }
        }
    });
    writeln!(stdin, "{}", call_msg).unwrap();

    line.clear();
    reader.read_line(&mut line).unwrap();
    let resp: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(resp["id"], 3);
    assert_eq!(resp["result"]["isError"], false);
    let text = resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("RouterService") || text.contains("Search:"));

    // Close stdin to let child terminate
    drop(stdin);
    let _ = child.wait();
}

fn call(server: &McpServer, name: &str, args: serde_json::Value) -> serde_json::Value {
    let req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(json!(9)),
        method: "tools/call".to_string(),
        params: json!({ "name": name, "arguments": args }),
    };
    server
        .handle_request(req)
        .expect("response")
        .result
        .expect("result")
}

#[test]
fn test_mcp_data_and_read_tools() {
    let dir = tempfile::tempdir().unwrap();
    let rows: Vec<serde_json::Value> = (0..300)
        .map(|i| json!({"id": i, "status": if i == 42 { "FAILED" } else { "ok" }}))
        .collect();
    std::fs::write(
        dir.path().join("d.json"),
        serde_json::to_string(&rows).unwrap(),
    )
    .unwrap();
    let server = McpServer::new(dir.path().to_path_buf());

    let r = call(
        &server,
        "rekh_data",
        json!({"path": "d.json", "shape": true}),
    );
    assert_eq!(r["isError"], false);
    assert!(r["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("status: string"));

    let r = call(
        &server,
        "rekh_data",
        json!({"text": serde_json::to_string(&rows).unwrap(), "query": ".[] | select(.status == \"FAILED\") | .id", "encoding": "json"}),
    );
    assert_eq!(r["content"][0]["text"].as_str().unwrap().trim(), "42");

    let r = call(
        &server,
        "rekh_read",
        json!({"path": "d.json", "budget": 200}),
    );
    assert_eq!(r["isError"], false);
    assert!(r["content"][0]["text"].as_str().unwrap().contains("FAILED"));

    // Containment: neither tool may leave the workspace.
    for tool in ["rekh_read", "rekh_data", "rekh_outline"] {
        let r = call(&server, tool, json!({"path": "/etc/hosts"}));
        assert_eq!(r["isError"], true, "{tool} read outside the root");
    }
}

#[test]
fn test_mcp_structured_content_is_opt_in_and_halves_the_payload() {
    let dir = tempfile::tempdir().unwrap();
    let rows: Vec<serde_json::Value> = (0..400)
        .map(|i| json!({"id": i, "status": "ok", "ms": 10 + i % 9}))
        .collect();
    let text = serde_json::to_string(&rows).unwrap();
    let server = McpServer::new(dir.path().to_path_buf());

    let lean = call(&server, "rekh_data", json!({"text": text, "budget": 400}));
    assert!(lean.get("structuredContent").is_none());

    let full = call(
        &server,
        "rekh_data",
        json!({"text": text, "budget": 400, "structured": true}),
    );
    assert!(full["structuredContent"]["text"].is_string());

    let lean_tokens = rekh_pack::tokens::count(&lean.to_string());
    let full_tokens = rekh_pack::tokens::count(&full.to_string());
    println!("MCP payload: lean {lean_tokens} tokens vs with structuredContent {full_tokens}");
    assert!(
        lean_tokens * 10 < full_tokens * 7,
        "expected >30% smaller, got {lean_tokens} vs {full_tokens}"
    );
}
