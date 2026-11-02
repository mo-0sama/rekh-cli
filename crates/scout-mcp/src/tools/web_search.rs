//! `rekh_web_search` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_web_search",
        "description": "Search the web with privacy-respecting search providers (SearXNG, Brave, DDG). Prefer over manual web queries.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search query" },
                "fetch": { "type": "integer", "description": "Number of top results to fetch", "default": 3 },
                "budget": { "type": "integer", "description": "Token budget", "default": 2000 }
            },
            "required": ["query"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_web_search(&self, args: &Value) -> Result<(String, Value)> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing query"))?;
        let fetch = args.get("fetch").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(2000) as usize;

        let store = Store::open(&self.root).ok();
        let search_res = scout_web::web_search(query, fetch, budget, store.as_ref())?;

        let mut md = format!(
            "## Web Search: \"{query}\" ({} hits, {} pages fetched)\n\n",
            search_res.hits.len(),
            search_res.pages.len()
        );
        for hit in &search_res.hits {
            md.push_str(&format!(
                "- [{}]({}): {}\n",
                hit.title, hit.url, hit.snippet
            ));
        }

        if !search_res.pages.is_empty() {
            md.push_str("\n### Fetched Content\n\n");
            for page in &search_res.pages {
                md.push_str(&format!(
                    "#### [{}]({})\n\n{}\n\n",
                    page.title, page.url, page.markdown
                ));
            }
        }

        let json_val = serde_json::to_value(&search_res)?;
        Ok((md, json_val))
    }
}
