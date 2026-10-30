//! Per-symbol git history: the commits that touched a symbol's line range, with a short hunk each.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection};
use scout_core::{Brief, Item, Provenance, Section};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

/// Lines of diff kept per commit before truncation.
const MAX_HUNK_LINES: usize = 24;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub commit: String,
    pub author: String,
    pub date: String,
    pub subject: String,
    pub hunk: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryReport {
    pub target: String,
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    /// Other symbols that matched the same name (the first match is reported).
    pub other_matches: usize,
    pub entries: Vec<HistoryEntry>,
}

struct Resolved {
    path: String,
    start: u32,
    end: u32,
    other_matches: usize,
}

fn relative_path(root: &Path, p: &str) -> String {
    let path = Path::new(p);
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// `file:line` or a symbol name -> path and line range.
fn resolve_target(root: &Path, conn: Option<&Connection>, target: &str) -> Result<Resolved> {
    if let Some((file, line)) = target.rsplit_once(':') {
        if let Ok(line) = line.parse::<u32>() {
            let rel = relative_path(root, file);
            if !root.join(&rel).is_file() {
                bail!("file not found: {rel}");
            }
            // Widen a bare line to its enclosing symbol when the index knows it.
            let range = conn.and_then(|c| {
                c.query_row(
                    "SELECT line_start, line_end FROM symbols
                     WHERE path = ?1 AND line_start <= ?2 AND line_end >= ?2
                     ORDER BY (line_end - line_start) ASC LIMIT 1",
                    params![rel, line],
                    |r| Ok((r.get::<_, u32>(0)?, r.get::<_, u32>(1)?)),
                )
                .ok()
            });
            let (start, end) = range.unwrap_or((line, line));
            return Ok(Resolved {
                path: rel,
                start,
                end,
                other_matches: 0,
            });
        }
    }

    let conn = conn.context("symbol lookup needs the index; run `scout index` first")?;
    let mut stmt = conn.prepare(
        "SELECT path, line_start, line_end FROM symbols WHERE name = ?1 ORDER BY path, line_start",
    )?;
    let rows: Vec<(String, u32, u32)> = stmt
        .query_map(params![target], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let Some((path, start, end)) = rows.first().cloned() else {
        bail!("symbol `{target}` not found in the index (try `scout index`, or pass file:line)");
    };
    Ok(Resolved {
        path,
        start,
        end,
        other_matches: rows.len() - 1,
    })
}

/// Keep the `@@` headers and changed/context lines; drop the file headers.
fn trim_hunk(diff: &str) -> String {
    // File headers only appear before the first `@@` of a file section; after that a line
    // starting `--- ` or `+++ ` is a real removed/added line (e.g. a `-- note` SQL comment).
    let mut in_hunk = false;
    let mut lines: Vec<&str> = Vec::new();
    for l in diff.lines() {
        if l.starts_with("diff --git") {
            in_hunk = false;
            continue;
        }
        if !in_hunk {
            if l.starts_with("@@") {
                in_hunk = true;
            } else {
                continue;
            }
        }
        lines.push(l);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let omitted = lines.len().saturating_sub(MAX_HUNK_LINES);
    lines.truncate(MAX_HUNK_LINES);
    let mut out = lines.join("\n");
    if omitted > 0 {
        out.push_str(&format!("\n... ({omitted} more diff lines)"));
    }
    out
}

fn parse_log(output: &str) -> Vec<HistoryEntry> {
    output
        .split('\x1e')
        .filter(|rec| !rec.trim().is_empty())
        .filter_map(|rec| {
            let (header, diff) = rec.split_once('\n').unwrap_or((rec, ""));
            let mut f = header.split('\x1f');
            Some(HistoryEntry {
                commit: f.next()?.trim().to_string(),
                author: f.next()?.to_string(),
                date: f.next()?.to_string(),
                subject: f.next()?.to_string(),
                hunk: trim_hunk(diff),
            })
        })
        .collect()
}

/// The last `max_commits` commits that changed `target` (a symbol name or `file:line`).
pub fn symbol_history(
    root: &Path,
    conn: Option<&Connection>,
    target: &str,
    max_commits: usize,
) -> Result<HistoryReport> {
    let resolved = resolve_target(root, conn, target)?;

    let output = Command::new("git")
        .current_dir(root)
        .arg("log")
        .arg(format!("-n{}", max_commits.max(1)))
        .arg(format!(
            "-L{},{}:{}",
            resolved.start, resolved.end, resolved.path
        ))
        .arg("--date=short")
        .arg("--format=%x1e%h%x1f%an%x1f%ad%x1f%s")
        .output()
        .context("failed to run git log")?;
    if !output.status.success() {
        bail!(
            "git log -L failed for {}:{}-{}: {}",
            resolved.path,
            resolved.start,
            resolved.end,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    Ok(HistoryReport {
        target: target.to_string(),
        path: resolved.path,
        line_start: resolved.start,
        line_end: resolved.end,
        other_matches: resolved.other_matches,
        entries: parse_log(&String::from_utf8_lossy(&output.stdout)),
    })
}

pub fn format_history_brief(report: &HistoryReport, budget: usize) -> Brief {
    let mut title = format!(
        "History of {} ({}:{}-{})",
        report.target, report.path, report.line_start, report.line_end
    );
    if report.other_matches > 0 {
        title.push_str(&format!(" · +{} other match(es)", report.other_matches));
    }
    let mut sec = Section::new(&title, false);

    if report.entries.is_empty() {
        sec.items
            .push(Item::new("no commits touch this range".to_string(), 5.0));
    }
    let total = report.entries.len() as f32;
    for (i, e) in report.entries.iter().enumerate() {
        let mut text = format!("{} {} {}: {}", e.commit, e.date, e.author, e.subject);
        if !e.hunk.is_empty() {
            text.push('\n');
            text.push_str(&e.hunk);
        }
        // Most recent first, so earlier items score higher and survive the budget.
        sec.items.push(
            Item::new(text, 10.0 + (total - i as f32)).with_source(Provenance::File {
                path: report.path.clone(),
                line: Some(report.line_start),
            }),
        );
    }

    scout_brief::assemble(
        &format!("history {}", report.target),
        vec![sec],
        1000,
        budget,
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_log_splits_records_and_trims_headers() {
        let raw = "\x1eabc1234\x1fAda\x1f2026-10-01\x1ffix bug\n\ndiff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-old\n+new\n\x1edef5678\x1fBob\x1f2026-09-01\x1finitial\n\n@@ -0,0 +1 @@\n+new\n";
        let entries = parse_log(raw);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].commit, "abc1234");
        assert_eq!(entries[0].subject, "fix bug");
        assert_eq!(entries[0].hunk, "@@ -1,2 +1,2 @@\n-old\n+new");
        assert_eq!(entries[1].author, "Bob");
    }

    #[test]
    fn test_trim_hunk_truncates_long_diffs() {
        let diff: String = std::iter::once("@@ -0,0 +1,59 @@\n".to_string())
            .chain((0..59).map(|i| format!("+line {i}\n")))
            .collect();
        let out = trim_hunk(&diff);
        assert!(out.contains("... (36 more diff lines)"), "{out}");
        assert_eq!(out.lines().count(), MAX_HUNK_LINES + 1);
    }

    #[test]
    fn test_trim_hunk_keeps_removed_sql_comment_lines() {
        let diff = "diff --git a/q.sql b/q.sql\n--- a/q.sql\n+++ b/q.sql\n@@ -1,2 +1,1 @@\n--- note\n+++ also\n x\n";
        let out = trim_hunk(diff);
        assert_eq!(out, "@@ -1,2 +1,1 @@\n--- note\n+++ also\n x");
    }

    #[test]
    fn test_unknown_symbol_without_index_is_a_clear_error() {
        let err = resolve_target(Path::new("."), None, "nope").err().unwrap();
        assert!(err.to_string().contains("scout index"), "{err}");
    }
}
