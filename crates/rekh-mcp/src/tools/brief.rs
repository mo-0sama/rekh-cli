//! `rekh_brief` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_brief",
        "description": "Generate a full token-budgeted Brief for a task with workspace summary, diagnostics, relevant code, and provenance. Prefer this over multiple raw queries.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": { "type": "string", "description": "Task description or problem statement" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 2000 },
                "run": { "type": "string", "description": "Optional build/test command to run and include" }
            },
            "required": ["task"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_brief(&self, args: &Value) -> Result<(String, Value)> {
        let brief = self.build_brief(args)?;
        let markdown = render_markdown(&brief);
        let json_val = serde_json::to_value(&brief)?;
        Ok((markdown, json_val))
    }

    /// Assembles the budgeted Brief for `args` (`task`, `budget`, `run`, `depth`).
    pub(crate) fn build_brief(&self, args: &Value) -> Result<scout_core::Brief> {
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing task"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(2000) as usize;
        let run_cmd = args.get("run").and_then(|v| v.as_str());
        let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(2) as usize;

        let started = Instant::now();
        let store = Store::open(&self.root)?;
        let mut sections = Vec::new();
        let mut raw = 0;

        let ws = scout_brief::workspace_section(&self.root);
        sections.push(ws);

        if let Some(cmd) = run_cmd {
            let opts = ExecOptions {
                cwd: self.root.clone(),
                timeout: Duration::from_secs(600),
                use_cache: true,
                allow_unsafe: false,
                excerpt_budget: 1000,
            };
            let report = scout_shell::execute(Some(&store), cmd, &opts)?;
            raw += report.raw_tokens;
            sections.push(run_section(&report));
        }

        if let Some(shape_sec) = scout_code::build_type_shapes_section(
            store.conn(),
            &self.root,
            &sections,
            depth,
            budget,
        ) {
            raw += scout_pack::tokens::count(&shape_sec.items[0].text);
            sections.push(shape_sec);
        }

        let elapsed = started.elapsed().as_millis() as u64;
        Ok(assemble(task, sections, raw, budget, elapsed))
    }
}
