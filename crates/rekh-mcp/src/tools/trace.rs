//! `rekh_trace` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_trace",
        "description": "Ephemeral AST instrumentation & anomaly tracer: injects syntax probes, executes test command, detects anomalies (NaN, Inf, Zeroing, Saturation), and restores files.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target_spec": { "type": "string", "description": "Target function: path/to/file.rs::fn_name" },
                "test_command": { "type": "string", "description": "Test command to execute" },
                "timeout_secs": { "type": "integer", "default": 30 }
            },
            "required": ["target_spec"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_trace(&self, args: &Value) -> Result<(String, Value)> {
        let target_spec = args
            .get("target_spec")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing target_spec"))?;
        let test_command = args
            .get("test_command")
            .and_then(Value::as_str)
            .unwrap_or("cargo test");
        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(30);

        let opts = scout_shell::trace_runner::TraceOptions {
            cwd: self.root.clone(),
            timeout: std::time::Duration::from_secs(timeout_secs),
            max_events: scout_shell::trace_runner::MAX_TRACE_EVENTS,
        };
        let timeline =
            scout_shell::trace_runner::TraceRunner::run_trace(target_spec, test_command, &opts)?;
        let summary = format!(
            "### Ephemeral Trace Timeline: {}\n- Events collected: {}\n- Anomalies detected: {}\n- Truncated: {}\n\n{}",
            timeline.target_function,
            timeline.events.len(),
            timeline.anomalies.len(),
            timeline.truncated,
            timeline.to_markdown_table()
        );
        let val = serde_json::to_value(&timeline)?;
        Ok((summary, val))
    }
}
