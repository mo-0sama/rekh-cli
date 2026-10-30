use scout_core::find_root;
use scout_mcp::{JsonRpcRequest, McpServer};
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
    assert_eq!(result["serverInfo"]["name"], "scout");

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
    assert_eq!(tools.len(), 17);

    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(tool_names.contains(&"scout_search"));
    assert!(tool_names.contains(&"scout_map"));
    assert!(tool_names.contains(&"scout_run"));
    assert!(tool_names.contains(&"scout_brief"));
    assert!(tool_names.contains(&"scout_expand"));
    assert!(tool_names.contains(&"scout_web_search"));
    assert!(tool_names.contains(&"scout_web_fetch"));
    assert!(tool_names.contains(&"scout_recall"));
    assert!(tool_names.contains(&"scout_remember"));
    assert!(tool_names.contains(&"scout_slice"));
    assert!(tool_names.contains(&"scout_impact"));
    assert!(tool_names.contains(&"scout_graph"));
    assert!(tool_names.contains(&"scout_patch"));
    assert!(tool_names.contains(&"scout_contracts"));
    assert!(tool_names.contains(&"scout_merge"));
    assert!(tool_names.contains(&"scout_outline"));
    assert!(tool_names.contains(&"scout_history"));

    // 3. Tools call scout_search
    let call_req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id: Some(json!(3)),
        method: "tools/call".to_string(),
        params: json!({
            "name": "scout_search",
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
    let scout_bin = root.join("engine/target/debug/scout");
    let status = Command::new("cargo")
        .args(["build", "-q", "-p", "scout-cli"])
        .current_dir(root.join("engine"))
        .status()
        .expect("cargo build failed");
    assert!(status.success());

    let mut child = Command::new(&scout_bin)
        .arg("mcp")
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn scout mcp");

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
    assert_eq!(resp["result"]["serverInfo"]["name"], "scout");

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
    assert_eq!(tools.len(), 17);

    // 3. Send tools/call scout_search
    let call_msg = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "scout_search",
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
