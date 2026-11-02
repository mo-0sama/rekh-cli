//! `rekh_merge` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_merge",
        "description": "3-way AST merge: merge non-overlapping symbol additions from two branches while leaving real conflicts untouched.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "file": { "type": "string", "description": "Path to conflicted file on disk" },
                "ours": { "type": "string", "description": "Optional branch name or ours file" },
                "theirs": { "type": "string", "description": "Optional branch name or theirs file" },
                "base": { "type": "string", "description": "Optional base file for 3-way merge" }
            },
            "required": ["file"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_merge(&self, args: &Value) -> Result<(String, Value)> {
        let file = args
            .get("file")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing file"))?;
        let full_file = self.root.join(file);
        let ours = args.get("ours").and_then(|v| v.as_str());
        let theirs = args.get("theirs").and_then(|v| v.as_str());
        let base = args.get("base").and_then(|v| v.as_str());

        let report = if let (Some(o), Some(t)) = (ours, theirs) {
            let full_o = self.root.join(o);
            let full_t = self.root.join(t);
            if full_o.exists() && full_t.exists() {
                let full_b = if let Some(b) = base {
                    self.root.join(b)
                } else {
                    full_o.clone()
                };
                scout_code::merge_3way_files(&full_b, &full_o, &full_t, Some(&full_file))?
            } else {
                scout_code::merge_branches(&full_file, o, t, Some(&full_file), &self.root)?
            }
        } else {
            scout_code::merge_conflicted_file(&full_file)?
        };

        let summary = format!(
            "Merge `{}`: {} conflicts found, {} resolved cleanly, {} remaining.",
            report.file_path,
            report.conflicts_found,
            report.conflicts_resolved,
            report.conflicts_remaining
        );
        let json_val = serde_json::to_value(&report)?;
        Ok((summary, json_val))
    }
}
