//! `rekh_prefix_brief` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_prefix_brief",
        "description": "Billing-aware prefix-cache-locked Brief (`rekh brief --cache-lock`). Reuses the session's frozen prefix and appends only a delta ledger when that is cheaper, and returns a billed-token savings receipt.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": { "type": "string", "description": "Task description or problem statement" },
                "session": { "type": "string", "description": "Session id that owns the cache anchor" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 },
                "run": { "type": "string", "description": "Optional build/test command to run and include" }
            },
            "required": ["task", "session"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_prefix_brief(&self, args: &Value) -> Result<(String, Value)> {
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing task"))?;
        let session = args
            .get("session")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing session"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;

        scout_daemon::get_service(&self.root).refresh()?;
        let mut build_args = args.clone();
        build_args["budget"] = json!(budget);
        let mut brief = self.build_brief(&build_args)?;
        scout_brief::apply_cache_stable(&mut brief);
        let prefix = scout_brief::render_markdown_stable(&brief);
        let diagnostics_new: Vec<String> = brief
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .flat_map(|i| i.text.lines())
            .filter(|l| l.contains("error") || l.contains("FAILED"))
            .take(8)
            .map(|l| l.trim().chars().take(120).collect())
            .collect();

        let store = Store::open(&self.root)?;
        let turn = store.advance_session_turn(session)?;
        let locked = scout_brief::prefix_lock::assemble_session_brief(
            store.conn(),
            &self.root,
            scout_brief::prefix_lock::SessionTurn {
                session_id: session,
                turn,
                task,
                diagnostics_new,
                budget,
            },
            &prefix,
        )?;
        let json_val = serde_json::to_value(&locked)?;
        Ok((locked.text, json_val))
    }
}
