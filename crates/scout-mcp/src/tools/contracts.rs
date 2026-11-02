//! `rekh_contracts` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_contracts",
        "description": "Extract symbolic contracts, preconditions, early-return guards, panic sites, and I/O purity annotations.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "File path or symbol name" }
            },
            "required": ["target"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_contracts(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let full_path = self.root.join(target);

        let contracts = if full_path.is_file() {
            scout_code::extract_contracts_file(&full_path)?
        } else {
            Vec::new()
        };

        let mut out = format!("### Symbolic Contracts for `{target}`\n\n");
        for c in &contracts {
            out.push_str(&format!(
                "- `{}` (lines {}-{}):\n  `{}`\n",
                c.function_name, c.line_start, c.line_end, c.summary_annotation
            ));
        }
        let json_val = serde_json::to_value(&contracts)?;
        Ok((out, json_val))
    }
}
