//! `rekh_patch` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_patch",
        "description": "Apply a unified diff or replacement with Tree-sitter AST syntax and scope verification before writing to disk.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Target file path" },
                "diff": { "type": "string", "description": "Diff or replacement text" },
                "validate_ast": { "type": "boolean", "description": "Run Tree-sitter AST and scope check", "default": true }
            },
            "required": ["file", "diff"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_patch(&self, args: &Value) -> Result<(String, Value)> {
        let file = args
            .get("file")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing file"))?;
        let diff = args
            .get("diff")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing diff"))?;
        let validate_ast = args
            .get("validate_ast")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);

        let full_path = self.root.join(file);
        let report = scout_code::apply_and_validate_patch(&full_path, diff, validate_ast, force)?;
        let status_text = if report.validation.valid {
            format!("Patch successfully verified and applied to `{file}`")
        } else {
            format!(
                "Patch validation rejected for `{file}`: {:?}",
                report.validation.error_message
            )
        };
        let json_val = serde_json::to_value(&report)?;
        Ok((status_text, json_val))
    }
}
