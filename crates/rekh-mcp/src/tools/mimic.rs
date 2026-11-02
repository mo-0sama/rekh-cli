//! `rekh_mimic` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_mimic",
        "description": "Exemplar-driven pattern cloning: duplicates features with case-preserving AST morphism and body hollowing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "from": { "type": "string", "description": "Source exemplar name" },
                "to": { "type": "string", "description": "Target clone name" },
                "scope": { "type": "string", "description": "Directory or file path to clone pattern from" }
            },
            "required": ["from", "to"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_mimic(&self, args: &Value) -> Result<(String, Value)> {
        let from = args
            .get("from")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'from' symbol"))?;
        let to = args
            .get("to")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'to' symbol"))?;
        let scope_str = args.get("scope").and_then(Value::as_str).unwrap_or(".");
        let scope_path = self.root.join(scope_str);

        let res = scout_code::mimic::clone_pattern(from, to, &scope_path)?;
        let summary = format!(
            "### Mimic Pattern Cloning: {} -> {}\n- Files created: {}\n- Stubs to fill: {}\n- Summary: {}",
            from,
            to,
            res.created_files.len(),
            res.fill_stubs.len(),
            res.summary
        );
        let val = serde_json::to_value(&res)?;
        Ok((summary, val))
    }
}
