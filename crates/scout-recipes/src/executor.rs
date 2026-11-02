use crate::detect::ProjectInfo;
use crate::schema::{Recipe, Step};
use anyhow::Result;
use regex::Regex;
use scout_brief::{run_section, workspace_section};
use scout_code::{expand_target, RefGraph};
use scout_core::{Brief, Item, Provenance, Section};
use scout_shell::{execute as shell_execute, ExecOptions};
use scout_store::Store;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub struct ExecutionContext<'a> {
    pub root: &'a Path,
    pub task: &'a str,
    pub query: String,
    pub budget: usize,
    pub project_info: ProjectInfo,
    pub store: Option<Store>,
    pub incomplete_index: Option<String>,
}

pub fn execute_recipe(recipe: &Recipe, ctx: &ExecutionContext) -> Result<Brief> {
    let started = Instant::now();
    let (sections, extra_raw) = collect_recipe_sections(recipe, ctx)?;
    let elapsed = started.elapsed().as_millis() as u64;
    let unreduced = scout_brief::unreduced_tokens(ctx.task, &sections, ctx.budget, elapsed);
    let raw_tokens = unreduced + extra_raw;
    let quotas = recipe.get_quotas();
    Ok(scout_brief::assemble_with_quotas(
        ctx.task, sections, raw_tokens, ctx.budget, elapsed, &quotas,
    ))
}

pub fn collect_recipe_sections(
    recipe: &Recipe,
    ctx: &ExecutionContext,
) -> Result<(Vec<Section>, usize)> {
    let mut sections = Vec::new();
    let mut raw_tokens = 0;

    // Add workspace section
    let mut ws = workspace_section(ctx.root);
    if let Some(ref note) = ctx.incomplete_index {
        ws.items.push(Item::new(note.clone(), 1.0));
    }
    // Add detected project info as a stable item
    if let Some(ref b) = ctx.project_info.build_command {
        ws.items.push(Item::new(format!("Build: {}", b), 1.0));
    }
    if let Some(ref t) = ctx.project_info.test_command {
        ws.items.push(Item::new(format!("Test: {}", t), 1.0));
    }
    sections.push(ws);

    // Build topological order from DAG needs
    let step_order = build_execution_order(&recipe.steps)?;
    let mut step_outputs: HashMap<String, Value> = HashMap::new();

    // Step excerpts are single items that the assembler keeps or drops whole. Dividing the full
    // budget among them leaves no room for the Workspace section and the section headers, so the
    // last excerpt would be dropped entirely. Reserve that fixed overhead first.
    let fixed_tokens: usize = sections
        .iter()
        .flat_map(|sec| sec.items.iter())
        .map(|it| scout_pack::tokens::count(&scout_brief::render_item(it)))
        .sum();
    let overhead = fixed_tokens + 40 * recipe.steps.len() + 60;
    let usable_budget = ctx.budget.saturating_sub(overhead).max(ctx.budget / 2);

    let quotas = recipe.get_quotas();
    let per_step_budget = (usable_budget / recipe.steps.len().max(1)).max(400);

    for step in step_order {
        let step_weight = quotas
            .get(&step.id)
            .or_else(|| quotas.get(&step.tool))
            .copied();
        let step_budget = match step_weight {
            Some(w) => ((usable_budget as f64 * w) as usize).max(300),
            None => per_step_budget,
        };
        match execute_step(step, ctx, &step_outputs, step_budget, &recipe.name) {
            Ok((sec_list, raw_tok, out_val)) => {
                raw_tokens += raw_tok;
                sections.extend(sec_list);
                step_outputs.insert(step.id.clone(), out_val);
            }
            Err(e) => {
                // Non-fatal: record diagnostic section and continue DAG
                sections.push(Section {
                    title: format!("Step: {} (failed)", step.id),
                    stable: false,
                    items: vec![Item::new(
                        format!("Error executing step '{}': {}", step.id, e),
                        0.5,
                    )],
                    handle: None,
                    elided: 0,
                });
            }
        }
    }

    Ok((sections, raw_tokens))
}

fn build_execution_order(steps: &[Step]) -> Result<Vec<&Step>> {
    let mut step_map: HashMap<&str, &Step> = HashMap::new();
    let mut in_degree: HashMap<&str, usize> = HashMap::new();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();

    for step in steps {
        step_map.insert(&step.id, step);
        in_degree.insert(&step.id, step.needs.len());
        for needed in &step.needs {
            adj.entry(needed.as_str()).or_default().push(&step.id);
        }
    }

    let mut queue = VecDeque::new();
    for (&id, &deg) in &in_degree {
        if deg == 0 {
            queue.push_back(id);
        }
    }

    let mut ordered = Vec::new();
    while let Some(id) = queue.pop_front() {
        if let Some(&s) = step_map.get(id) {
            ordered.push(s);
            if let Some(neighbors) = adj.get(id) {
                for &next in neighbors {
                    if let Some(d) = in_degree.get_mut(next) {
                        *d = d.saturating_sub(1);
                        if *d == 0 {
                            queue.push_back(next);
                        }
                    }
                }
            }
        }
    }

    if ordered.len() != steps.len() {
        // Fallback to definition order if cycles or missing dependencies
        return Ok(steps.iter().collect());
    }

    Ok(ordered)
}

fn extract_file_line_from_detail(detail: &str) -> Option<(&str, u64)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"([a-zA-Z0-9_\-./\\]+\.(?:cs|rs|ts|tsx|js|py|go)):(?:line\s+)?(\d+)")
            .expect("valid regex literal")
    });
    let caps = re.captures(detail)?;
    let p = caps.get(1)?.as_str();
    let l = caps.get(2)?.as_str().parse::<u64>().ok()?;
    Some((p, l))
}

fn execute_step(
    step: &Step,
    ctx: &ExecutionContext,
    outputs: &HashMap<String, Value>,
    budget: usize,
    recipe_name: &str,
) -> Result<(Vec<Section>, usize, Value)> {
    let mut sections = Vec::new();
    let mut raw_tokens = 0;
    let mut output_value = serde_json::json!({});

    match step.tool.as_str() {
        "run" => {
            let cmd_template = step
                .args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if (cmd_template.contains("{{build_command}}")
                && ctx.project_info.build_command.is_none())
                || (cmd_template.contains("{{test_command}}")
                    && ctx.project_info.test_command.is_none())
            {
                sections.push(Section {
                    title: "Run Skipped".to_string(),
                    stable: false,
                    items: vec![Item::new("no build/test command detected for project", 1.0)],
                    handle: None,
                    elided: 0,
                });
                return Ok((sections, 0, output_value));
            }

            let resolved_cmd = resolve_vars(cmd_template, ctx, outputs, None);

            if !resolved_cmd.trim().is_empty() {
                let warm_report = if cmd_template.contains("{{build_command}}") {
                    if let Some(client) =
                        scout_daemon::DaemonClient::connect(ctx.root, Duration::from_millis(15))
                    {
                        if let Ok(Some(warm_diags)) = client.get_warm_diagnostics(30) {
                            let exit_code = if warm_diags.is_empty() {
                                Some(0)
                            } else {
                                Some(1)
                            };
                            let summary = if warm_diags.is_empty() {
                                Some("Warm check passed (shadow runner)".to_string())
                            } else {
                                Some(format!(
                                    "Warm check found {} diagnostics (shadow runner)",
                                    warm_diags.len()
                                ))
                            };
                            Some(scout_shell::RunReport {
                                command: resolved_cmd.clone(),
                                exit_code,
                                timed_out: false,
                                elapsed_ms: 2,
                                cached: true,
                                tool: "daemon_shadow".to_string(),
                                summary,
                                diagnostics: warm_diags,
                                failing_tests: Vec::new(),
                                facts: Vec::new(),
                                excerpt: None,
                                raw_handle: None,
                                raw_tokens: 0,
                                delta: None,
                                drain_delta: None,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                let report = if let Some(r) = warm_report {
                    r
                } else {
                    let opts = ExecOptions {
                        cwd: ctx.root.to_path_buf(),
                        timeout: Duration::from_secs(600),
                        use_cache: true,
                        allow_unsafe: false,
                        excerpt_budget: budget,
                    };
                    shell_execute(ctx.store.as_ref(), &resolved_cmd, &opts)?
                };

                let sec = run_section(&report);
                let sec_toks: usize = sec
                    .items
                    .iter()
                    .map(|it| scout_pack::tokens::count(&scout_brief::render_item(it)))
                    .sum();
                raw_tokens += report.raw_tokens.saturating_sub(sec_toks);
                sections.push(sec);
                output_value = serde_json::to_value(&report)?;
            }
        }
        "search" => {
            let q_template = step
                .args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let resolved_q = resolve_vars(q_template, ctx, outputs, None);
            let limit = step
                .args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(10) as usize;

            let res = scout_search::search(ctx.root, &resolved_q, limit, budget, false)?;
            let sec_toks: usize = res
                .items
                .iter()
                .map(|it| scout_pack::tokens::count(&scout_brief::render_item(it)))
                .sum();
            raw_tokens += res.raw_tokens.saturating_sub(sec_toks);
            sections.push(Section {
                title: format!("Search: \"{}\"", resolved_q),
                stable: false,
                items: res.items.clone(),
                handle: None,
                elided: 0,
            });
            output_value = serde_json::to_value(&res)?;
        }
        "map" => {
            if let Some(ref s) = ctx.store {
                let graph = RefGraph::build(s.conn())?;
                let contracts = step
                    .args
                    .get("contracts")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(recipe_name == "explore" || recipe_name == "onboard");
                let map = scout_code::build_repo_map_with_contracts(
                    s.conn(),
                    &graph,
                    budget,
                    None,
                    None,
                    contracts,
                    Some(ctx.root),
                )?;
                let sec_item = Item::new(map.text.clone(), 1.0);
                let sec_toks = scout_pack::tokens::count(&scout_brief::render_item(&sec_item));
                raw_tokens += map.raw_tokens.saturating_sub(sec_toks);
                sections.push(Section {
                    title: format!("Code Map ({} files)", map.files_included),
                    stable: true,
                    items: vec![sec_item],
                    handle: None,
                    elided: 0,
                });
                output_value = serde_json::to_value(&map)?;
            }
        }
        "expand" => {
            // Handle for_each or single target
            if let Some(ref for_each_expr) = step.for_each {
                let items = evaluate_for_each(for_each_expr, outputs);
                let target_template = step
                    .args
                    .get("target")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");

                for item_val in items {
                    let resolved_target =
                        resolve_vars(target_template, ctx, outputs, Some(&item_val));
                    if resolved_target.contains("{{") && resolved_target.contains("}}") {
                        sections.push(Section {
                            title: "Expand Skipped".to_string(),
                            stable: false,
                            items: vec![Item::new(
                                format!("Skipped context expansion: unresolved template variable in target '{}'", resolved_target),
                                0.5,
                            )],
                            handle: None,
                            elided: 0,
                        });
                        continue;
                    }

                    // Attempt AST elastic folding for supported languages
                    let mut folded_item: Option<(String, usize, String)> = None;

                    // Extract file and line from item_val or resolved_target
                    let mut file_str = item_val
                        .get("file")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            item_val
                                .get("source")
                                .and_then(|s| s.get("path"))
                                .and_then(|v| v.as_str())
                        })
                        .or_else(|| resolved_target.split(':').next());
                    let mut line_val = item_val
                        .get("line")
                        .and_then(|v| v.as_u64())
                        .or_else(|| item_val.get("line_start").and_then(|v| v.as_u64()))
                        .or_else(|| {
                            item_val
                                .get("source")
                                .and_then(|s| s.get("line"))
                                .and_then(|v| v.as_u64())
                        });

                    if line_val.is_none() {
                        if let Some(detail) = item_val.get("detail").and_then(|v| v.as_str()) {
                            if let Some((p, l)) = extract_file_line_from_detail(detail) {
                                file_str = Some(p);
                                line_val = Some(l);
                            }
                        }
                    }

                    if line_val.is_none() {
                        line_val = resolved_target
                            .split(':')
                            .nth(1)
                            .and_then(|r| r.split('-').next())
                            .and_then(|l| l.parse::<u64>().ok());
                    }

                    if let (Some(f), Some(l)) = (file_str, line_val) {
                        let full_path = if ctx.root.join(f).is_file() {
                            Some(ctx.root.join(f))
                        } else if Path::new(f).is_file() {
                            Some(Path::new(f).to_path_buf())
                        } else {
                            None
                        };

                        if let Some(fp) = full_path {
                            let lang = scout_core::Lang::from_path(&fp);
                            if scout_code::get_language(lang).is_some() {
                                let target_line = l as usize;
                                let mut used_slice = false;
                                if let Ok(slice_res) =
                                    scout_code::backward_slice_file(&fp, target_line, None)
                                {
                                    if slice_res.total_function_lines > 60 {
                                        folded_item = Some((
                                            f.to_string(),
                                            target_line,
                                            format!(
                                                "// Backward Static Slice ({} lines kept of {})\n{}",
                                                slice_res.kept_lines_count,
                                                slice_res.total_function_lines,
                                                slice_res.sliced_text
                                            ),
                                        ));
                                        used_slice = true;
                                    }
                                }

                                if !used_slice {
                                    let target_s = target_line.saturating_sub(3).max(1);
                                    let target_e = target_line.saturating_add(3);
                                    if let Ok(res) = scout_code::elastic_fold_file_with_store(
                                        &fp,
                                        target_s,
                                        target_e,
                                        ctx.store.as_ref(),
                                    ) {
                                        folded_item =
                                            Some((f.to_string(), target_s, res.folded_text));
                                    }
                                }
                            }
                        }
                    }

                    if let Some((f_path, f_line, folded_text)) = folded_item {
                        let item =
                            Item::new(folded_text.clone(), 1.0).with_source(Provenance::File {
                                path: f_path.clone(),
                                line: Some(f_line as u32),
                            });
                        let sec_toks = scout_pack::tokens::count(&scout_brief::render_item(&item));
                        raw_tokens +=
                            scout_pack::tokens::count(&folded_text).saturating_sub(sec_toks);
                        sections.push(Section {
                            title: format!("Expand: {}:{}", f_path, line_val.unwrap_or(1)),
                            stable: false,
                            items: vec![item],
                            handle: None,
                            elided: 0,
                        });
                    } else if let Some(ref s) = ctx.store {
                        if let Ok(exp) = expand_target(ctx.root, s, &resolved_target, None, None) {
                            let item = if let Some(path) = exp.path {
                                Item::new(exp.text.clone(), 1.0).with_source(Provenance::File {
                                    path,
                                    line: exp.line_start.map(|l| l as u32),
                                })
                            } else {
                                Item::new(exp.text.clone(), 1.0)
                            };
                            let sec_toks =
                                scout_pack::tokens::count(&scout_brief::render_item(&item));
                            raw_tokens +=
                                scout_pack::tokens::count(&exp.text).saturating_sub(sec_toks);
                            sections.push(Section {
                                title: format!("Expand: {}", resolved_target),
                                stable: false,
                                items: vec![item],
                                handle: None,
                                elided: 0,
                            });
                        }
                    }
                }
            } else {
                let target_template = step
                    .args
                    .get("target")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let resolved_target = resolve_vars(target_template, ctx, outputs, None);
                if resolved_target.contains("{{") && resolved_target.contains("}}") {
                    sections.push(Section {
                        title: "Expand Skipped".to_string(),
                        stable: false,
                        items: vec![Item::new(
                            format!("Skipped context expansion: unresolved template variable in target '{}'", resolved_target),
                            0.5,
                        )],
                        handle: None,
                        elided: 0,
                    });
                } else if let Some(ref s) = ctx.store {
                    // Attempt AST elastic folding if target is file:start-end or file:line for a supported language
                    let mut folded_item: Option<(String, usize, String)> = None;
                    if let Some((path_str, range_str)) = resolved_target.rsplit_once(':') {
                        let full_p = if ctx.root.join(path_str).is_file() {
                            Some(ctx.root.join(path_str))
                        } else if Path::new(path_str).is_file() {
                            Some(Path::new(path_str).to_path_buf())
                        } else {
                            None
                        };

                        if let Some(fp) = full_p {
                            let lang = scout_core::Lang::from_path(&fp);
                            if scout_code::get_language(lang).is_some() {
                                if let Some((start, end)) = parse_line_range_simple(range_str) {
                                    let mut used_slice = false;
                                    if let Ok(slice_res) =
                                        scout_code::backward_slice_file(&fp, start, None)
                                    {
                                        if slice_res.total_function_lines > 60 {
                                            folded_item = Some((
                                                path_str.to_string(),
                                                start,
                                                format!(
                                                    "// Backward Static Slice ({} lines kept of {})\n{}",
                                                    slice_res.kept_lines_count,
                                                    slice_res.total_function_lines,
                                                    slice_res.sliced_text
                                                ),
                                            ));
                                            used_slice = true;
                                        }
                                    }

                                    if !used_slice {
                                        if let Ok(res) = scout_code::elastic_fold_file_with_store(
                                            &fp,
                                            start,
                                            end,
                                            ctx.store.as_ref(),
                                        ) {
                                            folded_item = Some((
                                                path_str.to_string(),
                                                start,
                                                res.folded_text,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some((f_path, f_line, folded_text)) = folded_item {
                        let item =
                            Item::new(folded_text.clone(), 1.0).with_source(Provenance::File {
                                path: f_path.clone(),
                                line: Some(f_line as u32),
                            });
                        let sec_toks = scout_pack::tokens::count(&scout_brief::render_item(&item));
                        raw_tokens +=
                            scout_pack::tokens::count(&folded_text).saturating_sub(sec_toks);
                        sections.push(Section {
                            title: format!("Expand: {}", resolved_target),
                            stable: false,
                            items: vec![item],
                            handle: None,
                            elided: 0,
                        });
                    } else {
                        let exp = expand_target(ctx.root, s, &resolved_target, None, None)?;
                        output_value = serde_json::to_value(&exp)?;
                        let item = if let Some(path) = exp.path {
                            Item::new(exp.text.clone(), 1.0).with_source(Provenance::File {
                                path,
                                line: exp.line_start.map(|l| l as u32),
                            })
                        } else {
                            Item::new(exp.text.clone(), 1.0)
                        };
                        let sec_toks = scout_pack::tokens::count(&scout_brief::render_item(&item));
                        raw_tokens += scout_pack::tokens::count(&exp.text).saturating_sub(sec_toks);
                        sections.push(Section {
                            title: format!("Expand: {}", resolved_target),
                            stable: false,
                            items: vec![item],
                            handle: None,
                            elided: 0,
                        });
                    }
                }
            }
        }
        "hotspots" => {
            let limit = step
                .args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(15) as usize;
            let output = std::process::Command::new("git")
                .args(["log", "--name-only", "--pretty=format:", "-n", "200"])
                .current_dir(ctx.root)
                .output();

            if let Ok(out) = output {
                let text = String::from_utf8_lossy(&out.stdout);
                let mut counts: HashMap<&str, usize> = HashMap::new();
                for line in text.lines() {
                    let tr = line.trim();
                    if !tr.is_empty() {
                        *counts.entry(tr).or_default() += 1;
                    }
                }
                let mut sorted: Vec<(&str, usize)> = counts.into_iter().collect();
                sorted.sort_by(|a, b| b.1.cmp(&a.1));

                let items: Vec<Item> = sorted
                    .into_iter()
                    .take(limit)
                    .map(|(path, count)| {
                        Item::new(format!("{} ({} commits)", path, count), 1.0).with_source(
                            Provenance::File {
                                path: path.to_string(),
                                line: None,
                            },
                        )
                    })
                    .collect();

                let sec_toks: usize = items
                    .iter()
                    .map(|it| scout_pack::tokens::count(&scout_brief::render_item(it)))
                    .sum();
                raw_tokens += scout_pack::tokens::count(&text).saturating_sub(sec_toks);

                sections.push(Section {
                    title: format!("Hotspots (top {} active files)", items.len()),
                    stable: false,
                    items,
                    handle: None,
                    elided: 0,
                });
            }
        }
        "web_search" => {
            let q_template = step
                .args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let resolved_q = resolve_vars(q_template, ctx, outputs, None);
            let fetch = step.args.get("fetch").and_then(|v| v.as_u64()).unwrap_or(3) as usize;

            let res = scout_web::web_search(&resolved_q, fetch, budget, ctx.store.as_ref())?;
            let mut items = Vec::new();
            let mut raw_web = 0;
            for hit in &res.hits {
                raw_web +=
                    scout_pack::tokens::count(&hit.title) + scout_pack::tokens::count(&hit.snippet);
                items.push(
                    Item::new(
                        format!("[{}]({}): {}", hit.title, hit.url, hit.snippet),
                        1.0,
                    )
                    .with_source(Provenance::Url {
                        url: hit.url.clone(),
                    }),
                );
            }
            let sec_toks: usize = items
                .iter()
                .map(|it| scout_pack::tokens::count(&scout_brief::render_item(it)))
                .sum();
            raw_tokens += raw_web.saturating_sub(sec_toks);
            sections.push(Section {
                title: format!("Web Search: \"{}\"", resolved_q),
                stable: false,
                items,
                handle: None,
                elided: 0,
            });
            output_value = serde_json::to_value(&res)?;
        }
        _ => {}
    }

    Ok((sections, raw_tokens, output_value))
}

fn resolve_vars(
    template: &str,
    ctx: &ExecutionContext,
    _outputs: &HashMap<String, Value>,
    item: Option<&Value>,
) -> String {
    let mut out = template.to_string();

    if let Some(ref b) = ctx.project_info.build_command {
        out = out.replace("{{build_command}}", b);
    }
    if let Some(ref t) = ctx.project_info.test_command {
        out = out.replace("{{test_command}}", t);
    }
    out = out.replace("{{task}}", ctx.task);
    out = out.replace("{{query}}", &ctx.query);

    if let Some(item_val) = item {
        if let Some(target) = item_val.get("target").and_then(|v| v.as_str()) {
            out = out.replace("{{item.target}}", target);
        } else if let Some(text) = item_val.get("text").and_then(|v| v.as_str()) {
            if let Some(idx) = text.find("[expand: ") {
                let rest = &text[idx + 9..];
                if let Some(end) = rest.find(']') {
                    let h = rest[..end].trim();
                    out = out.replace("{{item.target}}", h);
                }
            } else if let Some(src) = item_val.get("source") {
                if let Some(path) = src.get("path").and_then(|v| v.as_str()) {
                    let target = if let Some(line) = src.get("line").and_then(|v| v.as_u64()) {
                        format!("{}:{}", path, line)
                    } else {
                        path.to_string()
                    };
                    out = out.replace("{{item.target}}", &target);
                }
            }
        }

        let mut file_opt = item_val
            .get("file")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                item_val
                    .get("source")
                    .and_then(|s| s.get("path"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            });
        let mut line_opt = item_val
            .get("line_start")
            .and_then(|v| v.as_u64())
            .or_else(|| item_val.get("line").and_then(|v| v.as_u64()))
            .or_else(|| {
                item_val
                    .get("source")
                    .and_then(|s| s.get("line"))
                    .and_then(|v| v.as_u64())
            });

        // If this is a failing_test without file/line, try resolving via symbol lookup then detail fallback
        if (file_opt.is_none() || line_opt.is_none()) && item_val.get("name").is_some() {
            let name = item_val.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let last_segment = name.rsplit('.').next().unwrap_or(name);
            let last_segment = last_segment.rsplit("::").next().unwrap_or(last_segment);

            // 1. Locate test with expand sym:<last name segment>
            if let Some(ref s) = ctx.store {
                let conn = s.conn();
                let sym_query = conn.query_row(
                    "SELECT path, line_start FROM symbols WHERE name = ?1 LIMIT 1",
                    rusqlite::params![last_segment],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64)),
                );
                if let Ok((p, l)) = sym_query {
                    if file_opt.is_none() {
                        file_opt = Some(p);
                    }
                    if line_opt.is_none() {
                        line_opt = Some(l);
                    }
                }
            }

            // 2. Fall back to parsing file:line inside failure detail
            if file_opt.is_none() || line_opt.is_none() {
                if let Some(detail) = item_val.get("detail").and_then(|v| v.as_str()) {
                    if let Some((raw_p, parsed_line)) = extract_file_line_from_detail(detail) {
                        if file_opt.is_none() {
                            let clean_p =
                                if let Ok(p_buf) = std::path::Path::new(raw_p).canonicalize() {
                                    if let Ok(rel) = p_buf.strip_prefix(ctx.root) {
                                        rel.to_string_lossy().to_string()
                                    } else {
                                        raw_p.to_string()
                                    }
                                } else {
                                    raw_p.to_string()
                                };
                            file_opt = Some(clean_p);
                        }
                        if line_opt.is_none() {
                            line_opt = Some(parsed_line);
                        }
                    }
                }
            }
        }

        if let Some(ref file) = file_opt {
            out = out.replace("{{item.file}}", file);
        }
        if let Some(line) = line_opt {
            out = out.replace("{{item.line}}", &line.to_string());
            out = out.replace("{{item.line_start}}", &line.to_string());

            // Support arithmetic: {{item.line - N}} and {{item.line + N}} clamped to >= 1
            static RE_SUB: OnceLock<Regex> = OnceLock::new();
            let re_sub = RE_SUB.get_or_init(|| {
                Regex::new(r"\{\{item\.(?:line|line_start)\s*-\s*(\d+)\}\}")
                    .expect("valid regex literal")
            });
            out = re_sub
                .replace_all(&out, |caps: &regex::Captures| {
                    let offset: u64 = caps[1].parse().unwrap_or(0);
                    let val = line.saturating_sub(offset).max(1);
                    val.to_string()
                })
                .to_string();

            static RE_ADD: OnceLock<Regex> = OnceLock::new();
            let re_add = RE_ADD.get_or_init(|| {
                Regex::new(r"\{\{item\.(?:line|line_start)\s*\+\s*(\d+)\}\}")
                    .expect("valid regex literal")
            });
            out = re_add
                .replace_all(&out, |caps: &regex::Captures| {
                    let offset: u64 = caps[1].parse().unwrap_or(0);
                    let val = line.saturating_add(offset);
                    val.to_string()
                })
                .to_string();
        }
        if let Some(end) = item_val.get("line_end").and_then(|v| v.as_u64()) {
            out = out.replace("{{item.line_end}}", &end.to_string());
        }
    }

    out
}

fn evaluate_for_each(expr: &str, outputs: &HashMap<String, Value>) -> Vec<Value> {
    let parts: Vec<&str> = expr.splitn(2, '.').collect();
    if parts.len() < 2 {
        return Vec::new();
    }
    let step_id = parts[0];
    let mut path_slice = parts[1];

    let mut limit = usize::MAX;
    if let Some(bracket_pos) = path_slice.find("[:") {
        let after = &path_slice[bracket_pos + 2..];
        if let Some(close_pos) = after.find(']') {
            if let Ok(n) = after[..close_pos].parse::<usize>() {
                limit = n;
            }
            path_slice = &path_slice[..bracket_pos];
        }
    }

    let Some(step_out) = outputs.get(step_id) else {
        return Vec::new();
    };

    let target_array = match path_slice {
        "items" => step_out.get("items").and_then(|v| v.as_array()),
        "diagnostics" => step_out.get("diagnostics").and_then(|v| v.as_array()),
        "failing_tests" => {
            let ft = step_out.get("failing_tests").and_then(|v| v.as_array());
            if ft.map(|a| a.is_empty()).unwrap_or(true) {
                step_out.get("diagnostics").and_then(|v| v.as_array())
            } else {
                ft
            }
        }
        "hits" => step_out.get("hits").and_then(|v| v.as_array()),
        _ => None,
    };

    match target_array {
        Some(arr) => arr.iter().take(limit).cloned().collect(),
        None => Vec::new(),
    }
}

fn parse_line_range_simple(range_str: &str) -> Option<(usize, usize)> {
    if let Some((s_str, e_str)) = range_str.split_once('-') {
        let s = s_str.trim().parse::<usize>().ok()?;
        let e = e_str.trim().parse::<usize>().ok()?;
        Some((s, e))
    } else if let Ok(line) = range_str.trim().parse::<usize>() {
        Some((line.saturating_sub(3).max(1), line.saturating_add(3)))
    } else {
        None
    }
}
