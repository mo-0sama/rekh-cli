//! `rekh_slice` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_slice",
        "description": "Backward static program slice isolating causal lines for a bug or panic. Prefer over reading whole functions.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "Target file and line (e.g. path/to/file.rs:42)" },
                "var": { "type": "string", "description": "Optional variable name to slice on" }
            },
            "required": ["target"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_slice(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let var = args.get("var").and_then(|v| v.as_str());

        let (path_str, line_str) = target
            .split_once(':')
            .ok_or_else(|| anyhow!("target must be path:line"))?;
        let line_num: usize = line_str
            .parse()
            .map_err(|_| anyhow!("invalid line number"))?;
        let full_path = self.root.join(path_str);

        let slice_res = scout_code::backward_slice_file(&full_path, line_num, var)?;
        let json_val = serde_json::to_value(&slice_res)?;
        let text = format!(
            "### Sliced Function `{}` (lines {}-{} -> {} kept)\n```{}\n{}\n```",
            slice_res.function_name,
            line_num,
            line_num,
            slice_res.kept_lines_count,
            scout_core::Lang::from_path(&full_path),
            slice_res.sliced_text
        );
        Ok((text, json_val))
    }
}
