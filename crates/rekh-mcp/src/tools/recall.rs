//! `rekh_recall` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_recall",
        "description": "Recall memories relevant to a query, scored by BM25, recency, and importance. Prefer for recalling past conventions or decisions.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Memory query" },
                "limit": { "type": "integer", "description": "Max memories to retrieve", "default": 8 },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 500 }
            },
            "required": ["query"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_recall(&self, args: &Value) -> Result<(String, Value)> {
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(500) as usize;
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let mem_store = scout_memory::MemoryStore::open_workspace(&self.root)?;
        let memories = mem_store.recall(scout_memory::RecallOptions {
            query: query.to_string(),
            scope,
            kind: None,
            limit,
            budget,
        })?;

        let mut md = format!("## Memories: \"{query}\" ({} recalled)\n\n", memories.len());
        for mem in &memories {
            let score_str = mem
                .score
                .map(|s| format!(" [score: {:.2}]", s))
                .unwrap_or_default();
            md.push_str(&format!(
                "- **{}** (scope: {}, kind: {}){}:\n  {}\n\n",
                mem.key, mem.scope, mem.kind, score_str, mem.content
            ));
        }

        let json_val = serde_json::to_value(&memories)?;
        Ok((md, json_val))
    }
}
