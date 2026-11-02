//! `rekh_impact` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_impact",
        "description": "Transitive impact analysis and blast radius for a symbol or file. Shows direct and transitive callers and affected test fixtures.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "Symbol name or file path" },
                "depth": { "type": "integer", "description": "Max search depth", "default": 3 }
            },
            "required": ["target"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_impact(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(3) as usize;

        let store = Store::open(&self.root)?;
        let report =
            scout_code::analyze_impact_precise(store.conn(), &self.root, target, depth, 0.05)?;
        let md = scout_code::format_impact_markdown(&report);
        let json_val = serde_json::to_value(&report)?;
        Ok((md, json_val))
    }
}
