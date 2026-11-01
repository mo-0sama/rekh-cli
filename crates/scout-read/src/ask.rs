//! `scout ask`: answer factual questions from the index and the data engine, with no LLM.
//!
//! Handles definitions, callers, covering tests, symbol history and row counts in data files,
//! in English and Arabic. When the question does not match a pattern with a resolvable subject,
//! it says so and falls back to the closest search results instead of guessing.

use anyhow::Result;
use regex::Regex;
use rusqlite::{params, Connection};
use scout_core::text::normalize_arabic;
use scout_pack::tokens::count;
use scout_store::Store;
use serde::Serialize;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Serialize)]
pub struct Answer {
    /// `definition`, `callers`, `tests`, `history`, `rows`, or `fallback`.
    pub kind: &'static str,
    pub text: String,
    /// 1.0 for an exact index/data lookup, 0.0 for the search fallback.
    pub confidence: f64,
    pub deterministic: bool,
    pub tokens: usize,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Intent {
    Callers,
    Tests,
    Definition,
    History,
    Rows,
}

/// Keyword tables are matched against the lowercased, Arabic-normalized question.
fn detect_intent(q: &str, has_data_file: bool) -> Option<Intent> {
    let has = |words: &[&str]| words.iter().any(|w| q.contains(w));
    if has_data_file
        && has(&[
            "how many",
            "count",
            "number of",
            "كم عدد",
            "كم صف",
            "كم سجل",
            "كم عنصر",
        ])
    {
        return Some(Intent::Rows);
    }
    if has(&[
        "what tests",
        "which tests",
        "tests cover",
        "tests for",
        "covering test",
        "ما الاختبارات",
        "اي اختبارات",
        "الاختبارات التي",
    ]) {
        return Some(Intent::Tests);
    }
    if has(&[
        "who calls",
        "callers of",
        "what calls",
        "who uses",
        "usages of",
        "uses of",
        "where is",
        "من يستدعي",
        "من يستخدم",
        "من ينادي",
        "اين تستخدم",
        "اين تستدعي",
        "اين يستخدم",
    ]) {
        // "where is X used/called" is a callers question; "where is X defined" is a definition one.
        if q.contains("where is")
            && !(q.contains("used") || q.contains("called") || q.contains("referenced"))
        {
            return has(&["defined", "declared", "implemented", "located"])
                .then_some(Intent::Definition);
        }
        return Some(Intent::Callers);
    }
    if has(&[
        "history of",
        "who changed",
        "who modified",
        "when was",
        "git log",
        "تاريخ",
        "من غير",
        "من عدل",
    ]) {
        return Some(Intent::History);
    }
    if has(&[
        "defined",
        "definition",
        "declared",
        "implemented",
        "where is",
        "find the function",
        "locate",
        "اين تعريف",
        "اين تم تعريف",
        "اين يتم تعريف",
        "اين معرف",
        "مكان تعريف",
        "تعريف",
        "اين توجد",
        "اين يوجد",
    ]) {
        return Some(Intent::Definition);
    }
    None
}

fn data_file_in(question: &str, root: &Path) -> Option<std::path::PathBuf> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"[\w./\\-]+\.(?:json|jsonl|ndjson|csv|tsv)\b").expect("data path regex")
    });
    re.find_iter(question)
        .filter_map(|m| crate::resolve_in_root(Path::new(m.as_str()), root).ok())
        .find(|p| p.is_file())
}

fn identifiers(question: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").expect("ident regex"));
    let mut seen = Vec::new();
    for m in re.find_iter(question) {
        let w = m.as_str().to_string();
        if w.len() > 1 && !seen.contains(&w) {
            seen.push(w);
        }
    }
    seen
}

struct SymbolRow {
    path: String,
    kind: String,
    line: u32,
    signature: String,
}

/// The first identifier in the question that names an indexed symbol, with its definitions.
fn resolve_symbol(conn: &Connection, question: &str) -> Option<(String, Vec<SymbolRow>)> {
    for cand in identifiers(question) {
        let mut stmt = conn
            .prepare("SELECT path, kind, line_start, signature FROM symbols WHERE name = ?1 COLLATE NOCASE ORDER BY path, line_start LIMIT 20")
            .ok()?;
        let rows: Vec<SymbolRow> = stmt
            .query_map(params![cand], |r| {
                Ok(SymbolRow {
                    path: r.get(0)?,
                    kind: r.get(1)?,
                    line: r.get::<_, i64>(2)? as u32,
                    signature: r.get(3)?,
                })
            })
            .ok()?
            .filter_map(Result::ok)
            .collect();
        if !rows.is_empty() {
            return Some((cand, rows));
        }
    }
    None
}

fn answer(kind: &'static str, text: String, confidence: f64, deterministic: bool) -> Answer {
    Answer {
        kind,
        tokens: count(&text),
        text,
        confidence,
        deterministic,
    }
}

fn rows_answer(question: &str, file: &Path, root: &Path) -> Result<Answer> {
    let raw = std::fs::read_to_string(file)?;
    let rel = file
        .strip_prefix(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()))
        .unwrap_or(file)
        .display()
        .to_string();
    let parsed = scout_data::parse::parse(&raw)
        .ok_or_else(|| anyhow::anyhow!("{rel} is not structured data"))?;
    let (at, rows) = scout_data::sample::locate(&parsed.value)
        .map(|(a, r)| (Some(a), r.clone()))
        .unwrap_or((None, Vec::new()));
    let total = rows.len();
    let ar = scout_core::text::has_arabic(question);
    let prefix = match &at {
        Some(scout_data::sample::RowsAt::Field(k)) => format!(".{k} | "),
        _ => String::new(),
    };

    static EQ: OnceLock<Regex> = OnceLock::new();
    static IS: OnceLock<Regex> = OnceLock::new();
    let eq = EQ.get_or_init(|| {
        Regex::new(r#"(?i)\b([A-Za-z_][A-Za-z0-9_]*)\s*(?:==|=|:)\s*"?([^\s"?,]+)"?"#)
            .expect("eq regex")
    });
    let is = IS.get_or_init(|| {
        Regex::new(r#"(?i)\bwhere\s+([A-Za-z_][A-Za-z0-9_]*)\s+(?:is|equals)\s+"?([^\s"?,]+)"?"#)
            .expect("is regex")
    });
    let filter = is
        .captures(question)
        .or_else(|| eq.captures(question))
        .map(|c| (c[1].to_string(), c[2].trim_end_matches('.').to_string()));

    let Some((key, value)) = filter else {
        let text = if ar {
            format!("{total} صف في {rel}")
        } else {
            format!("{total} rows in {rel}")
        };
        return Ok(answer("rows", text, 1.0, true));
    };
    // Numbers, booleans and null compare typed; everything else as a string.
    let typed: serde_json::Value =
        serde_json::from_str(&value).unwrap_or_else(|_| serde_json::Value::String(value.clone()));
    let count_with = |lit: &serde_json::Value| -> usize {
        let q = format!("{prefix}map(select(.{key} == {lit})) | length");
        scout_data::query::run(&q, &parsed.value)
            .ok()
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize
    };
    let mut n = count_with(&typed);
    if n == 0 && !typed.is_string() {
        n = count_with(&serde_json::Value::String(value.clone()));
    }
    let text = if ar {
        format!("{n} من {total} صف في {rel} حيث {key} == {value}")
    } else {
        format!("{n} of {total} rows in {rel} where {key} == {value}")
    };
    Ok(answer("rows", text, 1.0, true))
}

/// Arabic frames for the history answer. Commit lines, diffs and names are data and stay as they are.
fn localize_history(md: &str) -> String {
    md.replace("# Brief: history ", "# سجل ")
        .replace("## History of ", "## تاريخ ")
        .replace(" other match(es)", " تطابق آخر")
}

pub fn ask(root: &Path, store: Option<&Store>, question: &str, budget: usize) -> Result<Answer> {
    let q = normalize_arabic(&question.to_lowercase());
    // Fixed answer frames follow the question's language; code, paths and names stay as they are.
    let ar = scout_core::text::has_arabic(question);
    let data_file = data_file_in(question, root);
    let intent = detect_intent(&q, data_file.is_some());

    if let (Some(Intent::Rows), Some(file)) = (intent, &data_file) {
        return rows_answer(question, file, root);
    }

    if let (Some(intent), Some(store)) = (intent, store) {
        let conn = store.conn();
        if let Some((name, defs)) = resolve_symbol(conn, question) {
            match intent {
                Intent::Definition => {
                    let lines: Vec<String> = defs
                        .iter()
                        .map(|d| {
                            format!(
                                "{}:{} {} ({}) {}",
                                d.path, d.line, name, d.kind, d.signature
                            )
                        })
                        .collect();
                    return Ok(answer("definition", lines.join("\n"), 1.0, true));
                }
                Intent::Callers | Intent::Tests => {
                    // Name-based references across all files, including the defining file
                    // (the impact analysis alone only reports callers in other files).
                    let def_lines: Vec<(String, u32)> =
                        defs.iter().map(|d| (d.path.clone(), d.line)).collect();
                    let mut stmt = conn.prepare(
                        "SELECT path, line FROM refs WHERE name = ?1 COLLATE NOCASE ORDER BY path, line",
                    )?;
                    let refs: Vec<(String, u32)> = stmt
                        .query_map(params![name], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32))
                        })?
                        .filter_map(Result::ok)
                        .filter(|r| !def_lines.contains(r))
                        .collect();
                    let is_test_path = |p: &str| {
                        let p = format!("/{p}");
                        p.contains("/tests/")
                            || p.contains("/test/")
                            || p.contains("/__tests__/")
                            || p.contains("_test.")
                            || p.contains(".test.")
                            || p.contains(".spec.")
                    };
                    let report = scout_code::impact::analyze_impact(conn, &name, 2, 0.05)?;
                    if intent == Intent::Tests {
                        let mut files: Vec<String> = refs
                            .iter()
                            .filter(|r| is_test_path(&r.0))
                            .map(|r| r.0.clone())
                            .collect();
                        files.extend(report.affected_tests.iter().cloned());
                        files.sort();
                        files.dedup();
                        let text = match (files.is_empty(), ar) {
                            (true, true) => {
                                format!("لا يوجد ملف اختبار يشير إلى {name} (بحسب الاسم)")
                            }
                            (true, false) => {
                                format!("no test file references {name} (name-based)")
                            }
                            (false, true) => format!(
                                "{} ملف اختبار يشير إلى {name}:\n{}",
                                files.len(),
                                files.join("\n")
                            ),
                            (false, false) => format!(
                                "{} test file(s) reference {name}:\n{}",
                                files.len(),
                                files.join("\n")
                            ),
                        };
                        return Ok(answer("tests", text, 0.85, true));
                    }
                    let files: std::collections::BTreeSet<&str> =
                        refs.iter().map(|r| r.0.as_str()).collect();
                    let head = if ar {
                        format!(
                            "{name}: {} مرجع في {} ملف (بحسب الاسم)؛ نطاق التأثير: {}",
                            refs.len(),
                            files.len(),
                            report.blast_radius_grade
                        )
                    } else {
                        format!(
                            "{name}: {} references in {} file(s) (name-based); {} blast radius",
                            refs.len(),
                            files.len(),
                            report.blast_radius_grade
                        )
                    };
                    let mut lines = vec![head];
                    lines.extend(refs.iter().take(20).map(|(p, l)| format!("  {p}:{l}")));
                    if refs.len() > 20 {
                        let more = refs.len() - 20;
                        lines.push(if ar {
                            format!("  … و{more} أخرى")
                        } else {
                            format!("  … +{more} more")
                        });
                    }
                    return Ok(answer("callers", lines.join("\n"), 0.85, true));
                }
                Intent::History => {
                    let report = scout_code::symbol_history(root, Some(conn), &name, 8)?;
                    let brief = scout_brief::format_history_brief(&report, budget);
                    let md = scout_brief::render_markdown(&brief);
                    let md = if ar { localize_history(&md) } else { md };
                    return Ok(answer("history", md, 1.0, true));
                }
                Intent::Rows => {}
            }
        }
    }

    // No deterministic answer: say so and give the closest code instead of guessing.
    let res = scout_search::search_scoped(root, question, 6, budget, false, None)?;
    let mut text = String::from(if ar {
        "لا يمكن الإجابة من الفهرس وحده؛ أقرب النتائج:\n"
    } else {
        "not answerable from the index alone; closest matches:\n"
    });
    for item in res.items.iter().take(6) {
        text.push_str(&item.text);
        text.push('\n');
    }
    Ok(answer("fallback", text.trim_end().to_string(), 0.0, false))
}

#[cfg(test)]
mod tests {
    use super::localize_history;

    #[test]
    fn history_frames_are_arabic_but_commits_are_untouched() {
        let md = "# Brief: history foo
> scout · 5 tokens

## History of foo (a.rs:1-2) · +2 other match(es)
abc123 2026-01-01 T: History of the world
";
        let out = localize_history(md);
        assert!(
            out.contains("# سجل foo") && out.contains("## تاريخ foo"),
            "{out}"
        );
        assert!(out.contains("+2 تطابق آخر"), "{out}");
        // A commit subject that happens to contain the English frame is not at a heading start.
        assert!(out.contains("T: History of the world"), "{out}");
    }
}
