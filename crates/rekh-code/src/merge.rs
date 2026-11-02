use crate::{extract_symbols, get_language};
use anyhow::{bail, Result};
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use tree_sitter::Parser;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeReport {
    pub file_path: String,
    pub conflicts_found: usize,
    pub conflicts_resolved: usize,
    pub conflicts_remaining: usize,
    pub success: bool,
}

fn count_brace_imbalance(s: &str) -> i32 {
    let mut balance = 0;
    for c in s.chars() {
        if c == '{' {
            balance += 1;
        } else if c == '}' {
            balance -= 1;
        }
    }
    balance
}

/// Check if two conflicting code chunks represent non-overlapping symbol-level additions.
pub fn can_ast_merge(ours: &str, theirs: &str, lang: Lang) -> bool {
    let ours_trimmed = ours.trim();
    let theirs_trimmed = theirs.trim();

    if ours_trimmed.is_empty() || theirs_trimmed.is_empty() {
        return false;
    }

    let language = match get_language(lang) {
        Some(l) => l,
        None => return false,
    };

    // If git's diff algorithm merged the trailing closing brace into common suffix,
    // balance braces for AST parsing.
    let ours_imb = count_brace_imbalance(ours_trimmed);
    let ours_complete = if ours_imb > 0 {
        format!("{}\n{}", ours_trimmed, "}".repeat(ours_imb as usize))
    } else {
        ours_trimmed.to_string()
    };

    let theirs_imb = count_brace_imbalance(theirs_trimmed);
    let theirs_complete = if theirs_imb > 0 {
        format!("{}\n{}", theirs_trimmed, "}".repeat(theirs_imb as usize))
    } else {
        theirs_trimmed.to_string()
    };

    // 1. Verify syntax integrity: neither side should be a malformed fragment
    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return false;
    }

    let tree_ours = match parser.parse(&ours_complete, None) {
        Some(t) => t,
        None => return false,
    };
    let tree_theirs = match parser.parse(&theirs_complete, None) {
        Some(t) => t,
        None => return false,
    };

    // If either side has syntax errors at root level, reject AST merge
    if tree_ours.root_node().has_error() || tree_theirs.root_node().has_error() {
        return false;
    }

    // 2. Extract defined symbols from both chunks
    let syms_ours = match extract_symbols("ours", &ours_complete, lang) {
        Ok(a) => a.symbols,
        Err(_) => return false,
    };
    let syms_theirs = match extract_symbols("theirs", &theirs_complete, lang) {
        Ok(a) => a.symbols,
        Err(_) => return false,
    };

    // Both sides must declare at least one symbol (e.g. function, class, struct, enum)
    if syms_ours.is_empty() || syms_theirs.is_empty() {
        return false;
    }

    // 3. Check for symbol overlap
    let names_ours: HashSet<&str> = syms_ours.iter().map(|s| s.name.as_str()).collect();
    let names_theirs: HashSet<&str> = syms_theirs.iter().map(|s| s.name.as_str()).collect();

    // Must be completely disjoint: neither branch defines or modifies the same symbol
    if !names_ours.is_disjoint(&names_theirs) {
        return false;
    }

    true
}

/// Resolve conflict markers in text using AST symbol analysis.
/// Returns (merged_text, resolved_count, remaining_count).
pub fn resolve_conflicts_in_text(content: &str, lang: Lang) -> (String, usize, usize) {
    let lines: Vec<&str> = content.lines().collect();
    let mut output_lines: Vec<String> = Vec::new();

    let mut resolved_count = 0usize;
    let mut remaining_count = 0usize;

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("<<<<<<<") {
            let marker_start_line = line;
            let mut ours_lines = Vec::new();
            let mut base_lines = Vec::new();
            let mut theirs_lines = Vec::new();

            let mut has_base = false;
            let mut found_sep = false;
            let mut found_end = false;
            let mut marker_base_line = "";
            let mut marker_sep_line = "";
            let mut marker_end_line = "";

            i += 1;
            while i < lines.len() {
                let current = lines[i];
                if current.starts_with("|||||||") {
                    has_base = true;
                    marker_base_line = current;
                    i += 1;
                    while i < lines.len() {
                        let b_curr = lines[i];
                        if b_curr.starts_with("=======") {
                            found_sep = true;
                            marker_sep_line = b_curr;
                            break;
                        }
                        base_lines.push(b_curr);
                        i += 1;
                    }
                } else if current.starts_with("=======") {
                    found_sep = true;
                    marker_sep_line = current;
                    i += 1;
                    while i < lines.len() {
                        let t_curr = lines[i];
                        if t_curr.starts_with(">>>>>>>") {
                            found_end = true;
                            marker_end_line = t_curr;
                            break;
                        }
                        theirs_lines.push(t_curr);
                        i += 1;
                    }
                    break;
                } else {
                    ours_lines.push(current);
                }
                i += 1;
            }

            if found_sep && found_end {
                let ours_text = ours_lines.join("\n");
                let theirs_text = theirs_lines.join("\n");

                if can_ast_merge(&ours_text, &theirs_text, lang) {
                    // Clean merge of disjoint symbol additions
                    let ours_imb = count_brace_imbalance(&ours_text);
                    for l in ours_lines {
                        output_lines.push(l.to_string());
                    }
                    if ours_imb > 0 {
                        output_lines.push("}".to_string());
                    }
                    output_lines.push(String::new());
                    for l in theirs_lines {
                        output_lines.push(l.to_string());
                    }
                    resolved_count += 1;
                } else {
                    // Real conflict or non-symbol clash: preserve conflict markers
                    output_lines.push(marker_start_line.to_string());
                    for l in ours_lines {
                        output_lines.push(l.to_string());
                    }
                    if has_base {
                        output_lines.push(marker_base_line.to_string());
                        for l in base_lines {
                            output_lines.push(l.to_string());
                        }
                    }
                    output_lines.push(marker_sep_line.to_string());
                    for l in theirs_lines {
                        output_lines.push(l.to_string());
                    }
                    output_lines.push(marker_end_line.to_string());
                    remaining_count += 1;
                }
            } else {
                // Malformed conflict marker; keep original line
                output_lines.push(marker_start_line.to_string());
            }
        } else {
            output_lines.push(line.to_string());
        }
        i += 1;
    }

    let mut result = output_lines.join("\n");
    if content.ends_with('\n') && !result.ends_with('\n') {
        result.push('\n');
    }

    (result, resolved_count, remaining_count)
}

/// Resolve merge conflict markers in a specific file on disk.
pub fn merge_conflicted_file(file_path: &Path) -> Result<MergeReport> {
    if !file_path.exists() {
        bail!("file not found: {}", file_path.display());
    }

    let content = fs::read_to_string(file_path)?;
    let lang = Lang::from_path(file_path);

    let (merged_text, resolved, remaining) = resolve_conflicts_in_text(&content, lang);
    let total_conflicts = resolved + remaining;

    if resolved > 0 {
        fs::write(file_path, merged_text)?;
    }

    Ok(MergeReport {
        file_path: file_path.to_string_lossy().to_string(),
        conflicts_found: total_conflicts,
        conflicts_resolved: resolved,
        conflicts_remaining: remaining,
        success: remaining == 0,
    })
}

/// Perform a 3-way AST merge using base, ours, and theirs files.
pub fn merge_3way_files(
    base: &Path,
    ours: &Path,
    theirs: &Path,
    output: Option<&Path>,
) -> Result<MergeReport> {
    if !base.exists() {
        bail!("base file not found: {}", base.display());
    }
    if !ours.exists() {
        bail!("ours file not found: {}", ours.display());
    }
    if !theirs.exists() {
        bail!("theirs file not found: {}", theirs.display());
    }

    let lang = Lang::from_path(ours);

    // Run standard git merge-file to produce the baseline conflict markers
    let merge_output = Command::new("git")
        .args([
            "merge-file",
            "-p",
            &ours.to_string_lossy(),
            &base.to_string_lossy(),
            &theirs.to_string_lossy(),
        ])
        .output();

    let initial_merged_text = match merge_output {
        Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
        Err(_) => {
            // Fallback: concatenate ours and theirs if git command unavailable
            let ours_content = fs::read_to_string(ours)?;
            let theirs_content = fs::read_to_string(theirs)?;
            format!(
                "<<<<<<< ours\n{}=======\n{}>>>>>>> theirs\n",
                ours_content, theirs_content
            )
        }
    };

    // Apply AST symbol-level conflict resolution
    let (final_text, resolved, remaining) = resolve_conflicts_in_text(&initial_merged_text, lang);
    let total_conflicts = resolved + remaining;

    let target_out = output.unwrap_or(ours);
    fs::write(target_out, final_text)?;

    Ok(MergeReport {
        file_path: target_out.to_string_lossy().to_string(),
        conflicts_found: total_conflicts,
        conflicts_resolved: resolved,
        conflicts_remaining: remaining,
        success: remaining == 0,
    })
}

/// Perform a 3-way AST merge between two git branches or revisions for a file.
pub fn merge_branches(
    file_rel_path: &Path,
    ours_ref: &str,
    theirs_ref: &str,
    output: Option<&Path>,
    root: &Path,
) -> Result<MergeReport> {
    let rel_str = file_rel_path.to_string_lossy();

    // 1. Find common ancestor revision using git merge-base
    let mb_output = Command::new("git")
        .args(["merge-base", ours_ref, theirs_ref])
        .current_dir(root)
        .output();
    let base_ref = match mb_output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        _ => ours_ref.to_string(),
    };

    // 2. Extract content from base, ours, and theirs revisions
    let get_content = |revision: &str| -> Result<String> {
        let spec = format!("{}:{}", revision, rel_str);
        let out = Command::new("git")
            .args(["show", &spec])
            .current_dir(root)
            .output()?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).to_string())
        } else {
            Ok(String::new())
        }
    };

    let base_content = get_content(&base_ref)?;
    let ours_content = get_content(ours_ref)?;
    let theirs_content = get_content(theirs_ref)?;

    // 3. Write to temporary files for merge_3way_files
    let tmp_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp_base = std::env::temp_dir().join(format!("scout_merge_base_{}.tmp", tmp_id));
    let tmp_ours = std::env::temp_dir().join(format!("scout_merge_ours_{}.tmp", tmp_id));
    let tmp_theirs = std::env::temp_dir().join(format!("scout_merge_theirs_{}.tmp", tmp_id));

    fs::write(&tmp_base, &base_content)?;
    fs::write(&tmp_ours, &ours_content)?;
    fs::write(&tmp_theirs, &theirs_content)?;

    let target_out = output.unwrap_or(file_rel_path);
    let full_out = if target_out.is_absolute() {
        target_out.to_path_buf()
    } else {
        root.join(target_out)
    };

    let lang = Lang::from_path(file_rel_path);
    let merge_output = Command::new("git")
        .args([
            "merge-file",
            "-p",
            &tmp_ours.to_string_lossy(),
            &tmp_base.to_string_lossy(),
            &tmp_theirs.to_string_lossy(),
        ])
        .output();

    let _ = fs::remove_file(&tmp_base);
    let _ = fs::remove_file(&tmp_ours);
    let _ = fs::remove_file(&tmp_theirs);

    let initial_merged_text = match merge_output {
        Ok(out) => String::from_utf8_lossy(&out.stdout).to_string(),
        Err(_) => format!(
            "<<<<<<< ours\n{}=======\n{}>>>>>>> theirs\n",
            ours_content, theirs_content
        ),
    };

    let (final_text, resolved, remaining) = resolve_conflicts_in_text(&initial_merged_text, lang);
    let total_conflicts = resolved + remaining;

    if let Some(parent) = full_out.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&full_out, final_text)?;

    Ok(MergeReport {
        file_path: full_out.to_string_lossy().to_string(),
        conflicts_found: total_conflicts,
        conflicts_resolved: resolved,
        conflicts_remaining: remaining,
        success: remaining == 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_can_ast_merge_disjoint_symbols() {
        let ours = "pub fn feature_one() -> i32 {\n    1\n}\n";
        let theirs = "pub fn feature_two() -> i32 {\n    2\n}\n";
        assert!(can_ast_merge(ours, theirs, Lang::Rust));
    }

    #[test]
    fn test_can_ast_merge_conflicting_symbols_rejected() {
        let ours = "pub fn feature_one() -> i32 {\n    1\n}\n";
        let theirs = "pub fn feature_one() -> i32 {\n    99\n}\n";
        // Overlapping symbol name "feature_one" must NOT be auto-merged
        assert!(!can_ast_merge(ours, theirs, Lang::Rust));
    }

    #[test]
    fn test_can_ast_merge_non_symbol_lines_rejected() {
        let ours = "    let x = 1;\n";
        let theirs = "    let x = 2;\n";
        // Arbitrary statements without top-level symbol declaration must be rejected
        assert!(!can_ast_merge(ours, theirs, Lang::Rust));
    }

    #[test]
    fn test_resolve_conflicts_in_text_rust() {
        let conflicted = r#"
use std::collections::HashMap;

<<<<<<< HEAD
pub fn alpha() {
    println!("alpha");
}
=======
pub fn beta() {
    println!("beta");
}
>>>>>>> branch-b

pub fn existing() {}
"#;

        let (merged, resolved, remaining) = resolve_conflicts_in_text(conflicted, Lang::Rust);
        assert_eq!(resolved, 1);
        assert_eq!(remaining, 0);
        assert!(!merged.contains("<<<<<<<"));
        assert!(!merged.contains("======="));
        assert!(!merged.contains(">>>>>>>"));
        assert!(merged.contains("pub fn alpha()"));
        assert!(merged.contains("pub fn beta()"));
        assert!(merged.contains("pub fn existing()"));
    }

    #[test]
    fn test_resolve_conflicts_preserves_real_conflicts() {
        let conflicted = r#"
<<<<<<< HEAD
pub fn compute() -> i32 {
    10
}
=======
pub fn compute() -> i32 {
    20
}
>>>>>>> branch-b
"#;

        let (merged, resolved, remaining) = resolve_conflicts_in_text(conflicted, Lang::Rust);
        assert_eq!(resolved, 0);
        assert_eq!(remaining, 1);
        assert!(merged.contains("<<<<<<< HEAD"));
        assert!(merged.contains("======="));
        assert!(merged.contains(">>>>>>> branch-b"));
    }
}
