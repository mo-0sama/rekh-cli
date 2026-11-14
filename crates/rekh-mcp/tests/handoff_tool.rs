use rekh_mcp::*;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn test_mcp_rekh_handoff_create_and_retrieve() {
    let td = tempdir().unwrap();
    let server = McpServer::new(td.path().to_path_buf());

    // 1. Create handoff
    let create_args = json!({
        "session": "session-mcp-1",
        "goal": "Implement MCP handoff tool",
        "transcript": "$ cargo check\nerror: missing semicolon\nFixed semicolon in main.rs",
        "budget": 500
    });
    let (text, structured) = server.call_tool("rekh_handoff", &create_args).unwrap();
    assert!(text.contains("Implement MCP handoff tool"));
    assert_eq!(structured["found"], true);
    assert!(structured["tokens"].as_u64().unwrap() <= 500);

    // 2. Retrieve last handoff
    let get_args = json!({
        "session": "session-mcp-1",
        "last": true
    });
    let (text2, structured2) = server.call_tool("rekh_handoff", &get_args).unwrap();
    assert_eq!(text, text2);
    assert_eq!(structured2["found"], true);

    // 3. Nonexistent session with last: true
    let none_args = json!({
        "session": "nonexistent-session",
        "last": true
    });
    let (_, structured3) = server.call_tool("rekh_handoff", &none_args).unwrap();
    assert_eq!(structured3["found"], false);
}
