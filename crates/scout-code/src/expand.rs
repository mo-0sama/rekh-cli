use anyhow::{anyhow, Context, Result};
use rusqlite::Connection;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpandedContent {
    pub target: String,
    pub kind: String,
    pub label: String,
    pub path: Option<String>,
    pub line_start: Option<usize>,
    pub line_end: Option<usize>,
    pub text: String,
}

pub fn select_lines(text: &str, range: Option<&str>, grep: Option<&str>) -> Result<String> {
    let lines: Vec<&str> = text.lines().collect();
    let (from, to) = match range {
        None => (1, lines.len()),
        Some(r) => {
            let (a, b) = if let Some(pair) = r.split_once(':') {
                pair
            } else if let Some(pair) = r.split_once('-') {
                pair
            } else {
                return Err(anyhow!("--lines expects A:B or A-B"));
            };
            let a: usize = if a.is_empty() { 1 } else { a.parse()? };
            let b: usize = if b.is_empty() {
                lines.len()
            } else {
                b.parse()?
            };
            (a.max(1), b.min(lines.len()))
        }
    };

    let mut out = String::new();
    let re = grep.map(regex::Regex::new).transpose()?;
    for (i, line) in lines
        .iter()
        .enumerate()
        .take(to)
        .skip(from.saturating_sub(1))
    {
        match &re {
            Some(r) if !r.is_match(line) => {}
            Some(_) => out.push_str(&format!("{}: {line}\n", i + 1)),
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    Ok(out)
}

/// Expand a target:
/// 1. `sym:Name` or `sym:Type.Member`: query symbols table, slice definition lines.
/// 2. `path/to/file.rs:120-180` or `path/to/file.rs:120`: slice file lines directly.
/// 3. `path/to/file.rs`: read file directly.
/// 4. `h:<hash>` or `<hash>`: fetch blob from store.
pub fn expand_target(
    root: &Path,
    store: &Store,
    target: &str,
    lines: Option<&str>,
    grep: Option<&str>,
) -> Result<ExpandedContent> {
    // 1. Symbol query (sym:...)
    if let Some(sym) = target.strip_prefix("sym:") {
        return expand_symbol(root, store.conn(), target, sym, lines, grep);
    }

    let resolve_file = |path_str: &str| -> Option<PathBuf> {
        let p1 = root.join(path_str);
        if p1.is_file() {
            return Some(p1);
        }
        let p2 = Path::new(path_str);
        if p2.is_file() {
            return Some(p2.to_path_buf());
        }
        None
    };

    // 2. File line range (path/to/file.ext:10-20 or path/to/file.ext:10)
    if let Some((path_str, range_str)) = target.rsplit_once(':') {
        if let Some(file_path) = resolve_file(path_str) {
            if let Some((start, end)) = parse_line_range(range_str) {
                let content = fs::read_to_string(&file_path)
                    .with_context(|| format!("reading {}", file_path.display()))?;
                let file_lines: Vec<&str> = content.lines().collect();
                let total = file_lines.len();
                let s = start.max(1).min(total);
                let e = end.max(s).min(total);
                let sliced = file_lines[s.saturating_sub(1)..e].join("\n") + "\n";
                let text = select_lines(&sliced, lines, grep)?;
                return Ok(ExpandedContent {
                    target: target.to_string(),
                    kind: "file_range".to_string(),
                    label: format!("{path_str}:{s}-{e}"),
                    path: Some(path_str.to_string()),
                    line_start: Some(s),
                    line_end: Some(e),
                    text,
                });
            }
        }
    }

    // 3. Whole file path
    if let Some(file_path) = resolve_file(target) {
        let content = fs::read_to_string(&file_path)
            .with_context(|| format!("reading {}", file_path.display()))?;
        let text = select_lines(&content, lines, grep)?;
        return Ok(ExpandedContent {
            target: target.to_string(),
            kind: "file".to_string(),
            label: target.to_string(),
            path: Some(target.to_string()),
            line_start: None,
            line_end: None,
            text,
        });
    }

    // 4. Handle blob from store (h:... or raw hash)
    let handle = target.strip_prefix("h:").unwrap_or(target);
    if let Some((meta, data)) = store.get(handle)? {
        let raw = String::from_utf8_lossy(&data);
        let text = select_lines(&raw, lines, grep)?;
        return Ok(ExpandedContent {
            target: target.to_string(),
            kind: meta.kind,
            label: meta.label,
            path: None,
            line_start: None,
            line_end: None,
            text,
        });
    }

    Err(anyhow!("unknown handle or target: '{target}'"))
}

fn parse_line_range(s: &str) -> Option<(usize, usize)> {
    if let Some((a, b)) = s.split_once('-') {
        let start = a.parse::<usize>().ok()?;
        let end = b.parse::<usize>().ok()?;
        Some((start, end))
    } else if let Some((a, b)) = s.split_once(':') {
        let start = a.parse::<usize>().ok()?;
        let end = b.parse::<usize>().ok()?;
        Some((start, end))
    } else if let Ok(line) = s.parse::<usize>() {
        Some((line, line))
    } else {
        None
    }
}

struct SymMatch {
    path: String,
    line_start: usize,
    line_end: usize,
    name: String,
    kind: String,
}

fn expand_symbol(
    root: &Path,
    conn: &Connection,
    target: &str,
    sym: &str,
    lines: Option<&str>,
    grep: Option<&str>,
) -> Result<ExpandedContent> {
    let mut matches = Vec::new();

    if let Some((type_name, member_name)) = sym.split_once('.') {
        let mut stmt = conn.prepare(
            "SELECT path, line_start, line_end, name, kind FROM symbols WHERE name = ?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([member_name], |r| {
            Ok(SymMatch {
                path: r.get(0)?,
                line_start: r.get(1)?,
                line_end: r.get(2)?,
                name: r.get(3)?,
                kind: r.get(4)?,
            })
        })?;
        for r in rows {
            let m = r?;
            matches.push(m);
        }

        // Filter by type_name matching file path or class
        if let Some(best) = matches.iter().find(|m| {
            m.path
                .to_ascii_lowercase()
                .contains(&type_name.to_ascii_lowercase())
        }) {
            return read_symbol_content(root, target, best, lines, grep);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT path, line_start, line_end, name, kind FROM symbols WHERE name = ?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([sym], |r| {
            Ok(SymMatch {
                path: r.get(0)?,
                line_start: r.get(1)?,
                line_end: r.get(2)?,
                name: r.get(3)?,
                kind: r.get(4)?,
            })
        })?;
        for r in rows {
            matches.push(r?);
        }
    }

    if let Some(best) = matches.into_iter().next() {
        read_symbol_content(root, target, &best, lines, grep)
    } else {
        Err(anyhow!("symbol not found: '{sym}'"))
    }
}

fn read_symbol_content(
    root: &Path,
    target: &str,
    sym: &SymMatch,
    lines: Option<&str>,
    grep: Option<&str>,
) -> Result<ExpandedContent> {
    let file_path = root.join(&sym.path);
    let content = fs::read_to_string(&file_path)
        .with_context(|| format!("reading {}", file_path.display()))?;
    let file_lines: Vec<&str> = content.lines().collect();
    let total = file_lines.len();

    let s = sym.line_start.max(1).min(total);
    let e = sym.line_end.max(s).min(total);

    let raw_symbol = file_lines[s.saturating_sub(1)..e].join("\n") + "\n";
    let text = select_lines(&raw_symbol, lines, grep)?;

    Ok(ExpandedContent {
        target: target.to_string(),
        kind: sym.kind.clone(),
        label: format!("{} ({}:{}-{})", sym.name, sym.path, s, e),
        path: Some(sym.path.clone()),
        line_start: Some(s),
        line_end: Some(e),
        text,
    })
}
