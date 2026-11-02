//! `rekh_bisect` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_bisect",
        "description": "Call-graph filtered commit bisection and intra-commit AST hunk isolation for regression hunting.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "test_name": { "type": "string", "description": "Failing test name or pattern" },
                "good_rev": { "type": "string", "description": "Known good git revision", "default": "HEAD~30" },
                "budget": { "type": "integer", "default": 500 }
            },
            "required": ["test_name"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_bisect(&self, args: &Value) -> Result<(String, Value)> {
        let test_name = args
            .get("test_name")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing test_name"))?;
        let good_rev = args
            .get("good_rev")
            .and_then(Value::as_str)
            .unwrap_or("HEAD~30");

        let opts = scout_shell::bisect::BisectOptions {
            cwd: self.root.clone(),
            good_rev: good_rev.to_string(),
            ..Default::default()
        };
        let report = scout_shell::bisect::run_bisect(test_name, &opts)?;
        let summary = report.to_markdown();
        let val = serde_json::to_value(&report)?;
        Ok((summary, val))
    }
}
