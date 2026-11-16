use crate::get_language;
use anyhow::{bail, Result};
use rekh_core::Lang;
use serde::{Deserialize, Serialize};
use std::fs;
use std::ops::Range;
use std::path::Path;
use tree_sitter::Parser;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchValidationResult {
    pub valid: bool,
    pub syntax_errors_found: bool,
    pub scope_balanced: bool,
    pub sibling_nodes_preserved: bool,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchApplyReport {
    pub file_path: String,
    pub hunks_applied: usize,
    pub validation: PatchValidationResult,
    pub applied_to_disk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AstSibling {
    pub kind: String,
    pub name: String,
    pub start_line: usize,
    pub end_line: usize,
    pub byte_range: Range<usize>,
}

/// Applies a patch (unified diff string or whole replacement) to `file_path`, validating syntax with Tree-sitter
/// and verifying scope integrity before writing to disk.
pub fn apply_and_validate_patch(
    file_path: &Path,
    patch_diff: &str,
    write_to_disk: bool,
    force: bool,
) -> Result<PatchApplyReport> {
    if !file_path.exists() {
        bail!("File '{}' does not exist", file_path.display());
    }

    let original = fs::read_to_string(file_path)?;
    let patched = apply_diff_text(&original, patch_diff)?;

    let lang = Lang::from_path(file_path);
    let validation = validate_ast_diff(&original, &patched, Some(patch_diff), lang, force);

    let mut applied_to_disk = false;
    if validation.valid && write_to_disk {
        fs::write(file_path, &patched)?;
        applied_to_disk = true;
    }

    Ok(PatchApplyReport {
        file_path: file_path.display().to_string(),
        hunks_applied: 1,
        validation,
        applied_to_disk,
    })
}

/// Parse unified diff hunk headers to extract original file line ranges affected by the patch.
pub fn parse_hunk_ranges(diff: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for line in diff.lines() {
        if line.starts_with("@@") {
            // Header format: @@ -start,count +start,count @@
            if let Some(minus_idx) = line.find('-') {
                let rest = &line[minus_idx + 1..];
                if let Some(space_idx) = rest.find(' ') {
                    let range_str = &rest[..space_idx];
                    let mut parts = range_str.split(',');
                    let start: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                    let count: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                    let end = if count == 0 {
                        start
                    } else {
                        start + count.saturating_sub(1)
                    };
                    ranges.push((start, end));
                }
            }
        }
    }
    ranges
}

/// Compute the 1-based original line range modified between original and patched text.
pub fn compute_modified_line_ranges(original: &str, patched: &str) -> Vec<(usize, usize)> {
    let orig_lines: Vec<&str> = original.lines().collect();
    let patched_lines: Vec<&str> = patched.lines().collect();

    let mut prefix = 0;
    while prefix < orig_lines.len()
        && prefix < patched_lines.len()
        && orig_lines[prefix] == patched_lines[prefix]
    {
        prefix += 1;
    }

    let mut orig_suffix = orig_lines.len();
    let mut patched_suffix = patched_lines.len();
    while orig_suffix > prefix
        && patched_suffix > prefix
        && orig_lines[orig_suffix - 1] == patched_lines[patched_suffix - 1]
    {
        orig_suffix -= 1;
        patched_suffix -= 1;
    }

    if prefix >= orig_suffix {
        if patched_lines.len() > orig_lines.len() {
            vec![(prefix.max(1), prefix.max(1))]
        } else {
            Vec::new()
        }
    } else {
        vec![(prefix + 1, orig_suffix)]
    }
}

fn intersects_any(start: usize, end: usize, ranges: &[(usize, usize)]) -> bool {
    ranges
        .iter()
        .any(|(h_start, h_end)| !(end < *h_start || start > *h_end))
}

/// Recursively extract named top-level and sibling declarations from an AST tree.
pub fn extract_sibling_nodes(
    node: tree_sitter::Node,
    source: &str,
    siblings: &mut Vec<AstSibling>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let kind = child.kind();
        let name_opt = crate::declared_name_node(child)
            .or_else(|| child.child_by_field_name("type"))
            .map(|n| source[n.byte_range()].trim().to_string());

        if let Some(name) = name_opt {
            let start_line = child.start_position().row + 1;
            let end_line = child.end_position().row + 1;
            siblings.push(AstSibling {
                kind: kind.to_string(),
                name,
                start_line,
                end_line,
                byte_range: child.byte_range(),
            });
        }

        // Recurse into body containers (impl blocks, class declarations, modules)
        if matches!(
            kind,
            "impl_item"
                | "trait_item"
                | "class_declaration"
                | "class_definition"
                | "declaration_list"
                | "class_body"
                | "namespace_declaration"
                | "mod_item"
        ) {
            extract_sibling_nodes(child, source, siblings);
        }
    }
}

/// Validates AST syntax (`has_error`), scope balance, and verifies sibling preservation outside hunk ranges.
pub fn validate_ast_diff(
    original: &str,
    patched: &str,
    diff: Option<&str>,
    lang: Lang,
    force: bool,
) -> PatchValidationResult {
    let language = match get_language(lang) {
        Some(l) => l,
        None => {
            if force {
                let balanced = check_bracket_balance(patched, lang);
                return PatchValidationResult {
                    valid: balanced,
                    syntax_errors_found: !balanced,
                    scope_balanced: balanced,
                    sibling_nodes_preserved: true,
                    error_message: if balanced {
                        None
                    } else {
                        Some("Unbalanced braces or brackets in patched code".to_string())
                    },
                };
            } else {
                return PatchValidationResult {
                    valid: false,
                    syntax_errors_found: false,
                    scope_balanced: false,
                    sibling_nodes_preserved: false,
                    error_message: Some(format!(
                        "No Tree-sitter grammar support for language '{lang:?}'; use --force to bypass AST verification"
                    )),
                };
            }
        }
    };

    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return PatchValidationResult {
            valid: force,
            syntax_errors_found: false,
            scope_balanced: true,
            sibling_nodes_preserved: true,
            error_message: if force {
                None
            } else {
                Some("Failed to initialize Tree-sitter parser; use --force to bypass".to_string())
            },
        };
    }

    let orig_tree = parser.parse(original, None);
    let patched_tree = parser.parse(patched, None);

    let Some(p_tree) = patched_tree else {
        return PatchValidationResult {
            valid: false,
            syntax_errors_found: true,
            scope_balanced: false,
            sibling_nodes_preserved: false,
            error_message: Some("Tree-sitter failed to parse patched code".to_string()),
        };
    };

    let has_syntax_error = p_tree.root_node().has_error();
    let scope_balanced = check_bracket_balance(patched, lang);

    // Extract modified line ranges in original file
    let hunk_ranges = diff
        .map(parse_hunk_ranges)
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| compute_modified_line_ranges(original, patched));

    // Extract sibling nodes
    let mut orig_siblings = Vec::new();
    if let Some(ref o_tree) = orig_tree {
        extract_sibling_nodes(o_tree.root_node(), original, &mut orig_siblings);
    }

    let mut patched_siblings = Vec::new();
    extract_sibling_nodes(p_tree.root_node(), patched, &mut patched_siblings);

    // Verify sibling preservation:
    // Any sibling in the original file outside the hunk range MUST exist in the patched AST and be unchanged.
    let mut sibling_preserved = true;
    let mut sibling_error = None;

    for orig_node in &orig_siblings {
        let is_inside_hunk = intersects_any(orig_node.start_line, orig_node.end_line, &hunk_ranges);
        if !is_inside_hunk {
            // Outside hunk range: must exist with exact same kind + name
            let matching_patched = patched_siblings
                .iter()
                .filter(|p| p.kind == orig_node.kind && p.name == orig_node.name)
                .min_by_key(|p| (p.start_line as isize - orig_node.start_line as isize).abs());

            match matching_patched {
                None => {
                    sibling_preserved = false;
                    sibling_error = Some(format!(
                        "Scope diff verification failed: sibling '{}' ({}) outside hunk range disappeared in patched AST",
                        orig_node.name, orig_node.kind
                    ));
                    break;
                }
                Some(p_node) => {
                    let orig_text = &original[orig_node.byte_range.clone()];
                    let patched_text = &patched[p_node.byte_range.clone()];
                    if orig_text != patched_text {
                        sibling_preserved = false;
                        sibling_error = Some(format!(
                            "Scope diff verification failed: sibling '{}' ({}) outside hunk range was unexpectedly modified",
                            orig_node.name, orig_node.kind
                        ));
                        break;
                    }
                }
            }
        }
    }

    let valid = !has_syntax_error && scope_balanced && sibling_preserved;
    let error_message = if !valid {
        if has_syntax_error {
            Some("Syntax error detected in patched AST (Tree-sitter error node)".to_string())
        } else if !scope_balanced {
            Some("Unbalanced braces/parentheses scope in patched code".to_string())
        } else if let Some(err) = sibling_error {
            Some(err)
        } else {
            Some("Scope diff verification failed: unintended sibling node truncation".to_string())
        }
    } else {
        None
    };

    PatchValidationResult {
        valid,
        syntax_errors_found: has_syntax_error,
        scope_balanced,
        sibling_nodes_preserved: sibling_preserved,
        error_message,
    }
}

pub fn validate_ast(
    original: &str,
    patched: &str,
    lang: Lang,
    force: bool,
) -> PatchValidationResult {
    validate_ast_diff(original, patched, None, lang, force)
}

pub fn check_bracket_balance(code: &str, lang: Lang) -> bool {
    let chars: Vec<char> = code.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut stack = Vec::new();

    while i < n {
        // Line comments:
        // // for all languages except Python and Ruby
        if lang != Lang::Python
            && lang != Lang::Ruby
            && i + 1 < n
            && chars[i] == '/'
            && chars[i + 1] == '/'
        {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // # for Python, Ruby, PHP
        if (lang == Lang::Python || lang == Lang::Ruby || lang == Lang::Php) && chars[i] == '#' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        // Block comments /* … */: all except Python and Ruby
        if lang != Lang::Python
            && lang != Lang::Ruby
            && i + 1 < n
            && chars[i] == '/'
            && chars[i + 1] == '*'
        {
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }

        // Python docstrings/triple quotes: handle """…""" and '''…''' before single/double quote handling
        if lang == Lang::Python
            && i + 2 < n
            && chars[i] == '"'
            && chars[i + 1] == '"'
            && chars[i + 2] == '"'
        {
            i += 3;
            while i + 2 < n && !(chars[i] == '"' && chars[i + 1] == '"' && chars[i + 2] == '"') {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 3).min(n);
            continue;
        }
        if lang == Lang::Python
            && i + 2 < n
            && chars[i] == '\''
            && chars[i + 1] == '\''
            && chars[i + 2] == '\''
        {
            i += 3;
            while i + 2 < n && !(chars[i] == '\'' && chars[i + 1] == '\'' && chars[i + 2] == '\'') {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 3).min(n);
            continue;
        }

        // Double-quoted strings with backslash escapes: all languages
        if chars[i] == '"' {
            i += 1;
            while i < n && chars[i] != '"' {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            if i < n {
                i += 1;
            }
            continue;
        }

        // Backtick strings: JS/TS/TSX (template literals; treat the whole literal as opaque) and Go (raw strings)
        if matches!(
            lang,
            Lang::JavaScript | Lang::TypeScript | Lang::Tsx | Lang::Go
        ) && chars[i] == '`'
        {
            i += 1;
            while i < n && chars[i] != '`' {
                if lang != Lang::Go && chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            if i < n {
                i += 1;
            }
            continue;
        }

        // Single-quote handling:
        if chars[i] == '\'' {
            if lang == Lang::Rust {
                // Rust: char literal only if it is 'x' (closing quote two chars later)
                // or starts with '\ and closes within 12 chars; otherwise it is a lifetime/label: skip just the quote.
                if i + 2 < n && chars[i + 2] == '\'' && chars[i + 1] != '\\' && chars[i + 1] != '\''
                {
                    i += 3;
                    continue;
                }
                if i + 1 < n && chars[i + 1] == '\\' {
                    let mut j = i + 2;
                    let mut found = false;
                    while j < (i + 12).min(n) && chars[j] != '\n' {
                        if chars[j] == '\\' {
                            j += 1;
                        } else if chars[j] == '\'' {
                            found = true;
                            break;
                        }
                        j += 1;
                    }
                    if found {
                        i = j + 1;
                        continue;
                    }
                }
                // Lifetime or label: skip just the quote
                i += 1;
                continue;
            } else if matches!(
                lang,
                Lang::C | Lang::Cpp | Lang::Java | Lang::CSharp | Lang::Go | Lang::Kotlin
            ) {
                // Char literal, scan to the closing ' on the same line with escapes
                let mut j = i + 1;
                let mut found = false;
                while j < n && chars[j] != '\n' {
                    if chars[j] == '\\' {
                        j += 1;
                    } else if chars[j] == '\'' {
                        found = true;
                        break;
                    }
                    j += 1;
                }
                if found {
                    i = j + 1;
                    continue;
                } else {
                    i += 1;
                    continue;
                }
            } else {
                // Everything else (JS, TS, TSX, Python, Ruby, PHP, Other):
                // string literal to the closing ' on the same line with escapes;
                // if no closing quote on that line, skip just the quote.
                let mut j = i + 1;
                let mut found = false;
                while j < n && chars[j] != '\n' {
                    if chars[j] == '\\' {
                        j += 1;
                    } else if chars[j] == '\'' {
                        found = true;
                        break;
                    }
                    j += 1;
                }
                if found {
                    i = j + 1;
                    continue;
                } else {
                    i += 1;
                    continue;
                }
            }
        }

        let ch = chars[i];
        match ch {
            '{' | '(' | '[' => stack.push(ch),
            '}' => {
                if stack.pop() != Some('{') {
                    return false;
                }
            }
            ')' => {
                if stack.pop() != Some('(') {
                    return false;
                }
            }
            ']' => {
                if stack.pop() != Some('[') {
                    return false;
                }
            }
            _ => {}
        }
        i += 1;
    }

    stack.is_empty()
}

/// Applies a unified diff or search/replace hunk to `original`.
fn apply_diff_text(original: &str, diff: &str) -> Result<String> {
    if !diff.contains("@@") && !diff.starts_with("---") {
        // Direct replacement or full content
        return Ok(diff.to_string());
    }

    let orig_lines: Vec<&str> = original.lines().collect();
    let mut result_lines = Vec::new();
    let mut orig_idx = 0;

    let diff_lines: Vec<&str> = diff.lines().collect();
    let mut i = 0;

    while i < diff_lines.len() {
        let line = diff_lines[i];
        if line.starts_with("@@") {
            // Parse hunk header: @@ -start,count +start,count @@
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                let old_range = parts[1].trim_start_matches('-');
                let start_line: usize = old_range
                    .split(',')
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1);

                let target_orig_idx = start_line.saturating_sub(1);
                while orig_idx < target_orig_idx && orig_idx < orig_lines.len() {
                    result_lines.push(orig_lines[orig_idx].to_string());
                    orig_idx += 1;
                }
            }
            i += 1;
            continue;
        }

        if line.starts_with("---") || line.starts_with("+++") {
            i += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix('+') {
            result_lines.push(rest.to_string());
        } else if line.strip_prefix('-').is_some() {
            orig_idx += 1;
        } else {
            let context_line = line.strip_prefix(' ').unwrap_or(line);
            if orig_idx < orig_lines.len() {
                result_lines.push(orig_lines[orig_idx].to_string());
                orig_idx += 1;
            } else {
                result_lines.push(context_line.to_string());
            }
        }
        i += 1;
    }

    while orig_idx < orig_lines.len() {
        result_lines.push(orig_lines[orig_idx].to_string());
        orig_idx += 1;
    }

    let mut res = result_lines.join("\n");
    if original.ends_with('\n') {
        res.push('\n');
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bracket_balance() {
        assert!(check_bracket_balance(
            "fn foo() { let x = (1 + 2); }",
            Lang::Rust
        ));
        assert!(!check_bracket_balance(
            "fn foo() { let x = (1 + 2; }",
            Lang::Rust
        ));
        assert!(!check_bracket_balance("fn foo() {", Lang::Rust));
        assert!(!check_bracket_balance("foo(1, 2;", Lang::Rust));
    }

    #[test]
    fn test_bracket_balance_language_aware() {
        // TS
        assert!(check_bracket_balance(
            "export function load(id: number) { return fetch('http://example.com/api/' + id); }",
            Lang::TypeScript
        ));
        assert!(check_bracket_balance("'((((((('", Lang::TypeScript));

        // Python
        assert!(check_bracket_balance("x = foo(a // b)", Lang::Python));
        assert!(check_bracket_balance("# don't (\nx = 1", Lang::Python));
        assert!(check_bracket_balance(r#""""it's (ok""""#, Lang::Python));

        // Rust
        assert!(check_bracket_balance(
            "fn f<'a>(x: &'a str) -> &'a str { x }",
            Lang::Rust
        ));
        assert!(check_bracket_balance("let c = '{';", Lang::Rust));
        assert!(check_bracket_balance(r#"let c = '\u{1F600}';"#, Lang::Rust));

        // Go
        assert!(check_bracket_balance("`{(`", Lang::Go));
    }

    #[test]
    fn test_ast_validation_rejects_broken_syntax() {
        let orig = "fn valid() { println!(\"ok\"); }";
        let broken = "fn valid() { println!(\"ok\" ; broken syntax }{";
        let res = validate_ast(orig, broken, Lang::Rust, false);
        assert!(!res.valid);
    }

    #[test]
    fn test_patch_scope_diff_rejects_deleted_neighbor_method() {
        let orig = r#"
pub fn keep_me() -> bool {
    true
}

pub fn edit_me() -> i32 {
    1
}

pub fn neighbour_method() -> String {
    "hello".to_string()
}
"#;

        // Patch modifies lines 6-8 (edit_me) but accidentally deletes neighbour_method
        let diff = r#"@@ -6,3 +6,3 @@
 pub fn edit_me() -> i32 {
-    1
+    2
 }
"#;
        // Patched code missing neighbour_method
        let broken_patched = r#"
pub fn keep_me() -> bool {
    true
}

pub fn edit_me() -> i32 {
    2
}
"#;

        let res = validate_ast_diff(orig, broken_patched, Some(diff), Lang::Rust, false);
        assert!(
            !res.valid,
            "Patch deleting neighbor method outside hunk range must be rejected"
        );
        assert!(!res.sibling_nodes_preserved);
        let err = res.error_message.expect("Error message expected");
        assert!(
            err.contains("neighbour_method"),
            "Error should mention deleted neighbor method: {err}"
        );
        assert!(err.contains("outside hunk range disappeared"));
    }

    #[test]
    fn test_patch_scope_diff_accepts_valid_edit() {
        let orig = r#"
pub fn keep_me() -> bool {
    true
}

pub fn edit_me() -> i32 {
    1
}

pub fn neighbour_method() -> String {
    "hello".to_string()
}
"#;

        let diff = r#"@@ -6,3 +6,3 @@
 pub fn edit_me() -> i32 {
-    1
+    2
 }
"#;
        let valid_patched = r#"
pub fn keep_me() -> bool {
    true
}

pub fn edit_me() -> i32 {
    2
}

pub fn neighbour_method() -> String {
    "hello".to_string()
}
"#;

        let res = validate_ast_diff(orig, valid_patched, Some(diff), Lang::Rust, false);
        assert!(
            res.valid,
            "Valid edit must pass AST and sibling scope validation"
        );
        assert!(res.sibling_nodes_preserved);
        assert!(res.error_message.is_none());
    }

    #[test]
    fn test_patch_unsupported_language_rejected_unless_force() {
        let orig = "unknown content";
        let patched = "unknown content updated";

        // Without force -> rejected with no grammar message
        let res_no_force = validate_ast(orig, patched, Lang::Other, false);
        assert!(
            !res_no_force.valid,
            "Unsupported language must be rejected when force=false"
        );
        let err = res_no_force.error_message.expect("Error expected");
        assert!(
            err.contains("No Tree-sitter grammar support"),
            "Expected no grammar error: {err}"
        );

        // With force -> passes
        let res_forced = validate_ast(orig, patched, Lang::Other, true);
        assert!(
            res_forced.valid,
            "Unsupported language must pass when force=true"
        );
    }
}
