//! `rekh_changes` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_changes",
        "description": "Summarize git changes with noise removed: lockfile churn as version lists, generated/vendored files counted, reformatted files named, moved symbols detected, the rest ranked by risk (signature changes, caller counts), plus a commit-subject draft. Prefer this over raw git diff.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "since": { "type": "string", "description": "Revision to compare against (default: working tree vs HEAD, including untracked files)" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_changes(&self, args: &Value) -> Result<(String, Value)> {
        let store = Store::open(&self.root).ok();
        let res = scout_read::changes::changes(
            &self.root,
            store.as_ref(),
            &scout_read::changes::ChangesOptions {
                rev: args.get("since").and_then(|v| v.as_str()),
                budget: args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize,
            },
        )?;
        let data = serde_json::to_value(&res)?;
        Ok((res.text, data))
    }
}
