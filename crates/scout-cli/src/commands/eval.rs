//! `eval` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Eval { tasks, budget } = cmd else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "eval", config, 2000);
    let tasks_path = tasks
        .or_else(|| {
            let p1 = root.join("engine/eval/tasks.toml");
            if p1.exists() {
                Some(p1)
            } else {
                let p2 = root.join("eval/tasks.toml");
                if p2.exists() {
                    Some(p2)
                } else {
                    None
                }
            }
        })
        .context("Could not find evaluation tasks TOML file. Specify --tasks <path>.")?;

    let content = std::fs::read_to_string(&tasks_path)
        .with_context(|| format!("Reading tasks from {}", tasks_path.display()))?;
    let tasks_file: EvalTasksFile =
        toml::from_str(&content).with_context(|| format!("Parsing {}", tasks_path.display()))?;

    run_eval(&root, tasks_file.task, budget, cli.json, cli.format)?;
    Ok(ExitCode::SUCCESS)
}

#[derive(serde::Deserialize)]
pub struct EvalTasksFile {
    pub task: Vec<EvalTask>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct EvalTask {
    pub id: String,
    pub query: String,
    #[serde(default)]
    pub recipe: Option<String>,
    #[serde(default)]
    pub expected_recipe: Option<String>,
    #[serde(default)]
    pub naive_files: Vec<String>,
    #[serde(default)]
    pub naive_commands: Vec<String>,
    #[serde(default)]
    pub naive_tokens: usize,
    pub expected_facts: Vec<String>,
}

#[derive(serde::Serialize)]
pub(crate) struct EvalResult {
    id: String,
    recipe: String,
    expected_recipe: Option<String>,
    route_matched: bool,
    naive_tokens: usize,
    brief_tokens: usize,
    reduction_pct: f64,
    facts_met: bool,
    missing_facts: Vec<String>,
}

pub(crate) fn run_eval(
    root: &Path,
    tasks: Vec<EvalTask>,
    default_budget: usize,
    json_mode: bool,
    format: OutputFormat,
) -> Result<()> {
    let mut results = Vec::new();
    let mut total_reduction = Vec::new();
    let mut facts_met_count = 0;
    let mut routing_correct_count = 0;

    let all_recipes = scout_recipes::load_all_recipes(root);

    for t in &tasks {
        // Compute naive baseline by counting real tokens in naive_files and naive_commands
        let mut naive_tokens = 0;
        for file in &t.naive_files {
            let p = root.join(file);
            let content = std::fs::read_to_string(&p).map_err(|e| {
                anyhow!(
                    "eval error: naive file '{}' cannot be read: {}",
                    p.display(),
                    e
                )
            })?;
            naive_tokens += scout_pack::tokens::count(&content);
        }
        for cmd in &t.naive_commands {
            let output = std::process::Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .current_dir(root)
                .output()
                .map_err(|e| anyhow!("eval error: naive command '{}' failed: {}", cmd, e))?;
            let text = String::from_utf8_lossy(&output.stdout);
            naive_tokens += scout_pack::tokens::count(&text);
        }
        if naive_tokens == 0 && t.naive_tokens > 0 {
            naive_tokens = t.naive_tokens;
        }
        if naive_tokens < 500 {
            anyhow::bail!(
                "eval error: naive baseline for task '{}' is too small ({} < 500 tokens)",
                t.id,
                naive_tokens
            );
        }

        // Run with forced recipe if explicitly specified, otherwise exercise intent routing
        let (selected_recipe, brief) = if let Some(ref forced) = t.recipe {
            let b = scout_recipes::run_recipe_or_route(
                root,
                &t.query,
                Some(forced),
                default_budget,
                false,
            )
            .unwrap_or_else(|e| {
                let section = scout_core::Section {
                    title: "Error".to_string(),
                    stable: false,
                    items: vec![scout_core::Item::new(
                        format!("Error evaluating task: {}", e),
                        1.0,
                    )],
                    handle: None,
                    elided: 0,
                };
                assemble(&t.query, vec![section], naive_tokens, default_budget, 0)
            });
            (forced.clone(), b)
        } else {
            let chosen = match scout_recipes::route_intent(&t.query, &all_recipes) {
                scout_recipes::RouteDecision::Selected { recipe, .. } => recipe.name,
                scout_recipes::RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
            };
            let b = scout_recipes::run_recipe_or_route(
                root,
                &t.query,
                if chosen == "ambiguous" {
                    None
                } else {
                    Some(&chosen)
                },
                default_budget,
                false,
            )
            .unwrap_or_else(|e| {
                let section = scout_core::Section {
                    title: "Error".to_string(),
                    stable: false,
                    items: vec![scout_core::Item::new(
                        format!("Error evaluating task: {}", e),
                        1.0,
                    )],
                    handle: None,
                    elided: 0,
                };
                assemble(&t.query, vec![section], naive_tokens, default_budget, 0)
            });
            (chosen, b)
        };

        let target_expected = t.expected_recipe.as_ref().or(t.recipe.as_ref());
        let route_matched = match target_expected {
            Some(exp) => exp == &selected_recipe,
            None => true,
        };
        if route_matched {
            routing_correct_count += 1;
        }

        let rendered = render_brief(&brief, format);
        let brief_tokens = scout_pack::tokens::count(&rendered);

        // Fact matching runs on the rendered Brief minus its title line (# Brief: <query>)
        let rendered_body = match rendered.find('\n') {
            Some(idx) => &rendered[idx + 1..],
            None => "",
        };
        let body_lower = rendered_body.to_lowercase();

        let mut missing = Vec::new();
        for f in &t.expected_facts {
            if !body_lower.contains(&f.to_lowercase()) {
                missing.push(f.clone());
            }
        }
        let facts_met = missing.is_empty();
        if facts_met {
            facts_met_count += 1;
        }

        let reduction_pct = if naive_tokens > 0 {
            ((naive_tokens.saturating_sub(brief_tokens)) as f64 / naive_tokens as f64) * 100.0
        } else {
            0.0
        };
        total_reduction.push(reduction_pct);

        results.push(EvalResult {
            id: t.id.clone(),
            recipe: selected_recipe,
            expected_recipe: t.expected_recipe.clone(),
            route_matched,
            naive_tokens,
            brief_tokens,
            reduction_pct,
            facts_met,
            missing_facts: missing,
        });
    }

    total_reduction.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_reduction = if total_reduction.is_empty() {
        0.0
    } else {
        total_reduction[total_reduction.len() / 2]
    };

    let routing_pct = if tasks.is_empty() {
        0.0
    } else {
        (routing_correct_count as f64 / tasks.len() as f64) * 100.0
    };

    if json_mode {
        println!(
            "{}",
            serde_json::json!({
                "results": results,
                "total_tasks": tasks.len(),
                "routing_correct_count": routing_correct_count,
                "routing_accuracy_pct": routing_pct,
                "facts_met_count": facts_met_count,
                "median_reduction_pct": median_reduction,
                "passed": median_reduction >= 60.0 && facts_met_count >= 13 && routing_pct >= 85.0,
            })
        );
    } else {
        println!("### Scout Token-Savings & Fact-Retention Evaluation");
        println!();
        println!("| Task ID | Recipe | Route Match | Naive Tokens | Scout Tokens | Reduction | Key Facts Present |");
        println!("|---|---|---|---|---|---|---|");
        for r in &results {
            let facts_str = if r.facts_met {
                "Yes (100%)".to_string()
            } else {
                format!("Missing: {}", r.missing_facts.join(", "))
            };
            let match_str = if r.route_matched {
                "Yes".to_string()
            } else {
                format!("No (exp: {})", r.expected_recipe.as_deref().unwrap_or("?"))
            };
            println!(
                "| {} | {} | {} | {} | {} | {:.1}% | {} |",
                r.id,
                r.recipe,
                match_str,
                r.naive_tokens,
                r.brief_tokens,
                r.reduction_pct,
                facts_str
            );
        }
        println!();
        println!(
            "- **Routing Accuracy:** {}/{} ({:.1}%)",
            routing_correct_count,
            tasks.len(),
            routing_pct
        );
        println!(
            "- **Median Token Reduction:** {:.1}% (Target: >= 60%)",
            median_reduction
        );
        println!(
            "- **Key Fact Retention:** {}/{} tasks with all key facts present (Target: >= 13/15)",
            facts_met_count,
            tasks.len()
        );
        let passed = median_reduction >= 60.0 && facts_met_count >= 13 && routing_pct >= 85.0;
        println!(
            "- **Evaluation Status:** {}",
            if passed { "PASSED" } else { "FAILED" }
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_eval_expected_facts_do_not_leak_from_task_query() {
        let cwd = std::env::current_dir().unwrap();
        let root = scout_core::find_root(&cwd);
        let tasks_path = root.join("engine/eval/tasks.toml");
        assert!(
            tasks_path.exists(),
            "tasks.toml must exist at {}",
            tasks_path.display()
        );

        let content = std::fs::read_to_string(&tasks_path).unwrap();
        let tasks_file: EvalTasksFile = toml::from_str(&content).unwrap();

        let mut violations = Vec::new();
        for task in &tasks_file.task {
            let q_lower = task.query.to_lowercase();
            for fact in &task.expected_facts {
                let f_lower = fact.to_lowercase();
                if q_lower.contains(&f_lower) {
                    violations.push(format!(
                        "Task '{}': expected fact '{}' is a substring of query '{}'",
                        task.id, fact, task.query
                    ));
                }
            }
        }

        assert!(
            violations.is_empty(),
            "Found fact leakage from task query into expected facts:\n{}",
            violations.join("\n")
        );
    }
}
