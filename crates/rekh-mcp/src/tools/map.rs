//! `rekh_map` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_map",
        "description": "Emit a PageRank repo map under a token budget. Shows core architectural files and top signatures. Prefer this over raw find/tree.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "budget": { "type": "integer", "description": "Token budget cap", "default": 2000 },
                "focus": { "type": "string", "description": "Optional focus query or path terms to personalize PageRank" },
                "scope": { "type": "string", "description": "Optional sub-project name or path prefix scope" }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_map(&self, args: &Value) -> Result<(String, Value)> {
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(2000) as usize;
        let focus = args.get("focus").and_then(|v| v.as_str());
        let contracts = args
            .get("contracts")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let scope = args.get("scope").and_then(|v| v.as_str());

        let store = Store::open(&self.root)?;
        let graph = scout_code::RefGraph::build(store.conn())?;
        let map = scout_code::build_repo_map_scoped(
            store.conn(),
            &graph,
            budget,
            &scout_code::MapOptions {
                focus,
                churn: None,
                contracts,
                root: Some(&self.root),
                scope,
            },
        )?;
        let json_val = serde_json::to_value(&map)?;
        Ok((map.text, json_val))
    }
}
