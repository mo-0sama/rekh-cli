//! `rekh_fuzz_smoke` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_fuzz_smoke",
        "description": "Sub-2-second deterministic adversarial smoke fuzzer with 128 boundary vectors and delta debugging reduction.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target_spec": { "type": "string", "description": "path/to/file.rs::fn_name" },
                "timeout_ms": { "type": "integer", "default": 50 },
                "iterations": { "type": "integer", "default": 128 }
            },
            "required": ["target_spec"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_fuzz_smoke(&self, args: &Value) -> Result<(String, Value)> {
        let target_spec = args
            .get("target_spec")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing target_spec"))?;
        let timeout_ms = args
            .get("timeout_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(50);

        let _opts = scout_shell::fuzz_smoke::FuzzOptions {
            cwd: self.root.clone(),
            per_case_timeout: std::time::Duration::from_millis(timeout_ms),
            overall_timeout: std::time::Duration::from_millis(10000),
        };
        let report = scout_shell::fuzz_smoke::execute_fuzz_smoke(target_spec)?;
        let summary = report.to_markdown();
        let val = serde_json::to_value(&report)?;
        Ok((summary, val))
    }
}
