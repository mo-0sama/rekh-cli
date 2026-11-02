//! `rekh_search` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_search",
        "description": "Code search using hybrid BM25 lexical, exact ripgrep, and MMR reranking. Prefer this over raw shell grep or find. Use rekh_expand for detail.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search query terms or code identifier" },
                "budget": { "type": "integer", "description": "Token budget cap for search results", "default": 1500 },
                "limit": { "type": "integer", "description": "Max hits to return", "default": 20 },
                "regex": { "type": "boolean", "description": "Treat query as regex", "default": false },
                "scope": { "type": "string", "description": "Optional sub-project name or path prefix scope" },
                "semantic": { "type": "boolean", "description": "Enable conceptual/semantic search expansion", "default": false },
                "changed": { "type": "boolean", "description": "Filter results to uncommitted changed files", "default": false },
                "since": { "type": "string", "description": "Filter results to files changed since revision" }
            },
            "required": ["query"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_search(&self, args: &Value) -> Result<(String, Value)> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing query"))?;
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;
        let regex = args.get("regex").and_then(|v| v.as_bool()).unwrap_or(false);
        let scope = args.get("scope").and_then(|v| v.as_str());

        let changed = args
            .get("changed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let since = args.get("since").and_then(|v| v.as_str());
        let file_filter = if changed || since.is_some() {
            Some(scout_search::git_changed_files(&self.root, changed, since)?)
        } else {
            None
        };

        let res = scout_search::search_filtered(
            &self.root,
            query,
            limit,
            budget,
            regex,
            scope,
            file_filter.as_ref(),
        )?;
        let section = Section {
            title: format!(
                "Search: \"{}\" ({} results, {}ms)",
                res.query,
                res.items.len(),
                res.elapsed_ms
            ),
            stable: false,
            items: res.items.clone(),
            handle: None,
            elided: 0,
        };
        let brief = assemble(
            &format!("search \"{query}\""),
            vec![section],
            0,
            budget,
            res.elapsed_ms,
        );
        let markdown = render_markdown(&brief);
        let json_val = serde_json::to_value(&res)?;
        Ok((markdown, json_val))
    }
}
