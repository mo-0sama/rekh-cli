//! Assembles a [`Brief`] from deterministic results, packs it under a token budget and
//! renders it. Stable sections (workspace facts) go first so the prompt prefix stays
//! byte-identical across turns and provider prompt caches hit.

pub mod circuit_breaker;
pub mod delta;
pub use circuit_breaker::{compute_state_hash, record_and_check_loop, LoopAlert};
pub use delta::{apply_delta, BriefSnapshot, SectionSnapshot};

use scout_core::{Brief, Diagnostic, Item, Provenance, Section, Severity, Stats};
use scout_pack::budget::{self, Candidate};
use scout_pack::tokens;
use scout_core::run::RunReport;
use std::path::Path;
use std::process::{Command, Stdio};

/// Repo name, branch, HEAD and dirtiness — the cheap orientation every task needs.
pub fn workspace_section(root: &Path) -> Section {
    let git = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .args(args)
            .current_dir(root)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string());
    let mut section = Section::new("Workspace", true);
    let line = match (
        git(&["rev-parse", "--abbrev-ref", "HEAD"]),
        git(&["rev-parse", "--short", "HEAD"]),
    ) {
        (Some(branch), Some(head)) => {
            let dirty = git(&["status", "--porcelain"])
                .map(|s| s.lines().count())
                .unwrap_or(0);
            format!("repo `{name}` · branch `{branch}` @ {head} · {dirty} changed files")
        }
        _ => format!("dir `{name}` (not a git repo)"),
    };
    section.items.push(Item::pinned(line));
    section
}

/// One section per command: summary pinned, then errors, failing tests, facts, warnings, excerpt.
pub fn run_section(r: &RunReport) -> Section {
    let status = match (r.timed_out, r.exit_code) {
        (true, _) => "TIMED OUT".to_string(),
        (false, Some(code)) => format!("exit {code}"),
        (false, None) => "killed".to_string(),
    };
    let cached = if r.cached { " · cached" } else { "" };
    let title = format!(
        "$ {} · {status} · {}{cached}",
        r.command,
        human_ms(r.elapsed_ms)
    );

    let mut section = Section::new(title, false);
    section.handle = r.raw_handle.clone();
    let cmd = r.raw_handle.as_ref().map(|h| Provenance::Cmd {
        id: h.trim_start_matches("h:").to_string(),
    });

    if let Some(summary) = &r.summary {
        section.items.push(Item::pinned(summary.clone()));
    }
    // Small positional decay keeps the tool's own ordering when the budget is tight.
    let decay = |i: usize| 1.0 - (i as f32 * 0.001).min(0.5);

    if let Some(ref delta) = r.delta {
        // Delta mode: show new diagnostics, fixed diagnostics summary, and collapsed unchanged count
        for (i, d) in delta
            .new_diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .enumerate()
        {
            let text = d.to_string();
            section.items.push(with_file(
                Item::new(format!("New: {text}"), 10.0 * decay(i)),
                d.file.as_deref(),
                d.line,
            ));
        }

        let fixed_errors: Vec<_> = delta
            .fixed_diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        if !fixed_errors.is_empty() {
            section.items.push(Item::new(
                format!("Fixed: {} diagnostic(s) resolved", fixed_errors.len()),
                8.0,
            ));
            for (i, d) in fixed_errors.iter().take(3).enumerate() {
                let text = d.to_string();
                section.items.push(with_file(
                    Item::new(format!("  - fixed: {text}"), 7.0 * decay(i)),
                    d.file.as_deref(),
                    d.line,
                ));
            }
        }

        if delta.still_failing_count > 0 {
            section.items.push(Item::new(
                format!(
                    "Still failing: {} unchanged diagnostic(s)",
                    delta.still_failing_count
                ),
                6.0,
            ));
        }

        for (i, d) in delta
            .new_diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .enumerate()
        {
            let text = d.to_string();
            section.items.push(with_file(
                Item::new(format!("New warning: {text}"), 2.0 * decay(i)),
                d.file.as_deref(),
                d.line,
            ));
        }
    } else {
        for (i, (text, d)) in grouped(&r.diagnostics, Severity::Error)
            .into_iter()
            .enumerate()
        {
            section.items.push(with_file(
                Item::new(text, 10.0 * decay(i)),
                d.file.as_deref(),
                d.line,
            ));
        }
    }

    for (i, t) in r.failing_tests.iter().enumerate() {
        section.items.push(Item::new(t.to_string(), 9.0 * decay(i)));
    }
    for (i, f) in r.facts.iter().enumerate() {
        section.items.push(Item::new(f.clone(), 4.0 * decay(i)));
    }

    if r.delta.is_none() {
        for (i, (text, d)) in grouped(&r.diagnostics, Severity::Warning)
            .into_iter()
            .enumerate()
        {
            section.items.push(with_file(
                Item::new(text, 2.0 * decay(i)),
                d.file.as_deref(),
                d.line,
            ));
        }
    }
    if let Some(ref dd) = r.drain_delta {
        for (tmpl, _cnt) in &dd.new_templates {
            section.items.push(Item::new(tmpl.clone(), 7.0));
        }
        for tmpl in &dd.gone_templates {
            section
                .items
                .push(Item::new(format!("- gone: {tmpl}"), 6.0));
        }
        if dd.unchanged_count > 0 {
            let label = if dd.unchanged_count == 1 {
                "1 unchanged log template".to_string()
            } else {
                format!("{} unchanged log templates", dd.unchanged_count)
            };
            section.items.push(Item::new(label, 5.0));
        }
    } else if let Some(excerpt) = &r.excerpt {
        let mut item = Item::new(excerpt.clone(), 6.0);
        item.source = cmd;
        section.items.push(item);
    }
    section
}

/// Diagnostics sharing code and message collapse to one line listing their locations,
/// so 60 copies of the same mistake cost one item instead of 60.
fn grouped(diags: &[Diagnostic], severity: Severity) -> Vec<(String, &Diagnostic)> {
    const SHOWN: usize = 8;
    let mut groups: Vec<(&Diagnostic, Vec<&Diagnostic>)> = Vec::new();
    for d in diags.iter().filter(|d| d.severity == severity) {
        match groups
            .iter_mut()
            .find(|(first, _)| first.code == d.code && first.message == d.message)
        {
            Some((_, members)) => members.push(d),
            None => groups.push((d, vec![d])),
        }
    }
    groups
        .into_iter()
        .map(|(first, members)| {
            if members.len() == 1 {
                return (first.to_string(), first);
            }
            let code = first
                .code
                .as_deref()
                .map(|c| format!("[{c}]"))
                .unwrap_or_default();
            let mut locs: Vec<String> = Vec::new();
            let mut last_file: Option<&str> = None;
            for m in members.iter().take(SHOWN) {
                let pos = match (m.line, m.col) {
                    (Some(l), Some(c)) => format!("{l}:{c}"),
                    (Some(l), None) => l.to_string(),
                    _ => String::new(),
                };
                let file = m.file.as_deref();
                locs.push(if file == last_file {
                    pos
                } else {
                    format!("{}:{pos}", file.unwrap_or("?"))
                });
                last_file = file;
            }
            let more = members.len().saturating_sub(SHOWN);
            let tail = if more > 0 {
                format!(" …+{more}")
            } else {
                String::new()
            };
            (
                format!(
                    "{severity}{code} {} (×{}) at {}{tail}",
                    first.message,
                    members.len(),
                    locs.join(", ")
                ),
                first,
            )
        })
        .collect()
}

fn with_file(item: Item, file: Option<&str>, line: Option<u32>) -> Item {
    match file {
        Some(path) => item.with_source(Provenance::File {
            path: path.to_string(),
            line,
        }),
        None => item,
    }
}

/// Packs `sections` into a Brief whose rendered Markdown fits `budget` tokens.
/// Aligns with prompt cache boundaries: Immutable Prefix (Workspace, Repo Map, Pinned Rules)
/// remains byte-identical across turns, followed by the Dynamic Suffix (Diagnostics, Delta).
pub fn assemble(
    task: &str,
    sections: Vec<Section>,
    raw_tokens: usize,
    budget: usize,
    elapsed_ms: u64,
) -> Brief {
    assemble_with_quotas(
        task,
        sections,
        raw_tokens,
        budget,
        elapsed_ms,
        &std::collections::HashMap::new(),
    )
}

/// Packs a symbol-level diff summary into a budgeted Brief.
pub fn format_diff_brief(summary: &scout_code::DiffSummary, budget: usize) -> Brief {
    let task_title = format!("diff {}", summary.rev);
    let sections = scout_code::diff_sections(summary);
    assemble(&task_title, sections, 1000, budget, 0)
}

/// Packs a symbol history report into a budgeted Brief.
pub fn format_history_brief(report: &scout_code::HistoryReport, budget: usize) -> Brief {
    let task_title = format!("history {}", report.target);
    let sections = scout_code::history_sections(report);
    assemble(&task_title, sections, 1000, budget, 0)
}

/// Packs `sections` using adaptive section quotas from recipe configurations.
/// Unused quota from satisfied sections automatically flows to deficit sections.
pub fn assemble_with_quotas(
    task: &str,
    mut sections: Vec<Section>,
    raw_tokens: usize,
    budget: usize,
    elapsed_ms: u64,
    quotas: &std::collections::HashMap<String, f64>,
) -> Brief {
    sections.sort_by(|a, b| match (a.stable, b.stable) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (true, true) => {
            let priority = |s: &Section| {
                if s.title.contains("Workspace") {
                    0
                } else if s.title.contains("Repo Map") || s.title.contains("Map") {
                    1
                } else if s.title.contains("Type Shapes") {
                    2
                } else {
                    3
                }
            };
            priority(a).cmp(&priority(b))
        }
        (false, false) => std::cmp::Ordering::Equal,
    });

    let evidence = raw_tokens > 0 && sections.iter().any(|s| !s.stable && !s.items.is_empty());

    let skeleton = Brief {
        task: task.to_string(),
        sections: sections
            .iter()
            .map(|s| Section {
                items: Vec::new(),
                ..s.clone()
            })
            .collect(),
        stats: Stats {
            raw_tokens,
            packed_tokens: 0,
            budget,
            elapsed_ms,
        },
        evidence,
        markdown: None,
    };
    // Headers, stats line and room for one "elided" note per section.
    let overhead = tokens::count(&render_markdown(&skeleton)) + 24 * sections.len();
    let available_content = budget.saturating_sub(overhead);

    let use_quotas = !quotas.is_empty() && sections.len() > 1;

    if !use_quotas {
        let mut cands = Vec::new();
        for s in &sections {
            for item in &s.items {
                cands.push(Candidate {
                    tokens: tokens::count(&render_item(item)),
                    score: item.score,
                    pinned: item.pinned,
                });
            }
        }
        let keep = budget::select(&cands, available_content);

        let mut flags = keep.into_iter();
        for s in &mut sections {
            let before = s.items.len();
            s.items.retain(|_| flags.next().unwrap_or(false));
            s.elided = before - s.items.len();
        }
    } else {
        // 1. Assign quota weight to each section
        let mut weights: Vec<f64> = sections
            .iter()
            .map(|s| match_section_quota(&s.title, quotas).unwrap_or(0.10))
            .collect();
        let total_w: f64 = weights.iter().sum();
        if total_w > 0.0 {
            for w in &mut weights {
                *w /= total_w;
            }
        } else {
            let eq = 1.0 / sections.len() as f64;
            weights.fill(eq);
        }

        // 2. Measure pinned tokens and unpinned demand per section
        let mut section_cands: Vec<Vec<Candidate>> = Vec::new();
        let mut pinned_tokens_per_sec: Vec<usize> = Vec::new();
        let mut demand_tokens_per_sec: Vec<usize> = Vec::new();

        for s in &sections {
            let mut cands = Vec::new();
            let mut pinned = 0usize;
            let mut demand = 0usize;
            for item in &s.items {
                let cost = tokens::count(&render_item(item));
                cands.push(Candidate {
                    tokens: cost,
                    score: item.score,
                    pinned: item.pinned,
                });
                if item.pinned {
                    pinned += cost;
                } else {
                    demand += cost;
                }
            }
            pinned_tokens_per_sec.push(pinned);
            demand_tokens_per_sec.push(demand);
            section_cands.push(cands);
        }

        let total_pinned: usize = pinned_tokens_per_sec.iter().sum();
        let unpinned_pool = available_content.saturating_sub(total_pinned);

        // 3. Compute initial quota per section
        let mut allocated_unpinned: Vec<usize> = weights
            .iter()
            .map(|&w| ((unpinned_pool as f64) * w) as usize)
            .collect();

        // 4. Flow unused quota from satisfied sections to deficit sections
        let mut unused_pool = 0usize;
        let mut deficit_indices = Vec::new();

        for i in 0..sections.len() {
            if demand_tokens_per_sec[i] <= allocated_unpinned[i] {
                unused_pool += allocated_unpinned[i] - demand_tokens_per_sec[i];
                allocated_unpinned[i] = demand_tokens_per_sec[i];
            } else {
                deficit_indices.push(i);
            }
        }

        if unused_pool > 0 && !deficit_indices.is_empty() {
            let deficit_weight_sum: f64 = deficit_indices.iter().map(|&idx| weights[idx]).sum();
            for &idx in &deficit_indices {
                let share = if deficit_weight_sum > 0.0 {
                    weights[idx] / deficit_weight_sum
                } else {
                    1.0 / deficit_indices.len() as f64
                };
                let extra = ((unused_pool as f64) * share) as usize;
                allocated_unpinned[idx] += extra;
            }
        }

        // 5. Select items inside each section under its adapted budget
        for (i, s) in sections.iter_mut().enumerate() {
            let sec_budget = pinned_tokens_per_sec[i] + allocated_unpinned[i];
            let keep = budget::select(&section_cands[i], sec_budget);
            let before = s.items.len();
            let mut flags = keep.into_iter();
            s.items.retain(|_| flags.next().unwrap_or(false));
            s.elided = before - s.items.len();
        }
    }

    let mut brief = Brief {
        sections,
        ..skeleton
    };
    brief.evidence = brief.stats.raw_tokens > 0
        && brief
            .sections
            .iter()
            .any(|s| !s.stable && !s.items.is_empty());
    let mut packed = tokens::count(&render_markdown(&brief));

    // 6. Guarantee budget invariant
    while packed > budget {
        // Drop lowest score non-pinned item from non-stable section
        let mut lowest_score = f32::MAX;
        let mut target_sec: Option<usize> = None;
        let mut target_item: Option<usize> = None;

        for (sec_idx, s) in brief.sections.iter().enumerate() {
            if s.stable {
                continue;
            }
            for (item_idx, item) in s.items.iter().enumerate() {
                if !item.pinned && item.score < lowest_score {
                    lowest_score = item.score;
                    target_sec = Some(sec_idx);
                    target_item = Some(item_idx);
                }
            }
        }

        if let (Some(s_idx), Some(i_idx)) = (target_sec, target_item) {
            brief.sections[s_idx].items.remove(i_idx);
            brief.sections[s_idx].elided += 1;
            packed = tokens::count(&render_markdown(&brief));
        } else {
            break;
        }
    }

    brief.stats.packed_tokens = packed;
    brief
}

fn match_section_quota(
    title: &str,
    quotas: &std::collections::HashMap<String, f64>,
) -> Option<f64> {
    let lower = title.to_ascii_lowercase();
    for (k, &v) in quotas {
        if lower.contains(&k.to_ascii_lowercase()) {
            return Some(v);
        }
    }
    if lower.contains('$')
        || lower.contains("run")
        || lower.contains("diagnostic")
        || lower.contains("compiler")
        || lower.contains("build")
        || lower.contains("test")
    {
        quotas
            .get("diagnostics")
            .or_else(|| quotas.get("build"))
            .or_else(|| quotas.get("run"))
            .copied()
    } else if lower.contains("context")
        || lower.contains("source")
        || lower.contains("code")
        || lower.contains("fold")
        || lower.contains("slice")
    {
        quotas
            .get("source")
            .or_else(|| quotas.get("context"))
            .copied()
    } else if lower.contains("map") || lower.contains("structure") || lower.contains("architecture")
    {
        quotas.get("map").copied()
    } else if lower.contains("doc")
        || lower.contains("hotspot")
        || lower.contains("search")
        || lower.contains("historical")
    {
        quotas
            .get("docs")
            .or_else(|| quotas.get("hotspots"))
            .copied()
    } else {
        None
    }
}

pub fn render_markdown(b: &Brief) -> String {
    let mut out = format!("# Brief: {}\n", b.task);
    let s = &b.stats;
    out.push_str(&format!(
        "> scout · {} tokens (raw {}, budget {}) · {}\n",
        s.packed_tokens,
        s.raw_tokens,
        s.budget,
        human_ms(s.elapsed_ms)
    ));
    for section in &b.sections {
        out.push_str(&format!("\n## {}\n", section.title));
        for item in &section.items {
            out.push_str(&render_item(item));
        }
        match (section.elided, &section.handle) {
            (0, _) => {}
            (n, Some(h)) => out.push_str(&format!(
                "- … {n} more elided · full output: `scout expand {h}`\n"
            )),
            (n, None) => out.push_str(&format!("- … {n} more elided\n")),
        }
    }
    out
}

/// Sort sections and items deterministically for prompt caching.
pub fn apply_cache_stable(b: &mut Brief) {
    for s in &mut b.sections {
        s.title = strip_timing(&s.title);
    }
    b.sections.sort_by(|a, b| a.title.cmp(&b.title));
    for s in &mut b.sections {
        s.items.sort_by(|x, y| {
            y.score
                .partial_cmp(&x.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| x.text.cmp(&y.text))
        });
    }
}

/// Drop a trailing per-command duration (`... · exit 0 · 6ms`, `... · 1.2s`): it differs on every
/// run and would break byte-stable output. Elapsed time lives in the volatile footer instead.
fn strip_timing(title: &str) -> String {
    if let Some((head, tail)) = title.rsplit_once(" · ") {
        let t = tail.trim();
        let num = t.strip_suffix("ms").or_else(|| t.strip_suffix('s'));
        if let Some(n) = num {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.') {
                return head.to_string();
            }
        }
    }
    title.to_string()
}

pub fn render_markdown_stable(b: &Brief) -> String {
    let mut out = format!("# Brief: {}\n", b.task);
    let s = &b.stats;
    out.push_str(&format!(
        "> scout · {} tokens (raw {}, budget {})\n",
        s.packed_tokens, s.raw_tokens, s.budget
    ));
    for section in &b.sections {
        out.push_str(&format!("\n## {}\n", section.title));
        for item in &section.items {
            out.push_str(&render_item(item));
        }
        match (section.elided, &section.handle) {
            (0, _) => {}
            (n, Some(h)) => out.push_str(&format!(
                "- … {n} more elided · full output: `scout expand {h}`\n"
            )),
            (n, None) => out.push_str(&format!("- … {n} more elided\n")),
        }
    }
    out.push_str(&format!(
        "\n---\n<!-- volatile footer -->\nelapsed: {}\n",
        human_ms(s.elapsed_ms)
    ));
    out
}

pub fn render_compact(b: &Brief) -> String {
    let mut out = format!(
        "brief: {} ({}t · {})\n",
        b.task,
        b.stats.packed_tokens,
        human_ms(b.stats.elapsed_ms)
    );
    for section in &b.sections {
        let label = short_section_title(&section.title);
        out.push_str(&format!("\n[{label}]\n"));
        let mut current_path: Option<String> = None;
        for item in &section.items {
            let path = item_path(item);
            match (path, &current_path) {
                (Some(p), Some(curr)) if p == *curr => {
                    let formatted = format_compact_item_under_path(&item.text, &p);
                    out.push_str(&formatted);
                }
                (Some(p), _) => {
                    out.push_str(&format!("{p}:\n"));
                    current_path = Some(p.clone());
                    let formatted = format_compact_item_under_path(&item.text, &p);
                    out.push_str(&formatted);
                }
                (None, _) => {
                    current_path = None;
                    let formatted = format_compact_item_standalone(&item.text);
                    out.push_str(&formatted);
                }
            }
        }
        match (section.elided, &section.handle) {
            (0, _) => {}
            (n, Some(h)) => {
                out.push_str(&format!("  … {n} more elided (scout expand {h})\n"));
            }
            (n, None) => out.push_str(&format!("  … {n} more elided\n")),
        }
    }
    out
}

pub fn render_compact_stable(b: &Brief) -> String {
    let mut out = format!("brief: {} ({}t)\n", b.task, b.stats.packed_tokens);
    for section in &b.sections {
        let label = short_section_title(&section.title);
        out.push_str(&format!("\n[{label}]\n"));
        let mut current_path: Option<String> = None;
        for item in &section.items {
            let path = item_path(item);
            match (path, &current_path) {
                (Some(p), Some(curr)) if p == *curr => {
                    let formatted = format_compact_item_under_path(&item.text, &p);
                    out.push_str(&formatted);
                }
                (Some(p), _) => {
                    out.push_str(&format!("{p}:\n"));
                    current_path = Some(p.clone());
                    let formatted = format_compact_item_under_path(&item.text, &p);
                    out.push_str(&formatted);
                }
                (None, _) => {
                    current_path = None;
                    let formatted = format_compact_item_standalone(&item.text);
                    out.push_str(&formatted);
                }
            }
        }
        match (section.elided, &section.handle) {
            (0, _) => {}
            (n, Some(h)) => {
                out.push_str(&format!("  … {n} more elided (scout expand {h})\n"));
            }
            (n, None) => out.push_str(&format!("  … {n} more elided\n")),
        }
    }
    out.push_str(&format!(
        "\n[volatile]\nelapsed: {}\n",
        human_ms(b.stats.elapsed_ms)
    ));
    out
}

pub fn short_section_title(title: &str) -> String {
    let t = title.trim();
    if let Some(cmd) = t.strip_prefix("$ ") {
        return cmd.to_string();
    }
    if let Some(rest) = t.strip_prefix("Diagnostics: ") {
        return format!("diag: {}", rest.trim());
    }
    if t.starts_with("Code search: ") {
        return "search".to_string();
    }
    if t.starts_with("Relevant source: ") {
        return "source".to_string();
    }
    if t.eq_ignore_ascii_case("Workspace overview") || t.eq_ignore_ascii_case("Workspace") {
        return "workspace".to_string();
    }
    if t.eq_ignore_ascii_case("File map") {
        return "map".to_string();
    }
    if t.eq_ignore_ascii_case("Historical git churn") {
        return "churn".to_string();
    }
    if let Some(rest) = t.strip_prefix("Impact: ") {
        return format!("impact: {}", rest.trim());
    }
    if let Some(rest) = t.strip_prefix("Slice: ") {
        return format!("slice: {}", rest.trim());
    }
    t.to_string()
}

fn item_path(item: &Item) -> Option<String> {
    if let Some(Provenance::File { path, .. }) = &item.source {
        if !path.is_empty() {
            return Some(path.clone());
        }
    }
    if let Some(first_line) = item.text.lines().next() {
        if let Some((part, _)) = first_line.split_once(':') {
            let p = part.trim();
            if (p.contains('/')
                || p.contains('\\')
                || p.ends_with(".rs")
                || p.ends_with(".cs")
                || p.ends_with(".py")
                || p.ends_with(".js")
                || p.ends_with(".ts")
                || p.ends_with(".go")
                || p.ends_with(".toml"))
                && !p.contains(' ')
            {
                return Some(p.to_string());
            }
        }
    }
    None
}

fn format_compact_item_under_path(text: &str, path: &str) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_end();
        if i == 0 {
            let stripped = if let Some(rest) = trimmed.strip_prefix(path) {
                rest.strip_prefix(':').unwrap_or(rest).trim_start()
            } else {
                trimmed.trim_start()
            };
            if !stripped.is_empty() {
                out.push_str("  ");
                out.push_str(stripped);
                out.push('\n');
            }
        } else {
            out.push_str("  ");
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    if out.is_empty() && !text.is_empty() {
        out.push_str("  ");
        out.push_str(text.trim());
        out.push('\n');
    }
    out
}

fn format_compact_item_standalone(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let trimmed = line.trim_end();
        out.push_str("  ");
        out.push_str(trimmed.trim_start());
        out.push('\n');
    }
    out
}

pub fn render_item(item: &Item) -> String {
    if item.text.contains('\n') {
        format!("```text\n{}\n```\n", item.text.trim_end())
    } else {
        format!("- {}\n", item.text)
    }
}

pub fn header_overhead(task: &str, sections: &[Section]) -> usize {
    let skeleton = Brief {
        task: task.to_string(),
        sections: sections
            .iter()
            .map(|s| Section {
                items: Vec::new(),
                ..s.clone()
            })
            .collect(),
        stats: Stats {
            raw_tokens: 0,
            packed_tokens: 0,
            budget: 0,
            elapsed_ms: 0,
        },
        evidence: false,
        markdown: None,
    };
    tokens::count(&render_markdown(&skeleton))
}

pub fn unreduced_tokens(task: &str, sections: &[Section], budget: usize, elapsed_ms: u64) -> usize {
    let unreduced = Brief {
        task: task.to_string(),
        sections: sections.to_vec(),
        stats: Stats {
            raw_tokens: budget,
            packed_tokens: budget,
            budget,
            elapsed_ms,
        },
        evidence: false,
        markdown: None,
    };
    tokens::count(&render_markdown(&unreduced))
}

fn human_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(errors: usize) -> RunReport {
        RunReport {
            command: "cargo build".into(),
            exit_code: Some(101),
            timed_out: false,
            elapsed_ms: 2300,
            cached: false,
            tool: "cargo".into(),
            summary: Some("error: could not compile `demo`".into()),
            diagnostics: (0..errors)
                .map(|i| Diagnostic {
                    severity: Severity::Error,
                    code: Some("E0308".into()),
                    file: Some(format!("src/file_{i}.rs")),
                    line: Some(i as u32 + 1),
                    col: Some(1),
                    message: format!("cannot find value `name_{i}` in this scope of the module"),
                })
                .collect(),
            failing_tests: vec![],
            facts: vec![],
            excerpt: None,
            raw_handle: Some("h:abc123abc123".into()),
            raw_tokens: 50_000,
            delta: None,
            drain_delta: None,
        }
    }

    #[test]
    fn brief_fits_budget_and_points_to_raw() {
        let brief = assemble(
            "fix build",
            vec![run_section(&report(200))],
            50_000,
            400,
            10,
        );
        assert!(
            brief.stats.packed_tokens <= 400,
            "packed {}",
            brief.stats.packed_tokens
        );
        let md = render_markdown(&brief);
        assert!(md.contains("error: could not compile"), "summary is pinned");
        assert!(md.contains("scout expand h:abc123abc123"));
        assert!(brief.sections[0].elided > 0);
    }

    #[test]
    fn identical_diagnostics_collapse_to_one_item() {
        let mut r = report(30);
        r.diagnostics
            .iter_mut()
            .for_each(|d| d.message = "mismatched types".into());
        let section = run_section(&r);
        assert_eq!(section.items.len(), 2, "summary + one grouped error");
        assert!(section.items[1]
            .text
            .contains("(×30) at src/file_0.rs:1:1, src/file_1.rs:2:1"));
        assert!(section.items[1].text.ends_with("…+22"));
    }

    #[test]
    fn stable_sections_come_first() {
        let ws = Section::new("Workspace", true);
        let brief = assemble("t", vec![run_section(&report(1)), ws], 0, 1000, 0);
        assert_eq!(brief.sections[0].title, "Workspace");
    }

    #[test]
    fn assemble_never_rewrites_raw_tokens() {
        let mut section = Section::new("Items", false);
        for i in 0..50 {
            section.items.push(Item::new(
                format!("item {i} with some descriptive words to consume tokens"),
                1.0,
            ));
        }
        let brief = assemble("test task", vec![section], 10, 1000, 5);
        assert_eq!(
            brief.stats.raw_tokens, 10,
            "raw_tokens must not be rewritten"
        );
        assert!(
            brief.stats.packed_tokens > 10,
            "packed tokens must exceed raw"
        );
    }

    #[test]
    fn test_adaptive_budget_split_quotas_and_overflow() {
        use std::collections::HashMap;

        // Section A: Diagnostics with large demand (30 items, ~600 tokens)
        let mut sec_a = Section::new("Compiler Diagnostics", false);
        for i in 0..30 {
            sec_a.items.push(Item::new(
                format!("src/module_{i}.rs: error[E0425]: cannot find function `helper_{i}` in this scope"),
                8.0,
            ));
        }

        // Section B: Source Context with small demand (only 2 small items, ~40 tokens)
        let mut sec_b = Section::new("Source Context", false);
        sec_b.items.push(Item::new(
            "fn main() { println!(\"start\"); }".to_string(),
            7.0,
        ));
        sec_b.items.push(Item::new(
            "fn helper_0() { println!(\"ok\"); }".to_string(),
            7.0,
        ));

        let mut quotas = HashMap::new();
        quotas.insert("diagnostics".to_string(), 0.70);
        quotas.insert("source".to_string(), 0.30);

        // Under 400 budget: Section B easily fits all its items (~40 tokens)
        // Its unused 30% quota flows to Section A, allowing Section A to pack more items than its base 70%
        let brief =
            assemble_with_quotas("diagnose build", vec![sec_a, sec_b], 5000, 400, 10, &quotas);

        assert!(
            brief.stats.packed_tokens <= 400,
            "Must satisfy budget invariant: {}",
            brief.stats.packed_tokens
        );

        // Section B has 0 elided because Section B items fit and surplus was given to Section A
        let sec_b_packed = brief
            .sections
            .iter()
            .find(|s| s.title == "Source Context")
            .unwrap();
        assert_eq!(
            sec_b_packed.items.len(),
            2,
            "Source context items should all fit"
        );
        assert_eq!(sec_b_packed.elided, 0);

        // Section A received the flowed surplus and packed multiple items
        let sec_a_packed = brief
            .sections
            .iter()
            .find(|s| s.title == "Compiler Diagnostics")
            .unwrap();
        assert!(
            sec_a_packed.items.len() >= 6,
            "Diagnostics should receive flowed quota: got {}",
            sec_a_packed.items.len()
        );
    }

    #[test]
    fn test_render_compact_formatting_and_grouping() {
        let mut sec = Section::new("Workspace overview", true);
        sec.items.push(Item::new("Rust 2021", 1.0));
        sec.items.push(Item::new("cargo build", 1.0));

        let mut sec_code = Section::new("Code search: RouterService", false);
        sec_code.items.push(
            Item::new(
                "src/router.rs:10-20 fn resolve() {\n  // body\n  [expand: h:1111]\n}",
                1.0,
            )
            .with_source(Provenance::File {
                path: "src/router.rs".to_string(),
                line: Some(10),
            }),
        );
        sec_code.items.push(
            Item::new(
                "src/router.rs:30-40 fn dispatch() {\n  // body\n  [expand: h:2222]\n}",
                1.0,
            )
            .with_source(Provenance::File {
                path: "src/router.rs".to_string(),
                line: Some(30),
            }),
        );
        sec_code
            .items
            .push(
                Item::new("src/other.rs:5 fn other()", 1.0).with_source(Provenance::File {
                    path: "src/other.rs".to_string(),
                    line: Some(5),
                }),
            );
        sec_code.handle = Some("h:elided999".to_string());
        sec_code.elided = 3;

        let brief = Brief {
            task: "find router implementation".to_string(),
            sections: vec![sec, sec_code],
            stats: Stats {
                raw_tokens: 1000,
                packed_tokens: 350,
                budget: 500,
                elapsed_ms: 120,
            },
            evidence: true,
            markdown: None,
        };

        let compact = render_compact(&brief);
        // No markdown headers or code fences
        assert!(!compact.contains("# Brief:"));
        assert!(!compact.contains("## "));
        assert!(!compact.contains("```"));
        assert!(!compact.contains("> scout"));

        // Short section labels
        assert!(compact.contains("[workspace]"));
        assert!(compact.contains("[search]"));

        // Path printed once for the group
        let router_count = compact.matches("src/router.rs").count();
        assert_eq!(
            router_count, 1,
            "src/router.rs should only be printed once for the group header"
        );
        assert!(compact.contains("src/other.rs:"));

        // Handles and diagnostics preserved
        assert!(compact.contains("[expand: h:1111]"));
        assert!(compact.contains("[expand: h:2222]"));
        assert!(compact.contains("scout expand h:elided999"));
        assert!(compact.contains("… 3 more elided"));
    }
}

#[cfg(test)]
mod cache_stable_tests {
    use super::strip_timing;

    #[test]
    fn trailing_durations_are_stripped_and_other_text_is_kept() {
        assert_eq!(
            strip_timing("$ git diff · exit 0 · 6ms"),
            "$ git diff · exit 0"
        );
        assert_eq!(
            strip_timing("$ cargo test · exit 1 · 1.25s"),
            "$ cargo test · exit 1"
        );
        assert_eq!(
            strip_timing("Search: foo · 3 results"),
            "Search: foo · 3 results"
        );
        assert_eq!(strip_timing("Files · ms"), "Files · ms");
        assert_eq!(strip_timing("plain"), "plain");
    }
}
