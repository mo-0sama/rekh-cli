use super::*;

// =========================================================================
// Channel 2: Auto-Import Resolution via `rekh-index`
// =========================================================================

pub fn harvest_channel_2_imports(
    diagnostics: &[CompilerDiagnosticItem],
    conn: &Connection,
    root: &Path,
) -> Result<Vec<AppliedFix>> {
    let mut fixes = Vec::new();
    let mut already_injected: HashSet<(PathBuf, String)> = HashSet::new();

    for diag in diagnostics {
        let Some(ref code) = diag.code else {
            continue;
        };
        let is_missing_import = match code.as_str() {
            "E0412" | "E0425" | "E0433" => true, // Rust
            "TS2304" | "TS2552" => true,         // TypeScript
            "CS0246" | "CS0103" => true,         // C#
            "F821" => true,                      // Python
            _ => false,
        };
        if !is_missing_import {
            continue;
        }

        let Some(symbol) = extract_unresolved_symbol(&diag.message) else {
            continue;
        };

        if already_injected.contains(&(diag.file.clone(), symbol.clone())) {
            continue;
        }

        // Query candidate exports from SQLite symbols table
        let mut stmt = conn.prepare(
            "SELECT path, name, kind, line_start, line_end, signature, parent 
             FROM symbols 
             WHERE name = ?1 
             ORDER BY (path NOT LIKE '%test%') DESC, (path NOT LIKE '%fixture%') DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![symbol], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;

        let candidates: Vec<(String, String, String)> = rows.flatten().collect();
        if candidates.is_empty() {
            continue;
        }

        // Disambiguation rule: pick single unique candidate or filter by directory proximity
        let chosen_path = if candidates.len() == 1 {
            &candidates[0].0
        } else {
            // Disambiguate by inbound-reference count: the leader must have at least
            // twice the references of the runner-up, otherwise the import is ambiguous.
            let mut counts: Vec<(usize, &String)> = candidates
                .iter()
                .map(|(cand_path, cand_name, _)| {
                    let cnt: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM refs WHERE path = ?1 AND name = ?2",
                            rusqlite::params![cand_path, cand_name],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    (cnt as usize, cand_path)
                })
                .collect();
            counts.sort_by_key(|c| std::cmp::Reverse(c.0));
            let (top_cnt, top_path) = counts[0];
            let second_cnt = counts.get(1).map(|c| c.0).unwrap_or(0);
            if top_cnt == 0 || top_cnt < 2 * second_cnt {
                // Ambiguous: skip to prevent incorrect speculative imports
                continue;
            }
            top_path
        };

        let target_content = fs::read_to_string(&diag.file).unwrap_or_default();
        let (insert_offset, import_stmt) =
            synthesize_import_statement(&diag.file, &target_content, &symbol, chosen_path, root);

        // Avoid duplicate imports
        if target_content.contains(import_stmt.trim()) {
            continue;
        }

        already_injected.insert((diag.file.clone(), symbol.clone()));

        fixes.push(AppliedFix {
            file: diag.file.clone(),
            start_byte: insert_offset,
            end_byte: insert_offset,
            replacement: import_stmt.clone(),
            strategy: HealStrategy::AutoImportInjection {
                symbol,
                import_stmt,
            },
            diagnostic_code: Some(code.clone()),
            description: Some(format!("Auto-imported from {chosen_path}")),
        });
    }

    Ok(fixes)
}

pub fn extract_unresolved_symbol(msg: &str) -> Option<String> {
    static RE_RUST_TYPE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_RUST_VAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_TS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_CS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_FALLBACK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let re_type = RE_RUST_TYPE.get_or_init(|| {
        regex::Regex::new(r"cannot find type `([^`]+)`").expect("valid regex literal")
    });
    let re_val = RE_RUST_VAL.get_or_init(|| {
        regex::Regex::new(r"cannot find value `([^`]+)`").expect("valid regex literal")
    });
    let re_ts = RE_TS.get_or_init(|| {
        regex::Regex::new(r"Cannot find name '([^']+)'").expect("valid regex literal")
    });
    let re_cs = RE_CS.get_or_init(|| {
        regex::Regex::new(r"(?:type or namespace name|name) '([^']+)'")
            .expect("valid regex literal")
    });
    let re_fb = RE_FALLBACK
        .get_or_init(|| regex::Regex::new(r"`([^`]+)`|'([^']+)'").expect("valid regex literal"));

    if let Some(c) = re_type.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_val.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_ts.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_cs.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_fb.captures(msg) {
        if let Some(m) = c.get(1).or_else(|| c.get(2)) {
            return Some(m.as_str().to_string());
        }
    }
    None
}

pub fn synthesize_import_statement(
    target_file: &Path,
    target_content: &str,
    symbol: &str,
    source_rel_path: &str,
    _root: &Path,
) -> (usize, String) {
    let is_rust = target_file.extension().and_then(|e| e.to_str()) == Some("rs");
    let is_ts = target_file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e == "ts" || e == "tsx" || e == "js" || e == "jsx");

    if is_rust {
        // Module path synthesis: src/models/user.rs -> crate::models::user::Symbol
        let mod_path = source_rel_path
            .trim_start_matches("src/")
            .trim_end_matches(".rs")
            .replace('/', "::");
        let import_stmt = if mod_path.is_empty() || mod_path == "lib" || mod_path == "main" {
            format!("use crate::{symbol};\n")
        } else {
            format!("use crate::{mod_path}::{symbol};\n")
        };

        // Find insertion point: after last existing `use ...;` line
        let mut insert_offset = 0;
        let mut found_use = false;
        let mut byte_offset = 0;
        for line in target_content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("use ") && trimmed.ends_with(';') {
                insert_offset = byte_offset + line.len() + 1;
                found_use = true;
            }
            byte_offset += line.len() + 1;
        }

        // If no use statements found, insert after module doc comments/inner attributes
        if !found_use {
            byte_offset = 0;
            for line in target_content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("//!") || trimmed.starts_with("#![") {
                    byte_offset += line.len() + 1;
                    insert_offset = byte_offset;
                } else if !trimmed.is_empty() {
                    break;
                }
            }
        }

        (insert_offset.min(target_content.len()), import_stmt)
    } else if is_ts {
        let import_stmt = format!("import {{ {symbol} }} from './{source_rel_path}';\n");
        let mut insert_offset = 0;
        let mut byte_offset = 0;
        for line in target_content.lines() {
            let trimmed = line.trim();
            if (trimmed.starts_with("import ") || trimmed.starts_with("import {"))
                && (trimmed.ends_with(';') || trimmed.ends_with('\'') || trimmed.ends_with('"'))
            {
                insert_offset = byte_offset + line.len() + 1;
            }
            byte_offset += line.len() + 1;
        }
        (insert_offset.min(target_content.len()), import_stmt)
    } else {
        (0, format!("// import {symbol} from {source_rel_path}\n"))
    }
}
