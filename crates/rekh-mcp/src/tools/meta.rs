//! Meta tools: `rekh_tools` and `rekh_call`.

use crate::*;
use std::collections::HashSet;

pub(crate) fn tools_schema() -> Value {
    json!({
        "name": "rekh_tools",
        "description": "Discover available Rekh tools. Pass name for schema, query to search by keywords, or neither to list all tools.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query keywords to find relevant tools."
                },
                "name": {
                    "type": "string",
                    "description": "Exact tool name to retrieve its schema."
                }
            }
        }
    })
}

pub(crate) fn call_schema() -> Value {
    json!({
        "name": "rekh_call",
        "description": "Call any Rekh tool by name with arguments. Enables calling tools not exposed in the current profile.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The tool name to call (e.g. 'rekh_heal')."
                },
                "arguments": {
                    "type": "object",
                    "description": "Arguments object to pass to the tool."
                }
            },
            "required": ["name"]
        }
    })
}

fn first_sentence(desc: &str) -> &str {
    if let Some(idx) = desc.find(". ") {
        &desc[..=idx]
    } else if let Some(idx) = desc.find(".\n") {
        &desc[..=idx]
    } else if let Some(idx) = desc.find('.') {
        &desc[..=idx]
    } else {
        desc
    }
}

impl McpServer {
    pub(crate) fn tool_tools(&self, args: &Value) -> Result<(String, Value)> {
        let all = McpServer::all_tools();
        if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
            let mut all_with_meta = all.clone();
            all_with_meta.push(tools_schema());
            all_with_meta.push(call_schema());

            for t in all_with_meta {
                if t.get("name").and_then(|v| v.as_str()) == Some(name) {
                    let schema_str = serde_json::to_string_pretty(&t)?;
                    return Ok((schema_str, t));
                }
            }
            return Err(anyhow!("unknown tool: '{name}'"));
        }

        if let Some(query) = args.get("query").and_then(|v| v.as_str()) {
            let query_tokens: Vec<String> = query
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_lowercase())
                .collect();

            let mut scored: Vec<(usize, String, String)> = Vec::new();
            for t in &all {
                let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let desc = t.get("description").and_then(|v| v.as_str()).unwrap_or("");
                let text = format!("{name} {desc}").to_lowercase();
                let text_tokens: HashSet<String> = text
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .collect();

                let mut score = 0;
                for q in &query_tokens {
                    if text_tokens.contains(q) {
                        score += 3;
                    } else if text.contains(q) {
                        score += 1;
                    }
                }
                if score > 0 {
                    scored.push((score, name.to_string(), desc.to_string()));
                }
            }
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let top8: Vec<&(usize, String, String)> = scored.iter().take(8).collect();
            let mut lines = Vec::new();
            let mut res_data = Vec::new();
            for (_, name, desc) in top8 {
                lines.push(format!("{name}: {desc}"));
                res_data.push(json!({ "name": name, "description": desc }));
            }
            return Ok((lines.join("\n"), json!({ "tools": res_data })));
        }

        let mut lines = Vec::new();
        let mut res_data = Vec::new();
        for t in &all {
            let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let desc = t.get("description").and_then(|v| v.as_str()).unwrap_or("");
            let first_sent = first_sentence(desc);
            lines.push(format!("{name}: {first_sent}"));
            res_data.push(json!({ "name": name, "description": first_sent }));
        }
        Ok((lines.join("\n"), json!({ "tools": res_data })))
    }

    pub(crate) fn tool_call_meta(&self, args: &Value) -> Result<(String, Value)> {
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'name' argument in rekh_call"))?;
        if name == "rekh_call" {
            return Err(anyhow!("rekh_call cannot call rekh_call"));
        }
        let arguments = args.get("arguments").cloned().unwrap_or(json!({}));
        self.call_tool(name, &arguments)
    }
}
