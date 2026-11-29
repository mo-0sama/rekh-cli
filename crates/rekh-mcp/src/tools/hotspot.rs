//! `rekh_hotspot` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_hotspot",
        "description": "Calculates cognitive complexity x commit frequency hotspots and hidden temporal co-change couplings.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "default": 10 },
                "budget": { "type": "integer", "default": 600 },
                "since": { "type": "integer", "default": 180, "description": "Analysis window in days" }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_hotspot(&self, args: &Value) -> Result<(String, Value)> {
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(600) as usize;
        let since = args.get("since").and_then(|v| v.as_u64()).unwrap_or(180) as u32;

        let hotspots = rekh_data::hotspot::compute_hotspots_since(&self.root, limit, since)?;
        let report = rekh_data::hotspot::HotspotReport {
            top_hotspots: hotspots,
            coupling_alerts: Vec::new(),
            since_days: since,
        };
        let text = report.render(budget);
        let val = serde_json::to_value(&report)?;
        Ok((text, val))
    }
}
