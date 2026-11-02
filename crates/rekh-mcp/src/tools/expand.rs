//! `rekh_expand` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_expand",
        "description": "Expand content behind a handle (h:<hash>), a symbol body (sym:Type.Method), or a file line range (path/to/file.rs:10-50). Prefer this over raw cat.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "Target handle, symbol, or file range" },
                "lines": { "type": "string", "description": "Optional line range A:B" },
                "grep": { "type": "string", "description": "Optional regex filter" }
            },
            "required": ["target"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_expand(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let lines = args.get("lines").and_then(|v| v.as_str());
        let grep = args.get("grep").and_then(|v| v.as_str());

        let store = Store::open(&self.root)?;
        let _ = store.record_handle_expand(target);
        let expanded = expand_target(&self.root, &store, target, lines, grep)?;
        let json_val = serde_json::to_value(&expanded)?;
        Ok((expanded.text, json_val))
    }
}
