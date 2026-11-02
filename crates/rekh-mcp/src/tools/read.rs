//! `rekh_read` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_read",
        "description": "Read a file the cheapest faithful way: code gets an outline with expand handles, JSON/NDJSON/CSV get a schema plus the most informative rows, lockfiles a package summary, logs collapsed stack traces and templates, markdown a heading tree. Prefer this over reading whole files.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File or directory under the workspace root" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 },
                "query": { "type": "string", "description": "Focus prose on this query" },
                "force": { "type": "boolean", "description": "Read minified or oversized files anyway", "default": false }
            },
            "required": ["path"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_read(&self, args: &Value) -> Result<(String, Value)> {
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: path"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;
        let store = Store::open(&self.root).ok();
        let res = scout_read::read_path(
            Path::new(path_str),
            &self.root,
            store.as_ref(),
            &scout_read::ReadOptions {
                budget,
                query: args.get("query").and_then(|v| v.as_str()),
                force: args.get("force").and_then(|v| v.as_bool()).unwrap_or(false),
            },
        )?;
        let data = serde_json::to_value(&res)?;
        Ok((res.text, data))
    }
}
