//! `rekh read`: one command that picks the cheapest faithful view of a file.
//!
//! lockfile → package summary; binary → refusal; JSON/NDJSON/CSV → shape + sampled rows;
//! minified → refusal; code → outline with expand handles; markdown → heading tree;
//! logs → collapsed traces + Drain templates; anything else → budgeted compression.

pub mod api;
pub mod ask;
pub mod changes;
pub mod docs;
pub mod handoff;
pub mod lock;
pub mod logs;
pub mod schema;

pub use handoff::{build_handoff, last_handoff, Handoff, HandoffOptions, HandoffSection};

use anyhow::{anyhow, Context, Result};
use rekh_core::Lang;
use rekh_pack::tokens::count;
use rekh_store::Store;
use serde::Serialize;
use std::path::Path;

const MAX_BYTES: u64 = 100 * 1024 * 1024;

pub struct ReadOptions<'a> {
    pub budget: usize,
    /// Focus for prose: keeps the sentences most relevant to the query.
    pub query: Option<&'a str>,
    /// Read minified or binary-looking files anyway.
    pub force: bool,
}

#[derive(Debug, Serialize)]
pub struct Read {
    pub kind: &'static str,
    pub text: String,
    pub raw_tokens: usize,
    pub tokens: usize,
    /// Output holds less than the file; an expand handle is attached when a store is available.
    pub lossy: bool,
    pub handle: Option<String>,
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8192)].contains(&0)
}

fn looks_minified(text: &str) -> bool {
    let lines = text.lines().count().max(1);
    text.len() > 2000 && text.len() / lines > 400
}

fn is_generated(text: &str) -> bool {
    text.lines().take(20).any(|l| {
        let l = l.to_ascii_lowercase();
        l.contains("do not edit")
            || l.contains("@generated")
            || l.contains("code generated")
            || l.contains("auto-generated")
    })
}

fn data_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("json" | "jsonl" | "ndjson" | "csv" | "tsv")
    )
}

fn shape_plus_rows(text: &str, budget: usize) -> Result<String> {
    let whole = rekh_data::process(
        text,
        &rekh_data::Options {
            budget,
            ..Default::default()
        },
    )?;
    if whole.omitted_rows == 0 && whole.tokens <= budget {
        return Ok(whole.text);
    }
    let shape_budget = (budget * 3 / 10).clamp(60, 600);
    let shape = rekh_data::process(
        text,
        &rekh_data::Options {
            budget: shape_budget,
            shape: true,
            ..Default::default()
        },
    )?;
    let rest = budget.saturating_sub(shape.tokens + 12).max(80);
    let rows = rekh_data::process(
        text,
        &rekh_data::Options {
            budget: rest,
            ..Default::default()
        },
    )?;
    Ok(format!("# shape\n{}\n# data\n{}", shape.text, rows.text))
}

fn view(
    path: &Path,
    root: &Path,
    store: Option<&Store>,
    content: &str,
    opts: &ReadOptions,
) -> Result<(&'static str, String)> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");

    if let Some((kind, text)) = schema::detect_and_render(path, content, opts.budget) {
        return Ok((kind, text));
    }

    if lock::is_lockfile(name) {
        if let Some(t) = lock::summarize(name, content, opts.budget) {
            return Ok(("lockfile", t));
        }
    }
    let sniffed =
        content.trim_start().starts_with(['{', '[']) && Lang::from_path(path) == Lang::Other;
    if data_extension(path) || sniffed {
        if let Ok(t) = shape_plus_rows(content, opts.budget) {
            return Ok(("data", t));
        }
    }
    if !opts.force && looks_minified(content) {
        return Err(anyhow!(
            "{} looks minified ({} KB on {} lines); use --force to read it anyway",
            path.display(),
            content.len() / 1024,
            content.lines().count()
        ));
    }
    if Lang::from_path(path) != Lang::Other {
        let res = rekh_code::outline_target(path, root, store, opts.budget)?;
        let note = if is_generated(content) {
            "# generated file\n"
        } else {
            ""
        };
        return Ok(("code", format!("{note}{}", res.text())));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "md" | "markdown" | "mdx")
        || (ext == "txt" && content.lines().any(|l| l.starts_with("# ")))
    {
        if count(content) <= opts.budget {
            return Ok(("doc", content.to_string()));
        }
        if let Some(q) = opts.query {
            return Ok((
                "doc",
                rekh_web::reduce::reduce_markdown(content, Some(q), opts.budget),
            ));
        }
        if let Some(t) = docs::outline_markdown(content, opts.budget) {
            return Ok(("doc", t));
        }
    }
    if count(content) <= opts.budget {
        return Ok(("text", content.to_string()));
    }
    let collapsed = logs::collapse_stack_traces(content);
    let kind = if logs::looks_like_log(content) {
        "log"
    } else {
        "text"
    };
    Ok((
        kind,
        rekh_pack::compress::compress(&collapsed, opts.budget).text,
    ))
}

/// Resolve `path` against `root` and refuse anything that escapes it (absolute paths, `..`, symlinks).
pub fn resolve_in_root(path: &Path, root: &Path) -> Result<std::path::PathBuf> {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    if !candidate.exists() {
        return Err(anyhow!("path does not exist: {}", path.display()));
    }
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let resolved = candidate.canonicalize()?;
    if !resolved.starts_with(&root_canon) {
        return Err(anyhow!(
            "path is outside the workspace root: {}",
            path.display()
        ));
    }
    Ok(resolved)
}

pub fn read_path(
    path: &Path,
    root: &Path,
    store: Option<&Store>,
    opts: &ReadOptions,
) -> Result<Read> {
    let resolved = resolve_in_root(path, root)?;
    if resolved.is_dir() {
        let res = rekh_code::outline_target(&resolved, root, store, opts.budget)?;
        let text = res.text().to_string();
        return Ok(Read {
            kind: "dir",
            tokens: count(&text),
            raw_tokens: 0,
            lossy: true,
            handle: None,
            text,
        });
    }
    let meta = std::fs::metadata(&resolved)?;
    if meta.len() > MAX_BYTES && !opts.force {
        return Err(anyhow!(
            "{} is {} MB; use --force to read it",
            path.display(),
            meta.len() >> 20
        ));
    }
    let bytes =
        std::fs::read(&resolved).with_context(|| format!("cannot read {}", path.display()))?;
    if is_binary(&bytes) && !opts.force {
        return Ok(Read {
            kind: "binary",
            text: format!(
                "{}: binary file, {} bytes (not shown)",
                path.display(),
                bytes.len()
            ),
            raw_tokens: 0,
            tokens: 0,
            lossy: false,
            handle: None,
        });
    }
    let content = String::from_utf8_lossy(&bytes).into_owned();
    let raw_tokens = count(&content);
    let (kind, mut text) = view(&resolved, root, store, &content, opts)?;
    // Bidi controls can make source display differently from how it executes ("Trojan Source").
    let bidi = rekh_core::text::find_bidi_controls(&content);
    if !bidi.is_empty() {
        let mut lines: Vec<usize> = bidi.iter().map(|(l, _)| *l).collect();
        lines.dedup();
        let shown: Vec<String> = lines.iter().take(8).map(|l| l.to_string()).collect();
        text = format!(
            "⚠ {} bidirectional control character(s) at line(s) {}: displayed text may differ from what runs\n{text}",
            bidi.len(),
            shown.join(",")
        );
    }
    let lossy = kind != "dir" && count(&text) < raw_tokens;
    let mut handle = None;
    // Never hand out an expand handle for env files: it would reveal the values the view hides.
    if lossy && kind != "code" && kind != "env" {
        if let Some(s) = store {
            if let Ok(h) = s.put("read", &path.to_string_lossy(), content.as_bytes()) {
                text.push_str(&format!("\n[full file: {h}]"));
                handle = Some(h);
            }
        }
    }
    Ok(Read {
        kind,
        tokens: count(&text),
        raw_tokens,
        lossy,
        handle,
        text,
    })
}
