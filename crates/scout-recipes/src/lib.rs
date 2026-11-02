pub mod detect;
pub mod executor;
pub mod route;
pub mod schema;

pub use detect::{default_test_command, detect_project, ProjectInfo};
pub use executor::{collect_recipe_sections, execute_recipe, ExecutionContext};
pub use route::{mask_entities, route_intent, route_intent_with_entities, RouteDecision};
pub use schema::{load_all_recipes, load_builtin_recipes, Recipe, Step};

use anyhow::{anyhow, Result};
use scout_brief::assemble;
use scout_core::{Brief, Item, Section};
use scout_store::Store;
use std::path::Path;
use std::time::Duration;

/// High-level entrypoint: either executes an explicitly named recipe, or routes the task
/// through Stage 1 regexes and Stage 2 BM25 exemplars. If routing is ambiguous, returns
/// a brief listing candidate recipes.
pub fn run_recipe_or_route(
    root: &Path,
    task: &str,
    recipe_name: Option<&str>,
    budget: usize,
    read_only: bool,
) -> Result<Brief> {
    run_recipe_or_route_with_index_budget(root, task, recipe_name, budget, read_only, None)
}

pub fn run_recipe_or_route_with_index_budget(
    root: &Path,
    task: &str,
    recipe_name: Option<&str>,
    budget: usize,
    read_only: bool,
    index_budget_ms: Option<u64>,
) -> Result<Brief> {
    let mut recipes = load_all_recipes(root);
    let project_info = detect_project(root);

    let (incomplete_index, store) = if read_only {
        let budget_dur = Duration::from_millis(index_budget_ms.unwrap_or(3000));
        if let Ok(index) = scout_index::Index::open(root) {
            if let Ok(stats) = index.refresh_budgeted(Some(budget_dur)) {
                let note = if stats.incomplete {
                    Some(format!(
                        "index incomplete ({}/{} files)",
                        stats.indexed_files, stats.total_files
                    ))
                } else {
                    None
                };
                let store = Store::open(root).ok();
                if let Some(ref s) = store {
                    if stats.added > 0 || stats.changed > 0 {
                        let _ = scout_code::index_code(s, root);
                    }
                }
                (note, store)
            } else {
                (None, Store::open(root).ok())
            }
        } else {
            (None, Store::open(root).ok())
        }
    } else {
        (None, Store::open(root).ok())
    };

    if let Some(name) = recipe_name {
        let recipe = recipes
            .iter()
            .find(|r| r.name == name)
            .ok_or_else(|| anyhow!("recipe '{}' not found", name))?;
        if read_only && recipe.steps.iter().any(|s| s.tool == "run") {
            anyhow::bail!(
                "recipe '{}' requires executing commands ('run' step), which is not permitted when --read-only is enabled",
                name
            );
        }
        // Extract query from task (strip leading action words)
        let query = extract_query_term(task);
        let ctx = ExecutionContext {
            root,
            task,
            query,
            budget,
            project_info,
            store,
            incomplete_index,
        };
        return execute_recipe(recipe, &ctx);
    }

    let (symbols, files) = if let Some(ref st) = store {
        let conn = st.conn();
        let syms = conn
            .prepare("SELECT DISTINCT name FROM symbols LIMIT 2000")
            .and_then(|mut stmt| {
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                Ok(rows.flatten().collect::<Vec<_>>())
            })
            .unwrap_or_default();
        let file_list = conn
            .prepare("SELECT DISTINCT path FROM files LIMIT 2000")
            .and_then(|mut stmt| {
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                Ok(rows.flatten().collect::<Vec<_>>())
            })
            .unwrap_or_default();
        (syms, file_list)
    } else {
        (Vec::new(), Vec::new())
    };

    let all_recipes = recipes.clone();
    let (unconstrained_decision, _) =
        route_intent_with_entities(task, &all_recipes, &symbols, &files);

    if read_only {
        recipes.retain(|r| !r.steps.iter().any(|s| s.tool == "run"));
    }

    // Extract query from task (strip leading action words)
    let mut query = extract_query_term(task);

    let (decision, detected_focus) = route_intent_with_entities(task, &recipes, &symbols, &files);
    if query.is_empty() {
        if let Some(foc) = detected_focus {
            query = foc;
        }
    }

    let would_have_chosen_run_recipe = match &unconstrained_decision {
        RouteDecision::Selected { recipe, .. } => recipe.steps.iter().any(|s| s.tool == "run"),
        RouteDecision::Ambiguous { .. } => false,
    };

    let should_fallback_find = read_only
        && (would_have_chosen_run_recipe || matches!(decision, RouteDecision::Ambiguous { .. }));

    if should_fallback_find {
        let started = std::time::Instant::now();
        let find_recipe = all_recipes
            .iter()
            .find(|r| r.name == "find")
            .cloned()
            .unwrap_or_else(|| recipes.first().cloned().expect("at least one recipe"));

        let query_term = if query.is_empty() {
            task.to_string()
        } else {
            query.clone()
        };

        let has_id = has_identifiers(&query_term);
        let find_budget = if !has_id { (budget * 3) / 4 } else { budget };

        let fallback_ctx = ExecutionContext {
            root,
            task,
            query: query_term,
            budget: find_budget,
            project_info,
            store,
            incomplete_index,
        };

        let (mut all_sections, mut extra_raw) =
            collect_recipe_sections(&find_recipe, &fallback_ctx)?;

        // If query has no identifiers, add a small explore map (budget ≈ 25% of the total)
        if !has_id {
            if let Some(ref s) = fallback_ctx.store {
                if let Ok(graph) = scout_code::RefGraph::build(s.conn()) {
                    let map_budget = (budget / 4).max(150);
                    if let Ok(map) = scout_code::build_repo_map(s.conn(), &graph, map_budget, None)
                    {
                        let sec_item = Item::new(map.text, 1.0);
                        let sec_toks =
                            scout_pack::tokens::count(&scout_brief::render_item(&sec_item));
                        extra_raw += map.raw_tokens.saturating_sub(sec_toks);
                        all_sections.push(Section {
                            title: format!("Code Map ({} files)", map.files_included),
                            stable: true,
                            items: vec![sec_item],
                            handle: None,
                            elided: 0,
                        });
                    }
                }
            }
        }

        let elapsed = started.elapsed().as_millis() as u64;
        let unreduced = scout_brief::unreduced_tokens(task, &all_sections, budget, elapsed);
        let raw_tokens = unreduced + extra_raw;
        let mut brief = assemble(task, all_sections, raw_tokens, budget, elapsed);
        brief.evidence = brief.stats.raw_tokens > 0
            && brief
                .sections
                .iter()
                .any(|s| !s.stable && !s.items.is_empty());
        record_and_apply_markov_inlining(
            fallback_ctx.store.as_ref(),
            &find_recipe.name,
            &mut brief,
            budget,
        );
        return Ok(brief);
    }

    let ctx = ExecutionContext {
        root,
        task,
        query,
        budget,
        project_info,
        store,
        incomplete_index: incomplete_index.clone(),
    };

    match decision {
        RouteDecision::Selected {
            recipe,
            confidence: _,
        } => {
            let mut brief = execute_recipe(&recipe, &ctx)?;
            record_and_apply_markov_inlining(ctx.store.as_ref(), &recipe.name, &mut brief, budget);
            Ok(brief)
        }
        RouteDecision::Ambiguous { top_candidates } => {
            // When top two recipes score within a margin, run a merged brief instead of empty stub
            if top_candidates.len() >= 2 && top_candidates[0].2 > 0.0 && top_candidates[1].2 > 0.0 {
                let r1_name = &top_candidates[0].0;
                let r2_name = &top_candidates[1].0;
                let r1 = all_recipes.iter().find(|r| &r.name == r1_name);
                let r2 = all_recipes.iter().find(|r| &r.name == r2_name);
                if let (Some(rec1), Some(rec2)) = (r1, r2) {
                    if let (Ok(b1), Ok(b2)) =
                        (execute_recipe(rec1, &ctx), execute_recipe(rec2, &ctx))
                    {
                        let mut merged = Vec::new();
                        for mut s in b1.sections {
                            s.title = format!("{} ({})", s.title, rec1.name);
                            merged.push(s);
                        }
                        for mut s in b2.sections {
                            s.title = format!("{} ({})", s.title, rec2.name);
                            merged.push(s);
                        }
                        let raw = b1.stats.raw_tokens + b2.stats.raw_tokens;
                        let elapsed = b1.stats.elapsed_ms.max(b2.stats.elapsed_ms);
                        return Ok(assemble(task, merged, raw, budget, elapsed));
                    }
                }
            }

            // Fallback: concise brief listing candidate recipes
            let mut items = Vec::new();
            if let Some(ref note) = incomplete_index {
                items.push(Item::new(note.clone(), 1.0));
            }
            for (name, desc, conf) in top_candidates {
                items.push(Item::new(
                    format!("`{}`: {} (score: {:.2})", name, desc, conf),
                    conf as f32,
                ));
            }

            let section = Section {
                title: "Suggested Recipes".to_string(),
                stable: false,
                items,
                handle: None,
                elided: 0,
            };

            Ok(assemble(task, vec![section], 0, budget, 1))
        }
    }
}

fn has_identifiers(query: &str) -> bool {
    query.split_whitespace().any(|w| {
        let clean = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        // CamelCase (e.g. RouterService, TaskWorker, IAgentAdapter)
        let is_camel = clean.len() >= 3 && {
            let chars: Vec<char> = clean.chars().collect();
            chars.iter().any(|c| c.is_lowercase())
                && chars.iter().filter(|c| c.is_uppercase()).count() >= 2
        };
        // snake_case of 2+ parts (e.g. scout_store, raw_tokens)
        let is_snake =
            clean.contains('_') && clean.split('_').filter(|p| !p.is_empty()).count() >= 2;
        // Dotted symbol (e.g. SystemConstants.Providers)
        let is_dotted =
            clean.contains('.') && clean.split('.').filter(|p| !p.is_empty()).count() >= 2;

        is_camel || is_snake || is_dotted
    })
}

fn extract_query_term(task: &str) -> String {
    let stop_prefixes = [
        "find where ",
        "find ",
        "where is ",
        "locate ",
        "search for ",
        "what is the impact of ",
        "who calls ",
        "callers of ",
        "references to ",
        "research ",
        "look up ",
        "fix the ",
        "fix failing ",
        "fix ",
        "diagnose ",
        "debug ",
        "explore ",
    ];

    let mut q = task.trim();
    for p in stop_prefixes {
        if q.to_lowercase().starts_with(p) {
            q = &q[p.len()..];
            break;
        }
    }

    q.trim_matches(|c: char| c == '"' || c == '\'' || c == '.' || c == '?')
        .trim()
        .to_string()
}

pub fn record_and_apply_markov_inlining(
    store: Option<&Store>,
    recipe_name: &str,
    brief: &mut Brief,
    budget: usize,
) {
    let Some(s) = store else { return };

    let mut error_code = String::new();
    for sec in &brief.sections {
        for it in &sec.items {
            if let Some(code) = extract_primary_error_code(&it.text) {
                error_code = code;
                break;
            }
        }
        if !error_code.is_empty() {
            break;
        }
    }

    let mut cur_tokens = scout_pack::tokens::count(&scout_brief::render_markdown(brief));

    // Pass 1: Record emits and decide inlines
    let mut inlines_section: Vec<(usize, String)> = Vec::new();
    let mut inlines_items: Vec<(usize, usize, String, String)> = Vec::new();

    for (sec_idx, sec) in brief.sections.iter().enumerate() {
        if let Some(ref h) = sec.handle {
            let _ = s.record_handle_emit(recipe_name, &error_code, "section_raw", h);
            if let Ok(p) = s.get_expand_probability(recipe_name, &error_code, "section_raw") {
                if p >= 0.75 {
                    if let Ok(Some((_meta, data))) = s.get(h) {
                        let text = String::from_utf8_lossy(&data).to_string();
                        let text_tokens = scout_pack::tokens::count(&text);
                        if cur_tokens + text_tokens <= budget {
                            inlines_section.push((sec_idx, text));
                            cur_tokens += text_tokens;
                        }
                    }
                }
            }
        }

        for (item_idx, item) in sec.items.iter().enumerate() {
            if item.text.contains("[expand: ") {
                for line in item.text.lines() {
                    if let Some(idx) = line.find("[expand: ") {
                        let after = &line[idx + 9..];
                        if let Some(end) = after.find(']') {
                            let h = after[..end].trim();
                            let _ = s.record_handle_emit(recipe_name, &error_code, "code_fold", h);
                            if let Ok(p) =
                                s.get_expand_probability(recipe_name, &error_code, "code_fold")
                            {
                                if p >= 0.75 {
                                    if let Ok(Some((_meta, data))) = s.get(h) {
                                        let blob_text = String::from_utf8_lossy(&data).to_string();
                                        let blob_tokens = scout_pack::tokens::count(&blob_text);
                                        if cur_tokens + blob_tokens <= budget {
                                            inlines_items.push((
                                                sec_idx,
                                                item_idx,
                                                line.to_string(),
                                                blob_text,
                                            ));
                                            cur_tokens += blob_tokens;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Pass 2: Apply inlines
    for (sec_idx, text) in inlines_section {
        if let Some(sec) = brief.sections.get_mut(sec_idx) {
            sec.items.push(Item::new(text, 1.0));
            sec.handle = None;
            sec.elided = 0;
        }
    }

    for (sec_idx, item_idx, old_pattern, replacement) in inlines_items {
        if let Some(sec) = brief.sections.get_mut(sec_idx) {
            if let Some(item) = sec.items.get_mut(item_idx) {
                item.text = item.text.replace(&old_pattern, &replacement);
            }
        }
    }
}

fn extract_primary_error_code(text: &str) -> Option<String> {
    if let Some(start) = text.find("error[") {
        let code = text[start..]
            .split(']')
            .next()?
            .trim_start_matches("error[");
        return Some(code.to_string());
    }
    if let Some(start) = text.find("CS") {
        let code = text[start..]
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()?;
        if code.len() >= 4 {
            return Some(code.to_string());
        }
    }
    if let Some(start) = text.find("TS") {
        let code = text[start..]
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()?;
        if code.len() >= 4 {
            return Some(code.to_string());
        }
    }
    None
}
