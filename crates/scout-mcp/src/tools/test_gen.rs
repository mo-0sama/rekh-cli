//! `rekh_test_gen` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_test_gen",
        "description": "Synthesizes boundary unit tests from AST branch comparisons and captures golden output snapshots.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target_spec": { "type": "string", "description": "path/to/file.rs::fn_name" },
                "capture_golden": { "type": "boolean", "default": false },
                "write_to_disk": { "type": "boolean", "default": false }
            },
            "required": ["target_spec"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_test_gen(&self, args: &Value) -> Result<(String, Value)> {
        let target_spec = args
            .get("target_spec")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing target_spec"))?;
        let capture_golden = args
            .get("capture_golden")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let write_to_disk = args
            .get("write_to_disk")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let res = scout_code::test_gen::generate_tests(target_spec, capture_golden, write_to_disk)?;
        let summary = format!(
            "### Generated Unit Tests for {}\n- Boundary Test Cases: {}\n- Written to disk: {}\n\n```rust\n{}\n```",
            res.function_name,
            res.boundary_values.len(),
            res.applied_to_disk,
            res.test_code
        );
        let val = serde_json::to_value(&res)?;
        Ok((summary, val))
    }
}
