//! `rekh_outline` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_outline",
        "description": "Outline file or directory: signatures only with expand handles [h:...] for folded bodies, ranked by PageRank for directories.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Target file or directory path" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
            },
            "required": ["path"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_outline(&self, args: &Value) -> Result<(String, Value)> {
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: path"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;

        let store = Store::open(&self.root).ok();
        let target_path = Path::new(path_str);
        let res = scout_code::outline_target(target_path, &self.root, store.as_ref(), budget)?;

        let (text, data) = match res {
            scout_code::OutlineResult::File(f) => {
                let json_val = serde_json::to_value(&f)?;
                (f.text, json_val)
            }
            scout_code::OutlineResult::Directory(d) => {
                let json_val = serde_json::to_value(&d)?;
                (d.text, json_val)
            }
        };

        Ok((text, data))
    }
}
