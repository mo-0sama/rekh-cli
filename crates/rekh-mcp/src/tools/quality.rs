//! `rekh_quality` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_quality",
        "description": "Static code quality linters: detects O(N^2) loops, blocking I/O in async, SemVer public API breaking changes, and dead code.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "subcommand": { "type": "string", "enum": ["perf", "semver", "dead"] },
                "changed": { "type": "boolean", "default": false },
                "since": { "type": "string" },
                "clean": { "type": "boolean", "default": false },
                "budget": { "type": "integer", "default": 800 }
            },
            "required": ["subcommand"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_quality(&self, args: &Value) -> Result<(String, Value)> {
        let subcommand = args
            .get("subcommand")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing subcommand (perf, semver, dead)"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(800) as usize;

        match subcommand {
            "perf" => {
                let changed = args
                    .get("changed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let report = scout_code::perf_check::check_workspace(&self.root, changed)?;
                let text = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((text, val))
            }
            "semver" => {
                let since = args.get("since").and_then(Value::as_str);
                let report = scout_code::semver::check_semver(&self.root, since)?;
                let text = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((text, val))
            }
            "dead" => {
                let clean = args.get("clean").and_then(Value::as_bool).unwrap_or(false);
                let report = if clean {
                    scout_code::dead::clean_dead_code(&self.root)?
                } else {
                    scout_code::dead::scan_dead_code(&self.root)?
                };
                let text = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((text, val))
            }
            other => Err(anyhow!("unknown quality subcommand: '{other}'")),
        }
    }
}
