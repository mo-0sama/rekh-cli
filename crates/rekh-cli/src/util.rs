//! Shared output and input helpers.

use crate::*;

pub(crate) static PRETTY_JSON: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(crate) static JSON_FIELDS: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

pub(crate) fn set_json_fields(fields: &str) {
    if let Ok(mut lock) = JSON_FIELDS.write() {
        if fields == "all" || fields.is_empty() {
            *lock = None;
        } else {
            *lock = Some(fields.to_string());
        }
    }
}

/// `--json` output. Compact by default (indentation is pure token cost for an LLM reader);
/// `--pretty` restores indented output for humans.
pub(crate) fn json_out<T: serde::Serialize>(v: &T) -> serde_json::Result<String> {
    let mut val = serde_json::to_value(v)?;
    if let Ok(guard) = JSON_FIELDS.read() {
        if let Some(ref fields) = *guard {
            if let Some(obj) = val.as_object_mut() {
                let requested: std::collections::HashSet<&str> =
                    fields.split(',').map(|s| s.trim()).collect();
                if !requested.contains("all") && !requested.is_empty() {
                    obj.retain(|k, _| requested.contains(k.as_str()));
                }
            }
        }
    }
    if PRETTY_JSON.load(std::sync::atomic::Ordering::Relaxed) {
        serde_json::to_string_pretty(&val)
    } else {
        serde_json::to_string(&val)
    }
}

pub fn render_brief(b: &rekh_core::Brief, format: OutputFormat) -> String {
    let stable = rekh_core::paths::env_var("REKH_CACHE_STABLE")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    if stable {
        let mut cloned = b.clone();
        rekh_brief::apply_cache_stable(&mut cloned);
        match format {
            OutputFormat::Markdown => rekh_brief::render_markdown_stable(&cloned),
            OutputFormat::Compact => rekh_brief::render_compact_stable(&cloned),
        }
    } else {
        match format {
            OutputFormat::Markdown => render_markdown(b),
            OutputFormat::Compact => render_compact(b),
        }
    }
}

/// Mirror the command's status so `rekh run cargo test && …` behaves; 124 on timeout like `timeout(1)`.
pub(crate) fn exit_code_of(r: &RunReport) -> ExitCode {
    match (r.timed_out, r.exit_code) {
        (true, _) => ExitCode::from(124),
        (false, Some(code)) => ExitCode::from(code.clamp(0, 255) as u8),
        (false, None) => ExitCode::from(137),
    }
}

pub(crate) fn read_input(file: Option<PathBuf>) -> Result<String> {
    match file {
        Some(path) if path.as_os_str() != "-" => {
            std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
        }
        _ => {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s)?;
            Ok(s)
        }
    }
}

pub(crate) fn ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

pub(crate) fn print_brief_json(brief: &rekh_core::Brief, fields: &str) -> anyhow::Result<()> {
    let requested: std::collections::HashSet<&str> = fields.split(',').map(|s| s.trim()).collect();
    if requested.contains("all") || requested.is_empty() {
        println!("{}", json_out(brief)?);
    } else {
        let mut map = serde_json::Map::new();
        if requested.contains("task") {
            map.insert("task".to_string(), serde_json::to_value(&brief.task)?);
        }
        if requested.contains("sections") {
            map.insert(
                "sections".to_string(),
                serde_json::to_value(&brief.sections)?,
            );
        }
        if requested.contains("stats") {
            map.insert("stats".to_string(), serde_json::to_value(&brief.stats)?);
        }
        if requested.contains("evidence") {
            map.insert(
                "evidence".to_string(),
                serde_json::to_value(brief.evidence)?,
            );
        }
        if requested.contains("markdown") {
            map.insert(
                "markdown".to_string(),
                serde_json::to_value(&brief.markdown)?,
            );
        }
        println!("{}", json_out(&map)?);
    }
    Ok(())
}

/// Serialises `build(k)` for the largest `k <= n` whose compact JSON fits `budget` tokens
/// (`k` is the number of list items kept; `k == 0` is always returned as a last resort).
pub(crate) fn json_fit(
    n: usize,
    budget: usize,
    build: impl Fn(usize) -> serde_json::Value,
) -> serde_json::Result<String> {
    for k in (1..=n).rev() {
        let s = json_out(&build(k))?;
        if rekh_pack::tokens::count(&s) <= budget {
            return Ok(s);
        }
    }
    json_out(&build(0))
}
