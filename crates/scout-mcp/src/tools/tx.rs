//! `rekh_tx` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_tx",
        "description": "Atomic multi-stage execution pipeline: applies patches/morphs, formats, auto-heals compiler diagnostics, runs impacted tests, traces failures, and rolls back cleanly on error.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "patches": { "type": "array", "description": "List of patch operations to apply" },
                "morph_ops": { "type": "array", "description": "List of semantic morph operations" },
                "run_impacted_tests": { "type": "boolean", "default": true },
                "auto_trace_on_test_failure": { "type": "boolean", "default": true },
                "budget": { "type": "integer", "default": 1000 },
                "session_id": { "type": "string" },
                "check_command": { "type": "string" },
                "test_command": { "type": "string" }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_tx(&self, args: &Value) -> Result<(String, Value)> {
        let req: scout_core::tx::TxRequest =
            serde_json::from_value(args.clone()).or_else(|_| {
                let patches_val = args.get("patches").cloned().unwrap_or_else(|| json!([]));
                let patches: Vec<scout_core::tx::PatchOp> =
                    serde_json::from_value(patches_val).unwrap_or_default();
                let morphs_val = args.get("morph_ops").cloned().unwrap_or_else(|| json!([]));
                let morph_ops: Vec<scout_core::tx::MorphOp> =
                    serde_json::from_value(morphs_val).unwrap_or_default();
                let run_impacted_tests = args
                    .get("run_impacted_tests")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let auto_trace_on_test_failure = args
                    .get("auto_trace_on_test_failure")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
                let session_id = args
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(String::from);

                Ok::<_, anyhow::Error>(scout_core::tx::TxRequest {
                    patches,
                    morph_ops,
                    auto_format: true,
                    auto_heal: true,
                    run_impacted_tests,
                    impact_config: scout_core::tx::ImpactTestConfig::default(),
                    auto_trace_on_test_failure,
                    budget,
                    session_id,
                })
            })?;
        let store = Store::open(&self.root).ok();
        let receipt = scout_shell::tx::execute_tx_in(&self.root, store.as_ref(), req)?;
        let summary = format!(
            "### Transaction Outcome: {:?}\n- Elapsed: {}ms\n- Applied Patches: {}\n- Healed Errors: {}\n\n{}",
            receipt.outcome,
            receipt.elapsed_ms,
            receipt.applied_patches,
            receipt.healed_diagnostics,
            receipt.brief.as_deref().unwrap_or("")
        );
        let val = serde_json::to_value(&receipt)?;
        Ok((summary, val))
    }
}
