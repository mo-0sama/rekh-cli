//! `rekh_ask` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_ask",
        "description": "Answer a factual question from the code index or a data file without any LLM: where a symbol is defined, who calls it, which tests reach it, its git history, row counts in JSON/CSV. English or Arabic. Says so when it cannot answer exactly.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "question": { "type": "string", "description": "e.g. who calls parse_config" },
                "budget": { "type": "integer", "default": 1200 }
            },
            "required": ["question"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_ask(&self, args: &Value) -> Result<(String, Value)> {
        let q = args
            .get("question")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: question"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1200) as usize;
        let store = Store::open(&self.root).ok();
        let res = scout_read::ask::ask(&self.root, store.as_ref(), q, budget)?;
        let data = serde_json::to_value(&res)?;
        Ok((res.text, data))
    }
}
