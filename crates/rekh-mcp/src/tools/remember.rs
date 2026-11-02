//! `rekh_remember` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_remember",
        "description": "Store a memory with automatic deduplication, importance, and tags.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "content": { "type": "string", "description": "Memory text content" },
                "key": { "type": "string", "description": "Optional unique key for upsert" },
                "tags": { "type": "array", "items": { "type": "string" }, "description": "Tags" },
                "kind": { "type": "string", "description": "working | episodic | semantic", "default": "semantic" },
                "importance": { "type": "number", "description": "Importance score 1.0 - 5.0", "default": 3.0 }
            },
            "required": ["content"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_remember(&self, args: &Value) -> Result<(String, Value)> {
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing content"))?;
        let key = args
            .get("key")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("workspace")
            .to_string();
        let kind = args
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("semantic")
            .to_string();
        let importance = args
            .get("importance")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();

        let mem_store = if scope == "global" {
            scout_memory::MemoryStore::open_global()?
        } else {
            scout_memory::MemoryStore::open_workspace(&self.root)?
        };

        let stored = mem_store.remember(scout_memory::RememberOptions {
            scope,
            kind,
            key,
            content: content.to_string(),
            tags,
            importance,
        })?;

        let text = format!(
            "Stored memory **{}** (id: {}, access_count: {})",
            stored.key, stored.id, stored.access_count
        );
        let json_val = serde_json::to_value(&stored)?;
        Ok((text, json_val))
    }
}
