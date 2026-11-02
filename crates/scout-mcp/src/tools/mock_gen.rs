//! `rekh_mock_gen` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_mock_gen",
        "description": "Synthesizes in-memory fake/spy implementation for traits or interfaces with call recording and return overrides.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "symbol": { "type": "string", "description": "Trait or interface name" },
                "source_file": { "type": "string", "description": "Optional path to file defining trait" },
                "out_file": { "type": "string", "description": "Optional output path to write fake" }
            },
            "required": ["symbol"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_mock_gen(&self, args: &Value) -> Result<(String, Value)> {
        let symbol = args
            .get("symbol")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing symbol"))?;
        let source_file_path = args
            .get("source_file")
            .and_then(Value::as_str)
            .map(|s| self.root.join(s));
        let out_file_path = args
            .get("out_file")
            .and_then(Value::as_str)
            .map(|s| self.root.join(s));

        let res = scout_code::mock_gen::generate_fake(
            symbol,
            source_file_path.as_deref(),
            out_file_path.as_deref(),
        )?;
        let summary = format!(
            "### Generated Fake for `{}`\n- Methods mocked: {}\n- Output written: {}\n\n```rust\n{}\n```",
            res.fake_struct_name,
            res.methods_mocked.len(),
            res.out_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "stdout".to_string()),
            res.code
        );
        let val = serde_json::to_value(&res)?;
        Ok((summary, val))
    }
}
