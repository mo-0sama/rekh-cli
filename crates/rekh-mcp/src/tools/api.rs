//! `rekh_api` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_api",
        "description": "Offline API lookup: inspect signatures, doc comments and source definitions from locked dependencies without web access.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Symbol or package name (e.g. `serde_json::from_str`, `axios.get`)" },
                "lang": { "type": "string", "description": "Optional ecosystem/language (rust, ts, py)" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
            },
            "required": ["name"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_api(&self, args: &Value) -> Result<(String, Value)> {
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required parameter: name"))?;
        let lang = args.get("lang").and_then(|v| v.as_str());
        let budget = args
            .get("budget")
            .and_then(|v| v.as_u64())
            .map(|b| b as usize)
            .unwrap_or(1500);

        let opts = scout_read::api::ApiLookupOptions { lang, budget };
        let res = scout_read::api::lookup_api(&self.root, name, &opts)?;
        let text = res.render(budget);
        let val = serde_json::to_value(&res)?;
        Ok((text, val))
    }
}
