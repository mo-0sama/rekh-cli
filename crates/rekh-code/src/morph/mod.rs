//! Semantic AST codemods: parameter addition/removal and live-variable function extraction.
//!
//! Provides cross-workspace signature propagation and call-site updating using
//! reverse byte-offset editing and Tree-sitter validation.

use crate::get_language;
use anyhow::{anyhow, bail, Result};
use rusqlite::Connection;
use scout_core::tx::{MorphOp, ParamPosition};
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

/// Outcome of a morph operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MorphResult {
    pub success: bool,
    pub modified_files: Vec<PathBuf>,
    pub edits_count: usize,
    pub message: String,
    pub diff: Option<String>,
}

/// Extracted parameter representation for `extract-fn`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedParam {
    pub name: String,
    pub type_name: String,
    pub is_mut: bool,
    pub is_ref: bool,
}

/// Outcome of function extraction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractResult {
    pub success: bool,
    pub file_path: PathBuf,
    pub extracted_function: String,
    pub call_site: String,
    pub parameters: Vec<ExtractedParam>,
    pub return_types: Vec<String>,
    pub is_async: bool,
    pub is_result: bool,
    pub diff: String,
}

/// Represents a single in-memory byte range replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub start_byte: usize,
    pub end_byte: usize,
    pub replacement: String,
}

/// Apply a collection of text edits to `content` using strict reverse byte-offset sorting.
pub fn apply_edits(content: &str, mut edits: Vec<TextEdit>) -> Result<String> {
    // Sort descending: highest start_byte first
    edits.sort_by(|a, b| {
        b.start_byte
            .cmp(&a.start_byte)
            .then_with(|| b.end_byte.cmp(&a.end_byte))
    });

    for window in edits.windows(2) {
        if window[0].start_byte < window[1].end_byte {
            bail!(
                "Overlapping text edits detected: [{}..{}] and [{}..{}]",
                window[0].start_byte,
                window[0].end_byte,
                window[1].start_byte,
                window[1].end_byte
            );
        }
    }

    let mut bytes = content.as_bytes().to_vec();
    for edit in edits {
        if edit.start_byte > bytes.len()
            || edit.end_byte > bytes.len()
            || edit.start_byte > edit.end_byte
        {
            bail!(
                "Invalid edit bounds [{}..{}] for buffer length {}",
                edit.start_byte,
                edit.end_byte,
                bytes.len()
            );
        }
        bytes.splice(
            edit.start_byte..edit.end_byte,
            edit.replacement.as_bytes().iter().cloned(),
        );
    }

    String::from_utf8(bytes).map_err(|e| anyhow!("Invalid UTF-8 after edits: {:?}", e))
}

mod extract;
mod params;
pub use extract::*;
pub use params::*;

/// Execute a MorphOp instruction from `scout-core::tx`.
pub fn run_morph(conn: &Connection, root: &Path, op: &MorphOp) -> Result<MorphResult> {
    match op {
        MorphOp::AddParam {
            symbol,
            decl,
            call_arg,
            pos,
        } => add_parameter(conn, root, symbol, decl, call_arg, *pos),
        MorphOp::RmParam { symbol, param_name } => remove_parameter(conn, root, symbol, param_name),
        MorphOp::ExtractFn {
            path,
            start_line,
            end_line,
            name,
        } => {
            let res = extract_function(root, path, *start_line..*end_line, name)?;
            Ok(MorphResult {
                success: res.success,
                modified_files: vec![res.file_path],
                edits_count: 1,
                message: format!("Extracted function '{}'", name),
                diff: Some(res.diff),
            })
        }
        MorphOp::Mimic { from, to, scope } => {
            let scope_path = scope.as_deref().unwrap_or(root);
            let res = crate::mimic::clone_pattern(from, to, scope_path)?;
            Ok(MorphResult {
                success: res.success,
                modified_files: res.created_files,
                edits_count: res.fill_stubs.len(),
                message: res.summary,
                diff: None,
            })
        }
        MorphOp::Custom { command } => bail!("Custom morph command '{}' not supported", command),
    }
}

fn find_function_at_line<'a>(node: Node<'a>, target_line: usize) -> Option<Node<'a>> {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;

    if target_line < start_line || target_line > end_line {
        return None;
    }

    let kind = node.kind();
    let is_func = kind.contains("function") || kind.contains("method");

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(n) = find_function_at_line(child, target_line) {
            return Some(n);
        }
    }

    if is_func {
        Some(node)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reverse_byte_offset_editing_no_drift() {
        let original = "fn test(a: i32) { call(a); }";
        let edits = vec![
            TextEdit {
                start_byte: 14,
                end_byte: 14,
                replacement: ", b: u64".to_string(),
            },
            TextEdit {
                start_byte: 24,
                end_byte: 24,
                replacement: ", 42".to_string(),
            },
        ];
        let result = apply_edits(original, edits).unwrap();
        assert_eq!(result, "fn test(a: i32, b: u64) { call(a, 42); }");
    }

    #[test]
    fn test_overlapping_edits_rejected() {
        let original = "abcdef";
        let edits = vec![
            TextEdit {
                start_byte: 1,
                end_byte: 4,
                replacement: "X".to_string(),
            },
            TextEdit {
                start_byte: 2,
                end_byte: 5,
                replacement: "Y".to_string(),
            },
        ];
        assert!(apply_edits(original, edits).is_err());
    }

    #[test]
    fn test_extract_function() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("compute.rs");
        let content = r#"
fn compute_total(val: usize) -> usize {
    let intermediate = val * 2;
    let final_val = intermediate + 10;
    final_val
}
"#;
        std::fs::write(&file_path, content).unwrap();

        let res = extract_function(dir.path(), &file_path, 3..4, "compute_intermediate").unwrap();
        assert!(res.success);
        assert!(res.extracted_function.contains("fn compute_intermediate("));
        assert!(res.call_site.contains("compute_intermediate("));
    }

    #[test]
    fn test_extract_function_rust_multi_return_non_result() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("multi.rs");
        let content = r#"
fn compute_multi(a: usize, b: usize) -> (usize, usize) {
    let x = a + 1;
    let y = b + 2;
    (x, y)
}
"#;
        std::fs::write(&file_path, content).unwrap();

        let res = extract_function(dir.path(), &file_path, 3..4, "calc_step").unwrap();
        assert!(res.success);
        assert!(res.extracted_function.contains("fn calc_step("));
        assert!(res.extracted_function.contains("-> (usize, usize)"));
        // Must emit bare tuple (x, y), NOT Ok((x, y))
        assert!(!res.extracted_function.contains("Ok(("));
        assert!(res.extracted_function.contains("(x, y)"));
        assert!(res.call_site.contains("let (x, y) = calc_step("));
    }

    #[test]
    fn test_extract_function_ts_parameter_types_and_multiple_returns() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("tokens.ts");
        let content = r#"
function processUser(id: string, prefix: string): string {
    const key = prefix + id;
    const token = key + "_token";
    return key + ":" + token;
}
"#;
        std::fs::write(&file_path, content).unwrap();

        let res = extract_function(dir.path(), &file_path, 3..4, "generateTokens").unwrap();
        assert!(res.success);
        // Verify no double colon emitted: e.g. "id: string" and NOT "id: : string"
        assert!(!res.extracted_function.contains(": :"));
        assert!(res.extracted_function.contains("id: string"));
        assert!(res.extracted_function.contains("prefix: string"));
        // Verify multiple return values formatted as array destructuring
        assert!(res.extracted_function.contains("return [key, token];"));
        assert!(res
            .call_site
            .contains("const [key, token] = generateTokens("));
    }
}
