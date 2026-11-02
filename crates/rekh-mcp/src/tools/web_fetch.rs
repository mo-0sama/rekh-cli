//! `rekh_web_fetch` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_web_fetch",
        "description": "Fetch and extract clean Markdown from a web URL, stripping boilerplate nav/footer with Readability extraction and TextRank sentence reduction. Prefer over raw curl.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "URL to fetch" },
                "query": { "type": "string", "description": "Optional query to focus extractive reduction" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1200 }
            },
            "required": ["url"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_web_fetch(&self, args: &Value) -> Result<(String, Value)> {
        let url = args
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing url"))?;
        let query = args.get("query").and_then(|v| v.as_str());
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1200) as usize;

        let store = Store::open(&self.root).ok();
        let res = scout_web::fetch_and_extract(url, query, budget, store.as_ref())?;

        let handle_str = res.blob_handle.as_deref().unwrap_or("none");
        let header = format!(
            "## [{}]({})\n*Tokens: {} (raw: {}), Handle: {}*\n\n",
            res.title, res.url, res.reduced_token_count, res.raw_token_count, handle_str
        );
        let md = format!("{}{}", header, res.markdown);

        let json_val = serde_json::to_value(&res)?;
        Ok((md, json_val))
    }
}
