//! `rekh_clusters` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_clusters",
        "description": "Louvain modularity clustering over the confidence-weighted call graph: architectural modules with key symbols (`rekh map --clusters`). Persists the graph and clusters to the index.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "min_confidence": { "type": "number", "description": "Ignore call edges below this confidence weight (0.0-1.0)", "default": 0.0 },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_clusters(&self, args: &Value) -> Result<(String, Value)> {
        let min_confidence = args
            .get("min_confidence")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if !(0.0..=1.0).contains(&min_confidence) {
            return Err(anyhow!("min_confidence must be between 0.0 and 1.0"));
        }
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;
        scout_daemon::get_service(&self.root).refresh()?;
        let store = Store::open(&self.root)?;
        let report = scout_code::cluster_map::build_cluster_map(
            store.conn(),
            &self.root,
            min_confidence,
            budget,
        )?;
        let json_val = serde_json::to_value(&report)?;
        Ok((report.text, json_val))
    }
}
