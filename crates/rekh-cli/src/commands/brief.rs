//! `brief` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cwd = ctx.cwd.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Brief {
        task,
        recipe,
        runs,
        exec,
        budget,
        session,
        read_only,
        index_budget_ms,
        typeshape_depth,
        cache_lock,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "brief", config, 4000);
    if read_only && !runs.is_empty() {
        anyhow::bail!("--run cannot be used with --read-only");
    }
    let started = Instant::now();
    let session_id = session.or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok());
    if cache_lock && session_id.is_none() {
        bail!("--cache-lock needs a session: pass --session <id> or set REKH_SESSION");
    }

    let mut brief = if runs.is_empty() {
        // Route through declarative recipes or run explicitly requested recipe
        scout_recipes::run_recipe_or_route_with_index_budget(
            &root,
            &task,
            recipe.as_deref(),
            budget,
            read_only,
            Some(index_budget_ms),
        )?
    } else {
        // Explicit parallel multi-command run
        let per_cmd = (budget / (runs.len().max(1) * 2)).max(150);
        let opts = exec.options(cwd, per_cmd);
        let (root_ref, opts_ref) = (&root, &opts);
        let reports: Vec<Result<RunReport>> = std::thread::scope(|s| {
            let handles: Vec<_> = runs
                .iter()
                .map(|c| s.spawn(move || execute(Some(&Store::open(root_ref)?), c, opts_ref)))
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| bail!("command thread panicked"))
                })
                .collect()
        });

        let mut sections = vec![workspace_section(&root)];
        let mut raw = 0;
        for r in reports {
            let r = r?;
            raw += r.raw_tokens;
            sections.push(run_section(&r));
        }
        assemble(&task, sections, raw, budget, ms(started))
    };

    // Delta brief handling
    let mut loop_boost = 1.0_f64;
    if let Some(ref sid) = session_id {
        if let Ok(store) = Store::open(&root) {
            // Loop detection & circuit breaker
            let mut diag_codes = Vec::new();
            for s in &brief.sections {
                for item in &s.items {
                    if item.text.contains("error[")
                        || item.text.contains("CS")
                        || item.text.contains("TS")
                    {
                        diag_codes.push(item.text.chars().take(40).collect());
                    }
                }
            }
            if let Ok(alert) =
                scout_brief::record_and_check_loop(store.conn(), sid, &root, &diag_codes, &task)
            {
                if alert.detected {
                    loop_boost = alert.budget_boost;
                    if let Some(warn) = alert.warning_markdown {
                        let mut alert_sec = scout_core::Section::new("Circuit Breaker", false);
                        alert_sec.items.push(scout_core::Item::pinned(warn));
                        brief.sections.insert(0, alert_sec);
                    }
                }
            }

            // With --cache-lock the anchored prefix plus a delta ledger replaces delta elision.
            if let (false, Ok(Some(prev_json))) = (cache_lock, store.get_session_brief(sid)) {
                if let Ok(prev_snap) = serde_json::from_str::<BriefSnapshot>(&prev_json) {
                    apply_delta(&mut brief, &prev_snap);
                }
            }
            let snap = BriefSnapshot::from_brief(&brief);
            if let Ok(snap_json) = serde_json::to_string(&snap) {
                let _ = store.set_session_brief(sid, &snap_json);
            }

            // Auto-harvest runbook when failing signatures from earlier turn turn green
            let mut brief_exit_code = 0;
            let mut brief_err_lines = Vec::new();
            for s in &brief.sections {
                if s.title.starts_with("$ ") {
                    if let Some(pos) = s.title.find("· exit ") {
                        if let Some(num_str) = s.title[pos + 7..].split_whitespace().next() {
                            if let Ok(code) = num_str.parse::<i32>() {
                                if code != 0 {
                                    brief_exit_code = code;
                                }
                            }
                        }
                    }
                }
                for item in &s.items {
                    if item.text.contains("error")
                        || item.text.contains("CS")
                        || item.text.contains("TS")
                        || item.text.contains("failed")
                    {
                        for line in item.text.lines() {
                            if line.contains("error") || line.contains("FAILED") {
                                brief_err_lines.push(line.to_string());
                            }
                        }
                    }
                }
            }
            let brief_sigs = scout_memory::extract_diagnostic_signatures(&brief_err_lines);
            let _ = scout_memory::auto_harvest_runbook(
                store.conn(),
                &root,
                sid,
                brief_exit_code,
                &brief_sigs,
            );
        }
    }

    // High-signal architectural enhancements: Co-Change warnings & Type Shapes
    if let Ok(store) = Store::open(&root) {
        let mut active_files = Vec::new();
        for s in &brief.sections {
            for item in &s.items {
                if let Some(scout_core::Provenance::File { path, .. }) = &item.source {
                    active_files.push(path.clone());
                }
            }
        }
        if let Ok(warnings) = scout_index::query_coupling_warnings(store.conn(), &active_files) {
            if !warnings.is_empty() {
                let mut coup_sec = scout_core::Section::new("Co-Change Temporal Coupling", false);
                for w in warnings {
                    coup_sec.items.push(scout_core::Item::new(w, 8.0));
                }
                brief.sections.push(coup_sec);
            }
        }

        // Type-shape closure triggered from resolved symbols in brief
        if let Some(shape_sec) = scout_code::build_type_shapes_section(
            store.conn(),
            &root,
            &brief.sections,
            typeshape_depth,
            (budget as f64 * loop_boost) as usize,
        ) {
            let raw = brief.stats.raw_tokens + scout_pack::tokens::count(&shape_sec.items[0].text);
            let mut all_sections = brief.sections;
            all_sections.push(shape_sec);
            brief = assemble(&task, all_sections, raw, budget, brief.stats.elapsed_ms);
        }

        // Episodic Runbook Historical Fix matching
        let mut runbook_hint = None;
        for s in &brief.sections {
            if runbook_hint.is_some() {
                break;
            }
            for item in &s.items {
                if item.text.contains("error[")
                    || item.text.contains("CS")
                    || item.text.contains("TS")
                    || item.text.contains("failed")
                {
                    for line in item.text.lines() {
                        if line.contains("error") || line.contains("FAILED") {
                            let trimmed = line.trim();
                            let code = if let Some(start) = trimmed.find("error[") {
                                trimmed[start..]
                                    .split(']')
                                    .next()
                                    .map(|c| c.trim_start_matches("error["))
                                    .unwrap_or("")
                            } else if let Some(idx) = trimmed.find("CS") {
                                trimmed[idx..]
                                    .split(|c: char| !c.is_ascii_alphanumeric())
                                    .next()
                                    .unwrap_or("")
                            } else {
                                ""
                            };
                            if let Ok(Some(matched_rb)) =
                                scout_memory::find_matching_runbook(store.conn(), code, trimmed)
                            {
                                runbook_hint = Some(scout_memory::format_runbook_hint(&matched_rb));
                                break;
                            }
                        }
                    }
                }
                if runbook_hint.is_some() {
                    break;
                }
            }
        }
        if let Some(hint_md) = runbook_hint {
            let mut rb_sec = scout_core::Section::new("Historical Fixes & Runbooks", false);
            rb_sec.items.push(scout_core::Item::new(hint_md, 9.0));
            brief.sections.push(rb_sec);
        }
        if let Ok(store) = Store::open(&root) {
            let r_name = recipe.as_deref().unwrap_or("custom");
            scout_recipes::record_and_apply_markov_inlining(
                Some(&store),
                r_name,
                &mut brief,
                budget,
            );
        }
    }

    if cache_lock {
        let (Some(sid), Ok(store)) = (session_id.as_deref(), Store::open(&root)) else {
            bail!("--cache-lock needs a readable store");
        };
        let mut stable = brief.clone();
        scout_brief::apply_cache_stable(&mut stable);
        let prefix = scout_brief::render_markdown_stable(&stable);
        let diagnostics_new: Vec<String> = brief
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .flat_map(|i| i.text.lines())
            .filter(|l| l.contains("error") || l.contains("FAILED"))
            .take(8)
            .map(|l| l.trim().chars().take(120).collect())
            .collect();
        let turn = store.advance_session_turn(sid)?;
        let locked = scout_brief::prefix_lock::assemble_session_brief(
            store.conn(),
            &root,
            scout_brief::prefix_lock::SessionTurn {
                session_id: sid,
                turn,
                task: &task,
                diagnostics_new,
                budget,
            },
            &prefix,
        )?;
        let out_tokens = scout_pack::tokens::count(&locked.text);
        let _ = store.record_telemetry(Some(sid), "brief", brief.stats.raw_tokens, out_tokens);
        if cli.json {
            println!("{}", json_out(&locked)?);
        } else {
            print!("{}", locked.text);
        }
        return Ok(ExitCode::SUCCESS);
    }

    let rendered = render_brief(&brief, cli.format);
    let out_tokens = scout_pack::tokens::count(&rendered);
    if let Ok(store) = Store::open(&root) {
        let _ = store.record_telemetry(
            session_id.as_deref(),
            "brief",
            brief.stats.raw_tokens,
            out_tokens,
        );
    }

    if cli.json {
        brief.markdown = Some(rendered);
        print_brief_json(&brief, &cli.json_fields)?;
    } else {
        print!("{rendered}");
    }
    Ok(ExitCode::SUCCESS)
}
