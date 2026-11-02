//! `rekh_db_env` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_db_env",
        "description": "Database schema introspection, unindexed FK / N+1 query auditing, env variable drift checking, and polyglot contract bridging.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["db_schema", "db_audit", "env_drift", "bridge"] },
                "budget": { "type": "integer", "default": 600 }
            },
            "required": ["action"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_db_env(&self, args: &Value) -> Result<(String, Value)> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing action (db_schema, db_audit, env_drift, bridge)"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(600) as usize;

        match action {
            "db_schema" => {
                let tables = scout_data::db::introspect_schema(&self.root)?;
                let summary = scout_data::db::render_schema(&tables, budget);
                let val = serde_json::to_value(&tables)?;
                Ok((summary, val))
            }
            "db_audit" => {
                let audit = scout_data::db::audit_database(&self.root)?;
                let summary = audit.render(budget);
                let val = serde_json::to_value(&audit)?;
                Ok((summary, val))
            }
            "env_drift" => {
                let report = scout_data::env::check_env_drift(&self.root)?;
                let summary = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((summary, val))
            }
            "bridge" => {
                let mut store = Store::open(&self.root)?;
                let report = scout_code::bridge::scan_workspace_bridges(&self.root, &mut store)?;
                let summary = format!(
                    "### Polyglot Bridge Analysis\n- Matched pairs: {}\n- Unmatched backend routes: {}\n- Unmatched frontend calls: {}\n- DTO warnings: {}",
                    report.matched_bridges.len(),
                    report.unmatched_backend_routes.len(),
                    report.unmatched_frontend_calls.len(),
                    report.dto_drift_warnings.len()
                );
                let val = serde_json::to_value(&report)?;
                Ok((summary, val))
            }
            other => Err(anyhow!("unsupported db_env action: '{other}'")),
        }
    }
}
