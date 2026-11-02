//! `rekh_graph` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_graph",
        "description": "Code dependency graph analysis: Tarjan's strongly connected components (SCC), circular dependencies, and topological ordering.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "description": "scc | cycles", "default": "cycles" }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_graph(&self, args: &Value) -> Result<(String, Value)> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("cycles");
        let store = Store::open(&self.root)?;
        let scc_report = scout_code::analyze_scc(store.conn())?;

        let text = match action {
            "scc" => format!(
                "### Strongly Connected Components ({} components across {} files)\n- Circular dependency cycles detected: {}",
                scc_report.total_sccs, scc_report.total_nodes, scc_report.cycles.len()
            ),
            _ => {
                let mut out = format!(
                    "### Dependency Cycles & Topological Ordering\n- Found {} circular dependency cycles.\n",
                    scc_report.cycles.len()
                );
                for (i, c) in scc_report.cycles.iter().enumerate() {
                    out.push_str(&format!("{}. Cycle between {} files: {}\n", i + 1, c.len(), c.join(" <-> ")));
                }
                out
            }
        };
        let json_val = serde_json::to_value(&scc_report)?;
        Ok((text, json_val))
    }
}
