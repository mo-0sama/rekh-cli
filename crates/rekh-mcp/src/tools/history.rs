//! `rekh_history` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_history",
        "description": "Git history of a symbol or file:line: the commits that touched it, newest first, with short hunks.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "Symbol name or path/to/file.ext:line" },
                "max_commits": { "type": "integer", "description": "Maximum commits to show", "default": 10 },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1000 }
            },
            "required": ["target"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_history(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: target"))?;
        let max_commits = args
            .get("max_commits")
            .and_then(|v| v.as_u64())
            .unwrap_or(10) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;

        let store = Store::open(&self.root).ok();
        let conn = store.as_ref().map(|s| s.conn());
        let report = scout_code::symbol_history(&self.root, conn, target, max_commits)?;
        let brief = scout_brief::format_history_brief(&report, budget);
        Ok((render_markdown(&brief), serde_json::to_value(&report)?))
    }
}
