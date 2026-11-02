//! `rekh_audit_work` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_audit_work",
        "description": "Pre-finish anti-cheat gate: verifies no deleted or weakened assertions, no new linter suppressions, no todo!()/stub placeholders, no skipped tests, and a fresh green test run after the last edit. Call before declaring a task complete.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "strict": { "type": "boolean", "description": "Also fail on the advisory hardcoded-expected-value heuristic", "default": false },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 600 }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_audit_work(&self, args: &Value) -> Result<(String, Value)> {
        let strict = args.get("strict").and_then(Value::as_bool).unwrap_or(false);
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(600) as usize;
        let store = Store::open(&self.root)?;
        let report = scout_code::anti_cheat::audit_work(&self.root, &store)?;
        let passed = scout_code::anti_cheat::gate_passes(&report, strict);
        let text = scout_code::anti_cheat::render_audit(&report, strict, budget);
        let json_val = json!({ "strict": strict, "gate_passed": passed, "report": report });
        Ok((text, json_val))
    }
}
