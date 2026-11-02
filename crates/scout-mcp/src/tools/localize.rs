//! `rekh_localize` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_localize",
        "description": "Hybrid Ochiai spectrum + backward-slice fault localization for a failing test: ranks the statements most likely to hold the bug. Instruments target functions temporarily and restores them.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "test": { "type": "string", "description": "Failing test name (filter for the project's test runner)" },
                "also_tests": { "type": "array", "items": { "type": "string" }, "description": "Extra tests expected to pass, for comparison" },
                "targets": { "type": "array", "items": { "type": "string" }, "description": "Functions to instrument as `path/to/file.ext::function` (default: auto-discovered)" },
                "test_command": { "type": "string", "description": "Base test command (default: detected)" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 800 }
            },
            "required": ["test"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_localize(&self, args: &Value) -> Result<(String, Value)> {
        let test = args
            .get("test")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing test"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(800) as usize;
        let strings = |key: &str| -> Vec<String> {
            args.get(key)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        let targets = strings("targets")
            .iter()
            .map(|t| {
                t.split_once("::")
                    .map(|(f, n)| (PathBuf::from(f), n.trim().to_string()))
                    .ok_or_else(|| {
                        anyhow!("target must be `path/to/file.ext::function`, got `{t}`")
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let base = args
            .get("test_command")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| scout_recipes::default_test_command(&self.root));

        scout_daemon::get_service(&self.root).refresh()?;
        let store = Store::open(&self.root)?;
        let out = scout_shell::workflows::run_localize_test(
            &store,
            &self.root,
            &base,
            test,
            &strings("also_tests"),
            targets,
            budget,
        )?;
        let text = if out.markdown.is_empty() {
            format!("No suspects found for `{test}`.")
        } else {
            out.markdown.clone()
        };
        let json_val = json!({
            "failing": out.failing,
            "passing": out.passing,
            "timed_out": out.timed_out,
            "elapsed_ms": out.elapsed_ms,
            "suspects": out.suspects,
        });
        Ok((text, json_val))
    }
}
