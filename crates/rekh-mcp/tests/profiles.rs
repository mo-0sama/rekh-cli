use rekh_mcp::profiles::Profile;
use rekh_mcp::McpServer;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn test_profiles_full_and_core_lists() {
    let td = tempdir().unwrap();
    let root = td.path().to_path_buf();

    // 1. Full lists no meta tools and includes rekh_edit, rekh_handoff
    let full_server = McpServer::with_profile(root.clone(), Profile::Full, vec![]).unwrap();
    let full_tools = full_server.list_tools();
    let full_names: Vec<String> = full_tools
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();

    assert_eq!(full_names.len(), 43);
    assert!(full_names.contains(&"rekh_edit".to_string()));
    assert!(full_names.contains(&"rekh_handoff".to_string()));
    assert!(!full_names.contains(&"rekh_tools".to_string()));
    assert!(!full_names.contains(&"rekh_call".to_string()));

    // 2. Core lists exactly the 11 names
    let core_server = McpServer::with_profile(root.clone(), Profile::Core, vec![]).unwrap();
    let core_tools = core_server.list_tools();
    let core_names: Vec<String> = core_tools
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();

    let expected_core = vec![
        "rekh_brief",
        "rekh_search",
        "rekh_read",
        "rekh_outline",
        "rekh_expand",
        "rekh_run",
        "rekh_edit",
        "rekh_changes",
        "rekh_audit_work",
        "rekh_tools",
        "rekh_call",
    ];
    assert_eq!(core_names.len(), 11);
    assert_eq!(core_names, expected_core);
}

#[test]
fn test_hidden_tool_direct_and_via_rekh_call() {
    let td = tempdir().unwrap();
    let root = td.path().to_path_buf();

    let core_server = McpServer::with_profile(root, Profile::Core, vec![]).unwrap();

    // Directly call a hidden tool (e.g. rekh_data)
    let direct_res = core_server
        .call_tool("rekh_data", &json!({ "path": "nonexistent.json" }))
        .unwrap_err();

    // Call via rekh_call
    let meta_res = core_server
        .call_tool(
            "rekh_call",
            &json!({
                "name": "rekh_data",
                "arguments": { "path": "nonexistent.json" }
            }),
        )
        .unwrap_err();

    assert_eq!(direct_res.to_string(), meta_res.to_string());
}

#[test]
fn test_meta_tools_query_and_name() {
    let td = tempdir().unwrap();
    let root = td.path().to_path_buf();

    let server = McpServer::new(root);

    // rekh_tools { query: "failing test bug location" } includes rekh_localize
    let (query_text, query_data) = server
        .call_tool(
            "rekh_tools",
            &json!({ "query": "failing test bug location" }),
        )
        .unwrap();

    assert!(
        query_text.contains("rekh_localize"),
        "expected rekh_localize in query output, got: {query_text}"
    );
    let tools_arr = query_data["tools"].as_array().unwrap();
    assert!(tools_arr.iter().any(|t| t["name"] == "rekh_localize"));

    // rekh_tools { name: "rekh_heal" } returns schema containing inputSchema
    let (name_text, name_data) = server
        .call_tool("rekh_tools", &json!({ "name": "rekh_heal" }))
        .unwrap();

    assert!(name_text.contains("inputSchema"));
    assert!(name_data.get("inputSchema").is_some());
}

#[test]
fn test_rekh_call_cannot_call_itself() {
    let td = tempdir().unwrap();
    let root = td.path().to_path_buf();

    let server = McpServer::new(root);
    let err = server
        .call_tool("rekh_call", &json!({ "name": "rekh_call" }))
        .unwrap_err();

    assert!(err.to_string().contains("cannot call"));
}

#[test]
fn test_extra_tools_and_unknown_validation() {
    let td = tempdir().unwrap();
    let root = td.path().to_path_buf();

    // --tools rekh_heal with Core adds it
    let server =
        McpServer::with_profile(root.clone(), Profile::Core, vec!["rekh_heal".into()]).unwrap();
    let tools = server.list_tools();
    let names: Vec<String> = tools
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();

    assert_eq!(names.len(), 12);
    assert!(names.contains(&"rekh_heal".to_string()));

    // --tools nope fails at startup
    let err = McpServer::with_profile(root, Profile::Core, vec!["nope".into()]).unwrap_err();
    assert!(err.to_string().contains("unknown"));
}

#[test]
fn test_token_ratio_under_40_percent() {
    let td = tempdir().unwrap();
    let root = td.path().to_path_buf();

    let core_server = McpServer::with_profile(root.clone(), Profile::Core, vec![]).unwrap();
    let full_server = McpServer::with_profile(root, Profile::Full, vec![]).unwrap();

    let core_json = serde_json::to_string(&json!({ "tools": core_server.list_tools() })).unwrap();
    let full_json = serde_json::to_string(&json!({ "tools": full_server.list_tools() })).unwrap();

    let core_tokens = rekh_pack::tokens::count(&core_json);
    let full_tokens = rekh_pack::tokens::count(&full_json);

    let ratio = core_tokens as f64 / full_tokens as f64;
    println!(
        "Core tokens: {core_tokens}, Full tokens: {full_tokens}, ratio: {:.2}%",
        ratio * 100.0
    );

    assert!(
        ratio < 0.40,
        "Expected Core token count ({core_tokens}) to be < 40% of Full ({full_tokens}), but got {:.2}%",
        ratio * 100.0
    );
}

#[test]
fn test_profile_tools_exist_and_are_dispatchable() {
    let td = tempdir().unwrap();
    let root = td.path().to_path_buf();
    let server = McpServer::new(root);

    let all_tool_names: std::collections::HashSet<&str> =
        McpServer::all_tool_names().into_iter().collect();

    // 1. Every name in every profile exists in all_tools() ∪ meta (all_tool_names)
    let profiles = [
        Profile::Core,
        Profile::Debug,
        Profile::Refactor,
        Profile::Full,
    ];
    for p in profiles {
        let tools = rekh_mcp::profiles::tools(p);
        for name in tools {
            assert!(
                all_tool_names.contains(name),
                "profile {:?} contains '{}' which is not in all_tool_names()",
                p,
                name
            );
        }
    }

    // 2. Every name in all_tools() is dispatchable (call_tool does not return "unknown tool")
    for schema in McpServer::all_tools() {
        let name = schema["name"].as_str().expect("tool schema has name");
        let res = server.call_tool(name, &json!({}));
        if let Err(e) = res {
            assert!(
                !e.to_string().contains("unknown tool"),
                "tool '{}' returned unknown tool: {e}",
                name
            );
        }
    }
}
