//! `rekh_mutate_diff` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_mutate_diff",
        "description": "Differential AST mutation testing on the uncommitted diff, run against the impacted unit tests. Reports surviving mutants (changed code the tests do not pin down). Temporary edits are rolled back.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "max_mutants": { "type": "integer", "description": "Maximum mutants to evaluate", "default": 10 },
                "test_command": { "type": "string", "description": "Base test command to narrow to impacted tests (default: detected)" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 600 }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_mutate_diff(&self, args: &Value) -> Result<(String, Value)> {
        let max_mutants = args
            .get("max_mutants")
            .and_then(|v| v.as_u64())
            .unwrap_or(10) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(600) as usize;
        let base = args
            .get("test_command")
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| scout_recipes::default_test_command(&self.root));

        scout_daemon::get_service(&self.root).refresh()?;
        let store = Store::open(&self.root)?;
        let out = scout_shell::workflows::run_mutate_diff(
            &store,
            &self.root,
            &base,
            max_mutants,
            budget,
        )?;
        let mut lines = vec![format!(
            "## Mutation score {:.0}% ({} killed, {} survived, {} timed out, {} uncompilable; {} evaluated, run {})",
            out.report.mutation_score_pct,
            out.report.killed,
            out.report.survived,
            out.report.timed_out,
            out.uncompilable,
            out.report.total_evaluated,
            out.run_id
        )];
        lines.extend(out.markdown.lines().map(str::to_string));
        let text = scout_pack::budget::fit_lines(&lines, budget);
        let json_val = json!({
            "run_id": out.run_id,
            "git_diff_hash": out.git_diff_hash,
            "uncompilable": out.uncompilable,
            "report": out.report,
        });
        Ok((text, json_val))
    }
}
