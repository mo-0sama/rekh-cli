//! `rekh_heal` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_heal",
        "description": "Closed-loop compiler diagnostic auto-healer: parses compiler JSON suggestions, resolves missing imports, and corrects member typos.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "dry_run": { "type": "boolean", "default": false },
                "max_passes": { "type": "integer", "default": 3 },
                "check_command": { "type": "string" }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_heal(&self, args: &Value) -> Result<(String, Value)> {
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_iterations = args.get("max_passes").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
        let check_command = args
            .get("check_command")
            .and_then(Value::as_str)
            .map(String::from);

        let req = scout_core::heal::HealRequest {
            targets: Vec::new(),
            enabled_channels: vec![
                scout_core::heal::DiagnosticChannel::CompilerSuggestion,
                scout_core::heal::DiagnosticChannel::MissingImport,
                scout_core::heal::DiagnosticChannel::MemberTypo,
                scout_core::heal::DiagnosticChannel::Formatter,
            ],
            max_iterations,
            dry_run,
            check_command,
            session_id: None,
        };
        let store = Store::open(&self.root).ok();
        let report = scout_shell::heal::execute_heal_in(&self.root, req, store.as_ref())?;
        let summary = format!(
            "### Scout Heal Report\n- Initial errors: {}\n- Final errors: {}\n- Fixes applied: {}\n- Rolled back: {}\n- Elapsed: {}ms",
            report.initial_error_count,
            report.final_error_count,
            report.applied_fixes.len(),
            report.rolled_back,
            report.elapsed_ms
        );
        let val = serde_json::to_value(&report)?;
        Ok((summary, val))
    }
}
