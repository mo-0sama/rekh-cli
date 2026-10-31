use anyhow::{Context, Result};
use rusqlite::Connection;
use scout_core::{Brief, Item, Lang, Provenance, Section};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SymbolDiffItem {
    pub name: String,
    pub kind: String,
    pub path: String,
    pub line: u32,
    pub signature: String,
    pub callers: usize,
    /// Modified symbols only: the declaration line changed, not just the body.
    #[serde(default)]
    pub sig_changed: bool,
}

/// A symbol deleted in one place and re-added elsewhere with an identical body.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MovedSymbol {
    pub name: String,
    pub from_path: String,
    pub to_path: String,
    /// Set when the symbol was renamed as well as moved.
    pub renamed_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffSummary {
    pub rev: String,
    pub files_changed: usize,
    pub added: Vec<SymbolDiffItem>,
    pub removed: Vec<SymbolDiffItem>,
    pub modified: Vec<SymbolDiffItem>,
    #[serde(default)]
    pub moved: Vec<MovedSymbol>,
    /// Code files whose token stream is unchanged: whitespace and layout edits only.
    #[serde(default)]
    pub format_only_files: Vec<String>,
}

pub fn compute_symbol_diff(
    root: &Path,
    rev: Option<&str>,
    conn: Option<&Connection>,
) -> Result<DiffSummary> {
    compute_symbol_diff_with(root, rev, conn, &|_| false)
}

/// Like [`compute_symbol_diff`], leaving out files for which `skip(path)` is true
/// (generated, vendored, lockfiles).
pub fn compute_symbol_diff_with(
    root: &Path,
    rev: Option<&str>,
    conn: Option<&Connection>,
    skip: &dyn Fn(&str) -> bool,
) -> Result<DiffSummary> {
    let rev_str = rev.unwrap_or("HEAD");
    if rev_str.starts_with('-') {
        anyhow::bail!("invalid revision: {rev_str}");
    }

    // 1. Run git diff
    let output = Command::new("git")
        .arg("diff")
        .arg("--no-renames")
        .arg(rev_str)
        .arg("--")
        .current_dir(root)
        .output()
        .with_context(|| format!("Failed to run git diff {rev_str} in {}", root.display()))?;

    if !output.status.success() {
        anyhow::bail!(
            "git diff {} failed: {}",
            rev_str,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let diff_text = String::from_utf8_lossy(&output.stdout);
    let file_changes = scout_shell::regression::parse_git_diff_text(&diff_text);

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();
    let mut format_only_files = Vec::new();
    // Normalized body hash per added/removed item, to pair up moves afterwards.
    let mut added_hashes: Vec<u64> = Vec::new();
    let mut removed_hashes: Vec<u64> = Vec::new();

    for change in &file_changes {
        let lang = Lang::from_path(Path::new(&change.file));
        if lang == Lang::Other || skip(&change.file) {
            continue;
        }

        // Get old content at rev
        let show_out = Command::new("git")
            .arg("show")
            .arg(format!("{}:{}", rev_str, change.file))
            .current_dir(root)
            .output();

        let old_content = match show_out {
            Ok(ref out) if out.status.success() => String::from_utf8_lossy(&out.stdout).to_string(),
            _ => String::new(),
        };

        // Get new content from working tree
        let new_path = root.join(&change.file);
        let new_content = if new_path.exists() {
            std::fs::read_to_string(&new_path).unwrap_or_default()
        } else {
            String::new()
        };

        if !old_content.is_empty() && !new_content.is_empty() {
            if let (Some(a), Some(b)) = (
                crate::tokens::leaf_tokens(&old_content, lang),
                crate::tokens::leaf_tokens(&new_content, lang),
            ) {
                if a == b {
                    format_only_files.push(change.file.clone());
                    continue;
                }
            }
        }

        let syms_old = if !old_content.is_empty() {
            crate::symbols::extract_symbols(&change.file, &old_content, lang)
                .map(|a| a.symbols)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let syms_new = if !new_content.is_empty() {
            crate::symbols::extract_symbols(&change.file, &new_content, lang)
                .map(|a| a.symbols)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // Key by (name, nth occurrence) so same-named methods in different types don't collapse.
        let old_keyed = keyed_symbols(&syms_old);
        let new_keyed = keyed_symbols(&syms_new);
        let old_map: HashMap<&(String, usize), &crate::symbols::Symbol> =
            old_keyed.iter().map(|(k, s)| (k, *s)).collect();
        let new_map: HashMap<&(String, usize), &crate::symbols::Symbol> =
            new_keyed.iter().map(|(k, s)| (k, *s)).collect();

        let old_lines: Vec<&str> = old_content.lines().collect();
        let new_lines: Vec<&str> = new_content.lines().collect();

        // 2. Identify Added and Modified
        for (key, new_sym) in &new_keyed {
            if let Some(old_sym) = old_map.get(key) {
                let old_body = get_symbol_text(&old_lines, old_sym.line_start, old_sym.line_end);
                let new_body = get_symbol_text(&new_lines, new_sym.line_start, new_sym.line_end);

                if old_body != new_body {
                    let callers = get_caller_count(conn, &new_sym.name);
                    modified.push(SymbolDiffItem {
                        name: new_sym.name.clone(),
                        kind: new_sym.kind.clone(),
                        path: change.file.clone(),
                        line: new_sym.line_start,
                        signature: new_sym.signature.clone(),
                        callers,
                        sig_changed: old_sym.signature != new_sym.signature,
                    });
                }
            } else {
                // New symbol not in old map -> Added
                let callers = get_caller_count(conn, &new_sym.name);
                added_hashes.push(body_hash(&get_symbol_text(
                    &new_lines,
                    new_sym.line_start,
                    new_sym.line_end,
                )));
                added.push(SymbolDiffItem {
                    name: new_sym.name.clone(),
                    kind: new_sym.kind.clone(),
                    path: change.file.clone(),
                    line: new_sym.line_start,
                    signature: new_sym.signature.clone(),
                    callers,
                    sig_changed: false,
                });
            }
        }

        // 3. Identify Removed
        for (key, old_sym) in &old_keyed {
            if !new_map.contains_key(key) {
                let callers = get_caller_count(conn, &old_sym.name);
                removed_hashes.push(body_hash(&get_symbol_text(
                    &old_lines,
                    old_sym.line_start,
                    old_sym.line_end,
                )));
                removed.push(SymbolDiffItem {
                    name: old_sym.name.clone(),
                    kind: old_sym.kind.clone(),
                    path: change.file.clone(),
                    line: old_sym.line_start,
                    signature: old_sym.signature.clone(),
                    callers,
                    sig_changed: false,
                });
            }
        }
    }

    // Pair removed and added symbols with identical (non-trivial) bodies: those were moved.
    let mut moved = Vec::new();
    let mut taken = vec![false; added.len()];
    let mut moved_removed = vec![false; removed.len()];
    for (ri, rh) in removed_hashes.iter().enumerate() {
        if *rh == 0 {
            continue;
        }
        if let Some(ai) = (0..added.len()).find(|&ai| !taken[ai] && added_hashes[ai] == *rh) {
            taken[ai] = true;
            moved_removed[ri] = true;
            moved.push(MovedSymbol {
                name: added[ai].name.clone(),
                from_path: removed[ri].path.clone(),
                to_path: added[ai].path.clone(),
                renamed_from: (removed[ri].name != added[ai].name)
                    .then(|| removed[ri].name.clone()),
            });
        }
    }
    let mut i = 0;
    added.retain(|_| {
        i += 1;
        !taken[i - 1]
    });
    let mut i = 0;
    removed.retain(|_| {
        i += 1;
        !moved_removed[i - 1]
    });

    Ok(DiffSummary {
        rev: rev_str.to_string(),
        files_changed: file_changes.len(),
        added,
        removed,
        modified,
        moved,
        format_only_files,
    })
}

/// Hash of a symbol body with all whitespace removed; 0 for bodies too small to be a real move.
fn body_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 40 || text.lines().count() < 3 {
        return 0;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    compact.hash(&mut h);
    h.finish()
}

fn keyed_symbols(
    syms: &[crate::symbols::Symbol],
) -> Vec<((String, usize), &crate::symbols::Symbol)> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    syms.iter()
        .map(|s| {
            let n = seen.entry(s.name.as_str()).or_insert(0);
            *n += 1;
            ((s.name.clone(), *n), s)
        })
        .collect()
}

fn get_symbol_text(lines: &[&str], line_start: u32, line_end: u32) -> String {
    if line_start == 0 || line_start > line_end {
        return String::new();
    }
    let start_idx = (line_start - 1) as usize;
    let end_idx = line_end as usize;
    if start_idx < lines.len() {
        let actual_end = end_idx.min(lines.len());
        lines[start_idx..actual_end].join("\n")
    } else {
        String::new()
    }
}

fn get_caller_count(conn: Option<&Connection>, sym_name: &str) -> usize {
    if let Some(c) = conn {
        if let Ok(report) = crate::impact::analyze_impact(c, sym_name, 2, 0.05) {
            return report.direct_callers_count;
        }
    }
    0
}

pub fn format_diff_brief(summary: &DiffSummary, budget: usize) -> Brief {
    let mut sections = Vec::new();

    if !summary.added.is_empty() {
        let mut sec = Section::new("Added symbols", false);
        for item in &summary.added {
            let callers_str = if item.callers == 1 {
                "1 caller".to_string()
            } else {
                format!("{} callers", item.callers)
            };
            let text = format!(
                "{}:{} {} ({}) · {}",
                item.path, item.line, item.name, item.kind, callers_str
            );
            sec.items
                .push(Item::new(text, 9.0).with_source(Provenance::File {
                    path: item.path.clone(),
                    line: Some(item.line),
                }));
        }
        sections.push(sec);
    }

    if !summary.removed.is_empty() {
        let mut sec = Section::new("Removed symbols", false);
        for item in &summary.removed {
            let callers_str = if item.callers == 1 {
                "1 caller".to_string()
            } else {
                format!("{} callers", item.callers)
            };
            let text = format!(
                "{}:{} {} ({}) · {}",
                item.path, item.line, item.name, item.kind, callers_str
            );
            sec.items
                .push(Item::new(text, 8.5).with_source(Provenance::File {
                    path: item.path.clone(),
                    line: Some(item.line),
                }));
        }
        sections.push(sec);
    }

    if !summary.modified.is_empty() {
        let mut sec = Section::new("Modified symbols", false);
        for item in &summary.modified {
            let callers_str = if item.callers == 1 {
                "1 caller".to_string()
            } else {
                format!("{} callers", item.callers)
            };
            let text = format!(
                "{}:{} {} ({}) · {}",
                item.path, item.line, item.name, item.kind, callers_str
            );
            sec.items
                .push(Item::new(text, 8.0).with_source(Provenance::File {
                    path: item.path.clone(),
                    line: Some(item.line),
                }));
        }
        sections.push(sec);
    }

    if !summary.moved.is_empty() {
        let mut sec = Section::new("Moved symbols", false);
        for m in &summary.moved {
            let name = match &m.renamed_from {
                Some(old) => format!("{old} -> {}", m.name),
                None => m.name.clone(),
            };
            sec.items.push(Item::new(
                format!("{name}: {} -> {}", m.from_path, m.to_path),
                7.5,
            ));
        }
        sections.push(sec);
    }

    if !summary.format_only_files.is_empty() {
        let mut sec = Section::new("Formatting only", false);
        sec.items.push(Item::new(
            format!(
                "{} file(s): {}",
                summary.format_only_files.len(),
                summary.format_only_files.join(", ")
            ),
            4.0,
        ));
        sections.push(sec);
    }

    if sections.is_empty() {
        let mut sec = Section::new("Diff summary", true);
        sec.items.push(Item::new(
            format!(
                "{} file(s) changed · no symbol changes detected",
                summary.files_changed
            ),
            5.0,
        ));
        sections.push(sec);
    }

    let task_title = format!("diff {}", summary.rev);
    scout_brief::assemble(&task_title, sections, 1000, budget, 0)
}

/// Produce a symbol-level delta between `old_content` and `new_content` for a code file.
///
/// Only returns a delta string when the changed portion is **≤ 25 %** of the full new content's
/// token count (i.e. the delta is meaningfully smaller than re-reading the whole file).
/// Returns `None` if the file language is unsupported, parsing fails, or the delta exceeds the
/// threshold.
pub fn diff_content_by_symbols(
    old_content: &str,
    new_content: &str,
    lang: scout_core::Lang,
    file: &str,
    prev_turn: usize,
) -> Option<String> {
    use crate::symbols::extract_symbols;
    use scout_pack::tokens::count;

    let old_syms = extract_symbols(file, old_content, lang).ok()?;
    let new_syms = extract_symbols(file, new_content, lang).ok()?;

    if old_syms.symbols.is_empty() && new_syms.symbols.is_empty() {
        return None;
    }

    let old_lines: Vec<&str> = old_content.lines().collect();
    let new_lines: Vec<&str> = new_content.lines().collect();

    // Build a map from symbol name → body text for old and new.
    let body_of = |lines: &[&str], start: u32, end: u32| -> String {
        let s = (start as usize).saturating_sub(1);
        let e = (end as usize).min(lines.len());
        lines[s..e].join("\n")
    };

    let old_map: std::collections::HashMap<String, String> = old_syms
        .symbols
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                body_of(&old_lines, s.line_start, s.line_end),
            )
        })
        .collect();

    let new_map: std::collections::HashMap<String, String> = new_syms
        .symbols
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                body_of(&new_lines, s.line_start, s.line_end),
            )
        })
        .collect();

    let mut parts: Vec<String> = Vec::new();
    let mut unchanged_count = 0usize;

    // Added or modified symbols.
    for sym in &new_syms.symbols {
        let new_body = new_map.get(&sym.name).map(|s| s.as_str()).unwrap_or("");
        match old_map.get(&sym.name) {
            None => {
                parts.push(format!(
                    "+ {} {} ({}:{})\n{}",
                    sym.kind, sym.name, file, sym.line_start, new_body
                ));
            }
            Some(old_body) if old_body != new_body => {
                parts.push(format!(
                    "~ {} {} ({}:{})\n{}",
                    sym.kind, sym.name, file, sym.line_start, new_body
                ));
            }
            Some(_) => {
                unchanged_count += 1;
            }
        }
    }

    // Removed symbols.
    for name in old_map.keys() {
        if !new_map.contains_key(name) {
            parts.push(format!("- {name} (removed)"));
        }
    }

    if parts.is_empty() {
        return None;
    }

    let header = format!("changed since turn {prev_turn}:");
    let unchanged_summary = if unchanged_count > 0 {
        format!(
            "\n({unchanged_count} unchanged symbol{} omitted)",
            if unchanged_count == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };
    let delta = format!("{header}\n{}{unchanged_summary}", parts.join("\n\n"));
    let full_tokens = count(new_content);
    let delta_tokens = count(&delta);

    // Only return delta if it costs <25% of re-reading the whole file.
    if full_tokens == 0 || delta_tokens * 4 >= full_tokens {
        return None;
    }

    Some(delta)
}
