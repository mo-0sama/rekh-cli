//! `rekh_run` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_run",
        "description": "Run a build, test, or git command with timeout and destructive guard. Parses errors, removes ANSI noise, deduplicates repetitive errors, and emits structured diagnostics. Prefer this over raw bash.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Shell command to execute" },
                "budget": { "type": "integer", "description": "Token budget for excerpt output", "default": 1000 },
                "timeout": { "type": "integer", "description": "Timeout in seconds", "default": 600 },
                "no_cache": { "type": "boolean", "description": "Bypass workspace cache", "default": false },
                "allow_unsafe": { "type": "boolean", "description": "Bypass destructive command guard", "default": false }
            },
            "required": ["command"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_run(&self, args: &Value) -> Result<(String, Value)> {
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing command"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
        let timeout_secs = args.get("timeout").and_then(|v| v.as_u64()).unwrap_or(600);
        let no_cache = args
            .get("no_cache")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let allow_unsafe = args
            .get("allow_unsafe")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let opts = ExecOptions {
            cwd: self.root.clone(),
            timeout: Duration::from_secs(timeout_secs),
            use_cache: !no_cache,
            allow_unsafe,
            excerpt_budget: budget,
        };

        let store = Store::open(&self.root)?;
        let report = scout_shell::execute(Some(&store), command, &opts)?;
        scout_shell::workflows::record_green_if_test_run(&store, &self.root, command, &report);
        let section = run_section(&report);
        let brief = assemble(
            command,
            vec![section],
            report.raw_tokens,
            budget,
            report.elapsed_ms,
        );
        let markdown = render_markdown(&brief);
        let json_val = serde_json::to_value(&report)?;
        Ok((markdown, json_val))
    }
}
