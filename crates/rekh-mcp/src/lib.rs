//! Model Context Protocol (MCP) server for Rekh over stdio.

use anyhow::{anyhow, Result};
use rekh_brief::{assemble, render_markdown, run_section};
use rekh_code::expand_target;
use rekh_core::Section;
use rekh_shell::ExecOptions;
use rekh_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

pub mod profiles;
mod tools;

use profiles::Profile;
use std::collections::HashSet;

#[derive(Debug)]
pub struct McpServer {
    root: PathBuf,
    profile: Profile,
    extra_tools: Vec<String>,
}

impl McpServer {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            profile: Profile::Full,
            extra_tools: Vec::new(),
        }
    }

    pub fn with_profile(root: PathBuf, profile: Profile, extra_tools: Vec<String>) -> Result<Self> {
        let all_names: HashSet<&str> = Self::all_tool_names().into_iter().collect();
        let mut unknown = Vec::new();
        for t in &extra_tools {
            if !all_names.contains(t.as_str()) {
                unknown.push(t.clone());
            }
        }
        if !unknown.is_empty() {
            return Err(anyhow!("unknown extra tool(s): {}", unknown.join(", ")));
        }

        Ok(Self {
            root,
            profile,
            extra_tools,
        })
    }

    pub fn all_tool_names() -> Vec<&'static str> {
        vec![
            "rekh_search",
            "rekh_map",
            "rekh_run",
            "rekh_brief",
            "rekh_expand",
            "rekh_web_search",
            "rekh_web_fetch",
            "rekh_recall",
            "rekh_remember",
            "rekh_slice",
            "rekh_impact",
            "rekh_graph",
            "rekh_patch",
            "rekh_contracts",
            "rekh_merge",
            "rekh_read",
            "rekh_changes",
            "rekh_ask",
            "rekh_data",
            "rekh_outline",
            "rekh_history",
            "rekh_api",
            "rekh_tx",
            "rekh_heal",
            "rekh_trace",
            "rekh_bisect",
            "rekh_test_gen",
            "rekh_fuzz_smoke",
            "rekh_morph",
            "rekh_mimic",
            "rekh_mock_gen",
            "rekh_quality",
            "rekh_hotspot",
            "rekh_vision",
            "rekh_db_env",
            "rekh_prefix_brief",
            "rekh_clusters",
            "rekh_mutate_diff",
            "rekh_localize",
            "rekh_audit_work",
            "rekh_dep_inspect",
            "rekh_edit",
            "rekh_handoff",
            "rekh_tools",
            "rekh_call",
        ]
    }

    pub fn run_stdio(&self) -> Result<()> {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        let reader = stdin.lock();

        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(req) = serde_json::from_str::<JsonRpcRequest>(&line) {
                if let Some(resp) = self.handle_request(req) {
                    let s = serde_json::to_string(&resp)?;
                    stdout.write_all(s.as_bytes())?;
                    stdout.write_all(b"\n")?;
                    stdout.flush()?;
                }
            }
        }
        Ok(())
    }

    pub fn handle_request(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        let id = req.id.clone();
        match req.method.as_str() {
            "initialize" => Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id,
                result: Some(json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "rekh",
                        "version": "0.1.0"
                    }
                })),
                error: None,
            }),
            "notifications/initialized" | "initialized" => None,
            "ping" => Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id,
                result: Some(json!({})),
                error: None,
            }),
            "tools/list" => Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id,
                result: Some(json!({
                    "tools": self.list_tools()
                })),
                error: None,
            }),
            "tools/call" => {
                let name = req
                    .params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args = req.params.get("arguments").cloned().unwrap_or(json!({}));
                let (content_text, structured, is_error) = match self.call_tool(name, &args) {
                    Ok((text, data)) => (text, data, false),
                    Err(e) => (
                        format!("Error: {e}"),
                        json!({ "error": e.to_string() }),
                        true,
                    ),
                };
                // The text already carries the answer. Clients that forward `structuredContent`
                // to the model would pay for it twice, so it is opt-in: `"structured": true` in
                // the tool arguments, or REKH_MCP_STRUCTURED=1 for the whole server.
                let want_structured = args
                    .get("structured")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || rekh_core::paths::env_var("REKH_MCP_STRUCTURED").is_ok_and(|v| v == "1");
                let mut result = json!({
                    "content": [
                        {
                            "type": "text",
                            "text": content_text
                        }
                    ],
                    "isError": is_error
                });
                if want_structured {
                    result["structuredContent"] = structured;
                }
                Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id,
                    result: Some(result),
                    error: None,
                })
            }
            _ => {
                if id.is_some() {
                    Some(JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id,
                        result: None,
                        error: Some(json!({
                            "code": -32601,
                            "message": format!("Method not found: {}", req.method)
                        })),
                    })
                } else {
                    None
                }
            }
        }
    }

    pub fn all_tools() -> Vec<Value> {
        vec![
            tools::search::schema(),
            tools::map::schema(),
            tools::run::schema(),
            tools::brief::schema(),
            tools::expand::schema(),
            tools::web_search::schema(),
            tools::web_fetch::schema(),
            tools::recall::schema(),
            tools::remember::schema(),
            tools::slice::schema(),
            tools::impact::schema(),
            tools::graph::schema(),
            tools::patch::schema(),
            tools::contracts::schema(),
            tools::merge::schema(),
            tools::read::schema(),
            tools::changes::schema(),
            tools::ask::schema(),
            tools::data::schema(),
            tools::outline::schema(),
            tools::history::schema(),
            tools::api::schema(),
            tools::tx::schema(),
            tools::heal::schema(),
            tools::trace::schema(),
            tools::bisect::schema(),
            tools::test_gen::schema(),
            tools::fuzz_smoke::schema(),
            tools::morph::schema(),
            tools::mimic::schema(),
            tools::mock_gen::schema(),
            tools::quality::schema(),
            tools::hotspot::schema(),
            tools::vision::schema(),
            tools::db_env::schema(),
            tools::prefix_brief::schema(),
            tools::clusters::schema(),
            tools::mutate_diff::schema(),
            tools::localize::schema(),
            tools::audit_work::schema(),
            tools::dep_inspect::schema(),
            tools::edit::schema(),
            tools::handoff::schema(),
        ]
    }

    pub fn list_tools(&self) -> Vec<Value> {
        let mut available = Self::all_tools();
        available.push(tools::meta::tools_schema());
        available.push(tools::meta::call_schema());

        let profile_tool_names = profiles::tools(self.profile);
        let mut result = Vec::new();

        for &name in profile_tool_names {
            if let Some(schema) = available
                .iter()
                .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(name))
            {
                result.push(schema.clone());
            }
        }
        for extra in &self.extra_tools {
            if !profile_tool_names.contains(&extra.as_str()) {
                if let Some(schema) = available
                    .iter()
                    .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(extra.as_str()))
                {
                    result.push(schema.clone());
                }
            }
        }
        result
    }

    pub fn call_tool(&self, name: &str, args: &Value) -> Result<(String, Value)> {
        match name {
            "rekh_search" => self.tool_search(args),
            "rekh_map" => self.tool_map(args),
            "rekh_run" => self.tool_run(args),
            "rekh_brief" => self.tool_brief(args),
            "rekh_expand" => self.tool_expand(args),
            "rekh_outline" => self.tool_outline(args),
            "rekh_read" => self.tool_read(args),
            "rekh_data" => self.tool_data(args),
            "rekh_changes" => self.tool_changes(args),
            "rekh_ask" => self.tool_ask(args),
            "rekh_history" => self.tool_history(args),
            "rekh_api" => self.tool_api(args),
            "rekh_web_search" => self.tool_web_search(args),
            "rekh_web_fetch" => self.tool_web_fetch(args),
            "rekh_recall" => self.tool_recall(args),
            "rekh_remember" => self.tool_remember(args),
            "rekh_slice" => self.tool_slice(args),
            "rekh_impact" => self.tool_impact(args),
            "rekh_graph" => self.tool_graph(args),
            "rekh_patch" => self.tool_patch(args),
            "rekh_contracts" => self.tool_contracts(args),
            "rekh_merge" => self.tool_merge(args),
            "rekh_tx" => self.tool_tx(args),
            "rekh_heal" => self.tool_heal(args),
            "rekh_trace" => self.tool_trace(args),
            "rekh_bisect" => self.tool_bisect(args),
            "rekh_test_gen" => self.tool_test_gen(args),
            "rekh_fuzz_smoke" => self.tool_fuzz_smoke(args),
            "rekh_morph" => self.tool_morph(args),
            "rekh_mimic" => self.tool_mimic(args),
            "rekh_mock_gen" => self.tool_mock_gen(args),
            "rekh_quality" => self.tool_quality(args),
            "rekh_hotspot" => self.tool_hotspot(args),
            "rekh_vision" => self.tool_vision(args),
            "rekh_db_env" => self.tool_db_env(args),
            "rekh_prefix_brief" => self.tool_prefix_brief(args),
            "rekh_clusters" => self.tool_clusters(args),
            "rekh_mutate_diff" => self.tool_mutate_diff(args),
            "rekh_localize" => self.tool_localize(args),
            "rekh_audit_work" => self.tool_audit_work(args),
            "rekh_dep_inspect" => self.tool_dep_inspect(args),
            "rekh_edit" => self.tool_edit(args),
            "rekh_handoff" => self.tool_handoff(args),
            "rekh_tools" => self.tool_tools(args),
            "rekh_call" => self.tool_call_meta(args),
            _ => Err(anyhow!("unknown tool: '{name}'")),
        }
    }
}
