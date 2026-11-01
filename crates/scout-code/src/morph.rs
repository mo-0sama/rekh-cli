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
        if edit.start_byte > bytes.len() || edit.end_byte > bytes.len() || edit.start_byte > edit.end_byte {
            bail!(
                "Invalid edit bounds [{}..{}] for buffer length {}",
                edit.start_byte,
                edit.end_byte,
                bytes.len()
            );
        }
        bytes.splice(edit.start_byte..edit.end_byte, edit.replacement.as_bytes().iter().cloned());
    }

    String::from_utf8(bytes).map_err(|e| anyhow!("Invalid UTF-8 after edits: {:?}", e))
}

/// Cross-workspace parameter addition to function declaration and all call sites.
pub fn add_parameter(
    conn: &Connection,
    root: &Path,
    symbol: &str,
    decl: &str,
    call_arg: &str,
    pos: ParamPosition,
) -> Result<MorphResult> {
    let clean_symbol = symbol.split("::").last().unwrap_or(symbol);
    let mut file_edits: HashMap<PathBuf, Vec<TextEdit>> = HashMap::new();

    // 1. Locate function definition(s) in symbols table
    let mut stmt = conn.prepare(
        "SELECT path, line_start, line_end, name, kind, signature 
         FROM symbols 
         WHERE name = ?1 OR signature LIKE ?2",
    )?;
    let pattern = format!("%{}%", clean_symbol);
    let sym_rows: Vec<(String, u32, u32, String)> = stmt
        .query_map(rusqlite::params![clean_symbol, pattern], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(4)?))
        })?
        .flatten()
        .collect();

    if sym_rows.is_empty() {
        bail!("Symbol '{}' not found in symbols index", symbol);
    }

    let mut def_count = 0;
    for (rel_path, line_start, _line_end, kind) in &sym_rows {
        if !kind.contains("function") && !kind.contains("method") {
            continue;
        }
        let full_path = root.join(rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);

        if let Some(edit) = compute_declaration_param_edit(&content, lang, *line_start as usize, decl, pos)? {
            file_edits.entry(full_path).or_default().push(edit);
            def_count += 1;
        }
    }

    // 2. Locate all call sites in refs table
    let mut ref_stmt = conn.prepare("SELECT path, line FROM refs WHERE name = ?1")?;
    let ref_rows: Vec<(String, u32)> = ref_stmt
        .query_map([clean_symbol], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .collect();

    let mut call_count = 0;
    for (rel_path, line_num) in ref_rows {
        let full_path = root.join(&rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);

        let edits = compute_callsite_arg_edits(&content, lang, clean_symbol, line_num as usize, call_arg, pos)?;
        for edit in edits {
            file_edits.entry(full_path.clone()).or_default().push(edit);
            call_count += 1;
        }
    }

    // 3. Apply edits with reverse byte-offset sorting and Tree-sitter validation
    let mut modified = Vec::new();
    let mut total_edits = 0;

    for (path, edits) in file_edits {
        let original = fs::read_to_string(&path)?;
        let updated = apply_edits(&original, edits)?;

        // Validate syntax with Tree-sitter
        let lang = Lang::from_path(&path);
        if let Some(language) = get_language(lang) {
            let mut parser = Parser::new();
            if parser.set_language(&language).is_ok() {
                if let Some(tree) = parser.parse(&updated, None) {
                    if tree.root_node().has_error() {
                        bail!("Syntax error introduced in '{}' after morph edit", path.display());
                    }
                }
            }
        }

        fs::write(&path, updated)?;
        modified.push(path);
        total_edits += 1;
    }

    Ok(MorphResult {
        success: true,
        modified_files: modified,
        edits_count: total_edits,
        message: format!(
            "Successfully updated {} definitions and {} call sites across workspace",
            def_count, call_count
        ),
        diff: None,
    })
}

/// Compute parameter insertion edit on a declaration AST node.
fn compute_declaration_param_edit(
    content: &str,
    lang: Lang,
    target_line: usize,
    decl: &str,
    pos: ParamPosition,
) -> Result<Option<TextEdit>> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return Ok(None),
    };

    let mut parser = Parser::new();
    parser.set_language(&language).map_err(|e| anyhow!("{:?}", e))?;
    let tree = parser
        .parse(content, None)
        .ok_or_else(|| anyhow!("Failed to parse source"))?;

    let root = tree.root_node();

    let func_node = match find_function_at_line(root, target_line) {
        Some(n) => n,
        None => return Ok(None),
    };

    let params_node = func_node
        .child_by_field_name("parameters")
        .or_else(|| func_node.children(&mut func_node.walk()).find(|c| c.kind() == "parameters" || c.kind() == "parameter_list" || c.kind() == "formal_parameters"));

    let Some(params) = params_node else {
        return Ok(None);
    };

    let start_byte = params.start_byte();
    let end_byte = params.end_byte();
    let param_text = &content[start_byte..end_byte];

    let edit = match pos {
        ParamPosition::Last => {
            let closing_paren_idx = param_text.rfind(')').unwrap_or(param_text.len());
            let inside = param_text[1..closing_paren_idx].trim();
            if inside.is_empty() {
                TextEdit {
                    start_byte: start_byte + 1,
                    end_byte: start_byte + 1,
                    replacement: decl.to_string(),
                }
            } else if inside.ends_with(',') {
                TextEdit {
                    start_byte: start_byte + closing_paren_idx,
                    end_byte: start_byte + closing_paren_idx,
                    replacement: format!(" {} ", decl),
                }
            } else {
                TextEdit {
                    start_byte: start_byte + closing_paren_idx,
                    end_byte: start_byte + closing_paren_idx,
                    replacement: format!(", {}", decl),
                }
            }
        }
        ParamPosition::First => {
            let mut walk = params.walk();
            let mut has_receiver = false;
            let mut receiver_node = None;
            if let Some(child) = params.named_children(&mut walk).next() {
                let k = child.kind();
                let text = child.utf8_text(content.as_bytes()).unwrap_or("");
                if k == "self_parameter"
                    || text == "self"
                    || text == "&self"
                    || text == "&mut self"
                    || text == "mut self"
                {
                    has_receiver = true;
                    receiver_node = Some(child);
                }
            }

            if has_receiver {
                let rec = receiver_node.unwrap();
                let rec_end = rec.end_byte();
                let remaining = &content[rec_end..end_byte];
                if let Some(comma_offset) = remaining.find(',') {
                    let insert_pos = rec_end + comma_offset + 1;
                    TextEdit {
                        start_byte: insert_pos,
                        end_byte: insert_pos,
                        replacement: format!(" {} ", decl),
                    }
                } else {
                    TextEdit {
                        start_byte: rec_end,
                        end_byte: rec_end,
                        replacement: format!(", {}", decl),
                    }
                }
            } else {
                let open_paren_idx = param_text.find('(').unwrap_or(0);
                let close_paren_idx = param_text.rfind(')').unwrap_or(param_text.len());
                let inside = param_text[open_paren_idx + 1..close_paren_idx].trim();
                if inside.is_empty() {
                    TextEdit {
                        start_byte: start_byte + open_paren_idx + 1,
                        end_byte: start_byte + open_paren_idx + 1,
                        replacement: decl.to_string(),
                    }
                } else {
                    TextEdit {
                        start_byte: start_byte + open_paren_idx + 1,
                        end_byte: start_byte + open_paren_idx + 1,
                        replacement: format!("{}, ", decl),
                    }
                }
            }
        }
        ParamPosition::Index(_) => {
            let closing_paren_idx = param_text.rfind(')').unwrap_or(param_text.len());
            TextEdit {
                start_byte: start_byte + closing_paren_idx,
                end_byte: start_byte + closing_paren_idx,
                replacement: format!(", {}", decl),
            }
        }
    };

    Ok(Some(edit))
}

/// Compute argument insertion edit on call sites.
fn compute_callsite_arg_edits(
    content: &str,
    lang: Lang,
    func_name: &str,
    target_line: usize,
    call_arg: &str,
    _pos: ParamPosition,
) -> Result<Vec<TextEdit>> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return Ok(Vec::new()),
    };

    let mut parser = Parser::new();
    parser.set_language(&language).map_err(|e| anyhow!("{:?}", e))?;
    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return Ok(Vec::new()),
    };

    let bytes = content.as_bytes();
    let mut edits = Vec::new();

    find_calls_at_line(tree.root_node(), func_name, target_line, bytes, &mut edits, call_arg);
    Ok(edits)
}

fn find_calls_at_line(
    node: Node,
    func_name: &str,
    target_line: usize,
    bytes: &[u8],
    edits: &mut Vec<TextEdit>,
    call_arg: &str,
) {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;

    if target_line < start_line || target_line > end_line {
        return;
    }

    let kind = node.kind();
    if kind == "call_expression" || kind == "invocation_expression" || kind == "method_invocation" || kind == "call" {
        let is_match = node
            .child_by_field_name("function")
            .map(|f| {
                let text = f.utf8_text(bytes).unwrap_or("");
                text == func_name || text.ends_with(&format!(".{}", func_name)) || text.ends_with(&format!("::{}", func_name))
            })
            .unwrap_or(false);

        if is_match {
            if let Some(args_node) = node.child_by_field_name("arguments").or_else(|| {
                node.children(&mut node.walk()).find(|c| c.kind() == "arguments" || c.kind() == "argument_list")
            }) {
                let start_byte = args_node.start_byte();
                let end_byte = args_node.end_byte();
                let text = &std::str::from_utf8(bytes).unwrap_or("")[start_byte..end_byte];
                let closing_idx = text.rfind(')').unwrap_or(text.len());
                let inside = text[1..closing_idx].trim();

                let replacement = if inside.is_empty() {
                    call_arg.to_string()
                } else if inside.ends_with(',') {
                    format!(" {}", call_arg)
                } else {
                    format!(", {}", call_arg)
                };

                edits.push(TextEdit {
                    start_byte: start_byte + closing_idx,
                    end_byte: start_byte + closing_idx,
                    replacement,
                });
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        find_calls_at_line(child, func_name, target_line, bytes, edits, call_arg);
    }
}

/// Helper: compute precise byte range to delete an element from a comma-separated list
fn compute_item_deletion_range(item_node: Node, container: Node, content: &str) -> (usize, usize) {
    let mut named_items = Vec::new();
    let mut walk = container.walk();
    for child in container.named_children(&mut walk) {
        let k = child.kind();
        if k != "(" && k != ")" && k != "{" && k != "}" && k != "," {
            named_items.push(child);
        }
    }

    if named_items.len() <= 1 {
        return (item_node.start_byte(), item_node.end_byte());
    }

    let idx = named_items.iter().position(|n| n.id() == item_node.id()).unwrap_or(0);

    if idx < named_items.len() - 1 {
        // Delete item and following comma/whitespace up to next item
        let next_start = named_items[idx + 1].start_byte();
        (item_node.start_byte(), next_start)
    } else {
        // Last item: delete preceding comma up to item end (and check for trailing comma)
        let bytes = content.as_bytes();
        let prev_end = if idx > 0 { named_items[idx - 1].end_byte() } else { container.start_byte() + 1 };
        let mut comma_start = prev_end;
        if let Some(pos) = bytes[prev_end..item_node.start_byte()].iter().position(|&b| b == b',') {
            comma_start = prev_end + pos;
        }
        let mut item_end = item_node.end_byte();
        for (offset, &b) in bytes[item_node.end_byte()..container.end_byte()].iter().enumerate() {
            if b == b',' {
                item_end = item_node.end_byte() + offset + 1;
                break;
            } else if !b.is_ascii_whitespace() {
                break;
            }
        }
        (comma_start, item_end)
    }
}

/// Cross-workspace parameter removal from function declaration and caller invocations.
pub fn remove_parameter(
    conn: &Connection,
    root: &Path,
    symbol: &str,
    param_name: &str,
) -> Result<MorphResult> {
    let clean_symbol = symbol.split("::").last().unwrap_or(symbol);
    let mut file_edits: HashMap<PathBuf, Vec<TextEdit>> = HashMap::new();

    // 1. Locate function definition(s)
    let mut stmt = conn.prepare(
        "SELECT path, line_start, line_end, name, kind, signature 
         FROM symbols 
         WHERE name = ?1 OR signature LIKE ?2",
    )?;
    let pattern = format!("%{}%", clean_symbol);
    let sym_rows: Vec<(String, u32, u32, String)> = stmt
        .query_map(rusqlite::params![clean_symbol, pattern], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(4)?))
        })?
        .flatten()
        .collect();

    if sym_rows.is_empty() {
        bail!("Symbol '{}' not found in symbols index", symbol);
    }

    let mut def_count = 0;
    let mut target_param_index = None;
    let mut has_receiver_in_def = false;

    for (rel_path, line_start, _line_end, kind) in &sym_rows {
        if !kind.contains("function") && !kind.contains("method") {
            continue;
        }
        let full_path = root.join(rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);
        let language = match get_language(lang) {
            Some(l) => l,
            None => continue,
        };

        let mut parser = Parser::new();
        parser.set_language(&language).map_err(|e| anyhow!("{:?}", e))?;
        let tree = parser.parse(&content, None).ok_or_else(|| anyhow!("Failed to parse"))?;
        let root_node = tree.root_node();

        if let Some(func_node) = find_function_at_line(root_node, *line_start as usize) {
            if let Some(params_node) = func_node.child_by_field_name("parameters").or_else(|| {
                let mut walk = func_node.walk();
                let res = func_node.children(&mut walk).find(|&c| c.kind() == "parameters" || c.kind() == "parameter_list" || c.kind() == "formal_parameters");
                res
            }) {
                let mut walk = params_node.walk();
                let mut idx = 0;
                for child in params_node.named_children(&mut walk) {
                    let k = child.kind();
                    let text = child.utf8_text(content.as_bytes()).unwrap_or("");
                    if k == "self_parameter" || text == "self" || text == "&self" || text == "&mut self" {
                        has_receiver_in_def = true;
                        continue;
                    }
                    let name_text = child
                        .child_by_field_name("name")
                        .or_else(|| child.child_by_field_name("pattern"))
                        .map(|n| n.utf8_text(content.as_bytes()).unwrap_or(""))
                        .unwrap_or_else(|| {
                            if k == "identifier" { child.utf8_text(content.as_bytes()).unwrap_or("") } else { "" }
                        });

                    if name_text == param_name {
                        let (start, end) = compute_item_deletion_range(child, params_node, &content);
                        file_edits.entry(full_path.clone()).or_default().push(TextEdit {
                            start_byte: start,
                            end_byte: end,
                            replacement: String::new(),
                        });
                        target_param_index = Some(idx);
                        def_count += 1;
                        break;
                    }
                    idx += 1;
                }
            }
        }
    }

    let Some(param_idx) = target_param_index else {
        bail!("Parameter '{}' not found in definition of '{}'", param_name, symbol);
    };

    // 2. Locate all call sites and remove corresponding argument
    let mut ref_stmt = conn.prepare("SELECT path, line FROM refs WHERE name = ?1")?;
    let ref_rows: Vec<(String, u32)> = ref_stmt
        .query_map([clean_symbol], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .collect();

    let mut call_count = 0;
    for (rel_path, line_num) in ref_rows {
        let full_path = root.join(&rel_path);
        if !full_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&full_path)?;
        let lang = Lang::from_path(&full_path);
        let language = match get_language(lang) {
            Some(l) => l,
            None => continue,
        };

        let mut parser = Parser::new();
        parser.set_language(&language).map_err(|e| anyhow!("{:?}", e))?;
        let tree = match parser.parse(&content, None) {
            Some(t) => t,
            None => continue,
        };

        let mut edits = Vec::new();
        find_and_delete_call_arg(
            tree.root_node(),
            clean_symbol,
            line_num as usize,
            content.as_bytes(),
            &content,
            param_idx,
            has_receiver_in_def,
            &mut edits,
        );

        for edit in edits {
            file_edits.entry(full_path.clone()).or_default().push(edit);
            call_count += 1;
        }
    }

    // 3. Apply edits with reverse byte-offset sorting and Tree-sitter validation
    let mut modified = Vec::new();
    let mut total_edits = 0;

    for (path, edits) in file_edits {
        let original = fs::read_to_string(&path)?;
        let updated = apply_edits(&original, edits)?;

        let lang = Lang::from_path(&path);
        if let Some(language) = get_language(lang) {
            let mut parser = Parser::new();
            if parser.set_language(&language).is_ok() {
                if let Some(tree) = parser.parse(&updated, None) {
                    if tree.root_node().has_error() {
                        bail!("Syntax error introduced in '{}' after remove_parameter edit", path.display());
                    }
                }
            }
        }

        fs::write(&path, updated)?;
        modified.push(path);
        total_edits += 1;
    }

    Ok(MorphResult {
        success: true,
        modified_files: modified,
        edits_count: total_edits,
        message: format!(
            "Successfully removed parameter '{}' from {} definitions and {} call sites",
            param_name, def_count, call_count
        ),
        diff: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn find_and_delete_call_arg(
    node: Node,
    func_name: &str,
    target_line: usize,
    bytes: &[u8],
    content: &str,
    param_idx: usize,
    has_receiver_in_def: bool,
    edits: &mut Vec<TextEdit>,
) {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    if target_line < start_line || target_line > end_line {
        return;
    }

    let kind = node.kind();
    if kind == "call_expression" || kind == "invocation_expression" || kind == "method_invocation" || kind == "call" {
        let is_match = node
            .child_by_field_name("function")
            .map(|f| {
                let text = f.utf8_text(bytes).unwrap_or("");
                text == func_name || text.ends_with(&format!(".{}", func_name)) || text.ends_with(&format!("::{}", func_name))
            })
            .unwrap_or(false);

        if is_match {
            if let Some(args_node) = node.child_by_field_name("arguments").or_else(|| {
                let mut walk = node.walk();
                let res = node.children(&mut walk).find(|&c| c.kind() == "arguments" || c.kind() == "argument_list");
                res
            }) {
                let mut named_args = Vec::new();
                let mut walk = args_node.walk();
                for child in args_node.named_children(&mut walk) {
                    let k = child.kind();
                    if k != "(" && k != ")" && k != "," {
                        named_args.push(child);
                    }
                }

                // If function had receiver in definition, check if call site is method style or static
                let is_method_call = node.child_by_field_name("function").map(|f| {
                    let k = f.kind();
                    k == "field_expression" || k == "member_access_expression" || f.utf8_text(bytes).unwrap_or("").contains('.')
                }).unwrap_or(false);

                let effective_idx = if has_receiver_in_def && !is_method_call && named_args.len() > param_idx + 1 {
                    param_idx + 1
                } else {
                    param_idx
                };

                if effective_idx < named_args.len() {
                    let arg_node = named_args[effective_idx];
                    let (start, end) = compute_item_deletion_range(arg_node, args_node, content);
                    edits.push(TextEdit {
                        start_byte: start,
                        end_byte: end,
                        replacement: String::new(),
                    });
                }
            }
        }
    }

    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        find_and_delete_call_arg(child, func_name, target_line, bytes, content, param_idx, has_receiver_in_def, edits);
    }
}

// =========================================================================
// DATAFLOW ANALYSIS & MULTI-LANGUAGE FUNCTION EXTRACTION
// =========================================================================

#[derive(Debug, Clone)]
struct VarDeclaration {
    #[allow(dead_code)]
    name: String,
    type_name: String,
    byte_offset: usize,
}

/// Perform live-variable dataflow analysis on parent function AST node
#[allow(clippy::type_complexity)]
fn analyze_dataflow(
    parent_node: Node,
    bytes: &[u8],
    start_byte: usize,
    end_byte: usize,
    lang: Lang,
) -> (Vec<ExtractedParam>, Vec<String>, HashMap<String, VarDeclaration>, HashMap<String, VarDeclaration>) {
    let mut defs_before: HashMap<String, VarDeclaration> = HashMap::new();
    let mut defs_inside: HashMap<String, VarDeclaration> = HashMap::new();
    let mut reads_inside: HashSet<String> = HashSet::new();
    let mut mutations_inside: HashSet<String> = HashSet::new();
    let mut reads_after: HashSet<String> = HashSet::new();

    // 1. Collect parent function parameters as Defs_before
    if let Some(params_node) = parent_node.child_by_field_name("parameters").or_else(|| {
        let mut walk = parent_node.walk();
        let res = parent_node.children(&mut walk).find(|&c| {
            c.kind() == "parameters" 
                || c.kind() == "parameter_list" 
                || c.kind() == "formal_parameters"
        });
        res
    }) {
        let mut walk = params_node.walk();
        for child in params_node.named_children(&mut walk) {
            let k = child.kind();
            if k == "self_parameter" {
                continue;
            }
            let name_node = child.child_by_field_name("name")
                .or_else(|| child.child_by_field_name("pattern"))
                .or_else(|| if k == "identifier" { Some(child) } else { None });

            if let Some(n) = name_node {
                let name = n.utf8_text(bytes).unwrap_or("").to_string();
                if name.is_empty() || name == "self" || name == "cls" {
                    continue;
                }
                let type_name = child
                    .child_by_field_name("type")
                    .map(|t| t.utf8_text(bytes).unwrap_or("usize").trim_start_matches(':').trim().to_string())
                    .unwrap_or_else(|| match lang {
                        Lang::Rust => "usize".to_string(),
                        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => "any".to_string(),
                        Lang::Python => "".to_string(),
                        _ => "usize".to_string(),
                    });

                defs_before.insert(
                    name.clone(),
                    VarDeclaration {
                        name,
                        type_name,
                        byte_offset: child.start_byte(),
                    },
                );
            }
        }
    }

    // 2. Walk parent body to collect Defs, Reads, and Mutations
    walk_ast_dataflow(
        parent_node,
        bytes,
        start_byte,
        end_byte,
        &mut defs_before,
        &mut defs_inside,
        &mut reads_inside,
        &mut mutations_inside,
        &mut reads_after,
        lang,
    );

    // Params = (Reads_inside U Mutated_inside) INTERSECT Defs_before
    let mut params = Vec::new();
    for (name, decl) in &defs_before {
        if reads_inside.contains(name) || mutations_inside.contains(name) {
            let is_mut = mutations_inside.contains(name);
            let is_ref = is_mut && reads_after.contains(name);
            params.push(ExtractedParam {
                name: name.clone(),
                type_name: decl.type_name.clone(),
                is_mut,
                is_ref,
            });
        }
    }
    // Sort parameters deterministically by original declaration byte offset
    params.sort_by_key(|p| defs_before.get(&p.name).map(|d| d.byte_offset).unwrap_or(0));

    // Returns = (Defs_inside U Mutated_inside) INTERSECT Reads_after
    let mut return_names = Vec::new();
    for name in &reads_after {
        if defs_inside.contains_key(name) || (mutations_inside.contains(name) && defs_before.contains_key(name)) {
            return_names.push(name.clone());
        }
    }
    return_names.sort();

    (params, return_names, defs_before, defs_inside)
}

#[allow(clippy::too_many_arguments)]
fn walk_ast_dataflow(
    node: Node,
    bytes: &[u8],
    start_byte: usize,
    end_byte: usize,
    defs_before: &mut HashMap<String, VarDeclaration>,
    defs_inside: &mut HashMap<String, VarDeclaration>,
    reads_inside: &mut HashSet<String>,
    mutations_inside: &mut HashSet<String>,
    reads_after: &mut HashSet<String>,
    lang: Lang,
) {
    let offset = node.start_byte();
    let kind = node.kind();

    // Check for declarations: let_declaration (Rust), variable_declarator (TS), assignment (Python)
    if kind == "let_declaration" || kind == "variable_declarator" {
        if let Some(pattern) = node.child_by_field_name("pattern").or_else(|| node.child_by_field_name("name")) {
            let name = pattern.utf8_text(bytes).unwrap_or("").to_string();
            if !name.is_empty() {
                let type_name = node
                    .child_by_field_name("type")
                    .map(|t| t.utf8_text(bytes).unwrap_or("usize").trim_start_matches(':').trim().to_string())
                    .unwrap_or_else(|| match lang {
                        Lang::Rust => "usize".to_string(),
                        Lang::TypeScript | Lang::JavaScript => "any".to_string(),
                        _ => "usize".to_string(),
                    });

                let decl = VarDeclaration {
                    name: name.clone(),
                    type_name,
                    byte_offset: offset,
                };

                if offset < start_byte {
                    defs_before.insert(name, decl);
                } else if offset >= start_byte && offset <= end_byte {
                    defs_inside.insert(name, decl);
                }
            }
        }
    } else if kind == "assignment" && lang == Lang::Python {
        if let Some(left) = node.child_by_field_name("left") {
            let name = left.utf8_text(bytes).unwrap_or("").to_string();
            if !name.is_empty() {
                let decl = VarDeclaration {
                    name: name.clone(),
                    type_name: String::new(),
                    byte_offset: offset,
                };
                if offset < start_byte {
                    defs_before.insert(name, decl);
                } else if offset >= start_byte && offset <= end_byte {
                    defs_inside.insert(name, decl);
                }
            }
        }
    }

    // Check for mutations: assignments or compound assignments
    if kind == "assignment_expression" || kind == "compound_assignment_expr" || kind == "augmented_assignment" {
        if let Some(left) = node.child_by_field_name("left") {
            let name = left.utf8_text(bytes).unwrap_or("");
            if offset >= start_byte && offset <= end_byte {
                mutations_inside.insert(name.to_string());
            }
        }
    }

    // Check for reads: identifier in expression context
    if kind == "identifier" {
        let name = node.utf8_text(bytes).unwrap_or("");
        // Filter out declaration names and field identifiers
        let parent_kind = node.parent().map(|p| p.kind()).unwrap_or("");
        let is_non_read = (parent_kind == "field_expression" && node.parent().unwrap().child_by_field_name("field") == Some(node))
            || (parent_kind == "attribute" && node.parent().unwrap().child_by_field_name("attribute") == Some(node))
            || (parent_kind == "let_declaration" && node.parent().unwrap().child_by_field_name("pattern") == Some(node))
            || (parent_kind == "variable_declarator" && node.parent().unwrap().child_by_field_name("name") == Some(node))
            || (parent_kind == "function_item" && node.parent().unwrap().child_by_field_name("name") == Some(node))
            || (parent_kind == "function_definition" && node.parent().unwrap().child_by_field_name("name") == Some(node))
            || name == "self"
            || name == "cls";

        if !is_non_read && !name.is_empty() {
            if offset >= start_byte && offset <= end_byte {
                reads_inside.insert(name.to_string());
            } else if offset > end_byte {
                reads_after.insert(name.to_string());
            }
        }
    }

    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        walk_ast_dataflow(
            child,
            bytes,
            start_byte,
            end_byte,
            defs_before,
            defs_inside,
            reads_inside,
            mutations_inside,
            reads_after,
            lang,
        );
    }
}

/// Automated live-variable function extraction.
pub fn extract_function(
    _root: &Path,
    file_path: &Path,
    range: Range<usize>,
    name: &str,
) -> Result<ExtractResult> {
    let content = fs::read_to_string(file_path)?;
    let lang = Lang::from_path(file_path);
    let language = get_language(lang).ok_or_else(|| anyhow!("Unsupported language"))?;

    let mut parser = Parser::new();
    parser.set_language(&language).map_err(|e| anyhow!("{:?}", e))?;
    let tree = parser
        .parse(&content, None)
        .ok_or_else(|| anyhow!("Failed to parse source file"))?;

    let root = tree.root_node();
    let bytes = content.as_bytes();

    // Exact CRLF-safe byte indexing
    let mut line_starts = vec![0];
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let total_lines = if content.is_empty() { 0 } else { line_starts.len() };
    if range.start == 0 || range.end > total_lines || range.start > range.end {
        bail!("Invalid line range {}..={} for file with {} lines", range.start, range.end, total_lines);
    }

    let start_byte = line_starts[range.start - 1];
    let end_byte = if range.end < line_starts.len() {
        line_starts[range.end]
    } else {
        content.len()
    };

    let parent_fn = find_function_at_line(root, range.start)
        .ok_or_else(|| anyhow!("No enclosing function found for range {}..{}", range.start, range.end))?;

    // Perform real live-variable dataflow analysis
    let (params, return_vars, defs_before, defs_inside) = analyze_dataflow(parent_fn, bytes, start_byte, end_byte, lang);
    let extracted_slice = &content[start_byte..end_byte];

    let is_async = extracted_slice.contains("await");
    let is_result = match lang {
        Lang::Rust => extracted_slice.contains('?') || extracted_slice.contains("Result"),
        _ => false,
    };

    // Synthesize language-idiomatic signature, body, and call site
    let (new_fn, call_site) = match lang {
        Lang::Rust => {
            let param_decls: Vec<String> = params
                .iter()
                .map(|p| {
                    if p.is_ref {
                        format!("{}: &mut {}", p.name, p.type_name)
                    } else if p.is_mut {
                        format!("mut {}: {}", p.name, p.type_name)
                    } else {
                        format!("{}: {}", p.name, p.type_name)
                    }
                })
                .collect();

            let ret_type = if return_vars.is_empty() {
                if is_result { "Result<()>".to_string() } else { String::new() }
            } else if return_vars.len() == 1 {
                let r_name = &return_vars[0];
                let ty = defs_inside.get(r_name).or_else(|| defs_before.get(r_name)).map(|d| d.type_name.as_str()).unwrap_or("usize");
                if is_result { format!("Result<{}>", ty) } else { ty.to_string() }
            } else {
                let tuple_types = return_vars.iter().map(|v| {
                    defs_inside.get(v).or_else(|| defs_before.get(v)).map(|d| d.type_name.as_str()).unwrap_or("usize")
                }).collect::<Vec<_>>().join(", ");
                if is_result { format!("Result<({})>", tuple_types) } else { format!("({})", tuple_types) }
            };

            let sig = format!(
                "{}fn {}({}){}",
                if is_async { "async " } else { "" },
                name,
                param_decls.join(", "),
                if ret_type.is_empty() { String::new() } else { format!(" -> {}", ret_type) }
            );

            let body_return = if return_vars.is_empty() {
                if is_result { "\n    Ok(())".to_string() } else { String::new() }
            } else if return_vars.len() == 1 {
                if is_result {
                    format!("\n    Ok({})", return_vars[0])
                } else {
                    format!("\n    {}", return_vars[0])
                }
            } else if is_result {
                format!("\n    Ok(({}))", return_vars.join(", "))
            } else {
                format!("\n    ({})", return_vars.join(", "))
            };

            let fn_def = format!(
                "\n\n{} {{\n    {}{}\n}}\n",
                sig,
                extracted_slice.trim(),
                body_return
            );

            let args: Vec<String> = params
                .iter()
                .map(|p| if p.is_ref { format!("&mut {}", p.name) } else { p.name.clone() })
                .collect();

            let call_expr = format!(
                "{}({}){}{}",
                name,
                args.join(", "),
                if is_async { ".await" } else { "" },
                if is_result { "?" } else { "" }
            );

            let call_stmt = if return_vars.is_empty() {
                format!("{};", call_expr)
            } else if return_vars.len() == 1 {
                format!("let {} = {};", return_vars[0], call_expr)
            } else {
                format!("let ({}) = {};", return_vars.join(", "), call_expr)
            };

            (fn_def, call_stmt)
        }
        Lang::Python => {
            let param_names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            let sig = format!(
                "{}def {}({}):",
                if is_async { "async " } else { "" },
                name,
                param_names.join(", ")
            );

            let body_return = if return_vars.is_empty() {
                String::new()
            } else {
                format!("\n    return {}", return_vars.join(", "))
            };

            let fn_def = format!(
                "\n\n{}\n    {}{}\n",
                sig,
                extracted_slice.trim().replace('\n', "\n    "),
                body_return
            );

            let args = param_names.join(", ");
            let call_expr = format!("{}{}({})", if is_async { "await " } else { "" }, name, args);
            let call_stmt = if return_vars.is_empty() {
                call_expr
            } else {
                format!("{} = {}", return_vars.join(", "), call_expr)
            };

            (fn_def, call_stmt)
        }
        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => {
            let param_decls: Vec<String> = params
                .iter()
                .map(|p| {
                    let ty = p.type_name.trim_start_matches(':').trim();
                    format!("{}: {}", p.name, if ty.is_empty() { "any" } else { ty })
                })
                .collect();

            let sig = format!(
                "{}function {}({})",
                if is_async { "async " } else { "" },
                name,
                param_decls.join(", ")
            );

            let body_return = if return_vars.is_empty() {
                String::new()
            } else if return_vars.len() == 1 {
                format!("\n    return {};", return_vars[0])
            } else {
                format!("\n    return [{}];", return_vars.join(", "))
            };

            let fn_def = format!(
                "\n\n{} {{\n    {}{}\n}}\n",
                sig,
                extracted_slice.trim(),
                body_return
            );

            let args: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            let call_expr = format!("{}{}({})", if is_async { "await " } else { "" }, name, args.join(", "));
            let call_stmt = if return_vars.is_empty() {
                format!("{};", call_expr)
            } else if return_vars.len() == 1 {
                format!("const {} = {};", return_vars[0], call_expr)
            } else {
                format!("const [{}] = {};", return_vars.join(", "), call_expr)
            };

            (fn_def, call_stmt)
        }
        _ => bail!("Language {:?} not supported for function extraction", lang),
    };

    // Preserve original indentation for the call site
    let indent = content[line_starts[range.start - 1]..start_byte]
        .chars()
        .take_while(|c| c.is_whitespace() && *c != '\n' && *c != '\r')
        .collect::<String>();

    let indented_call_site = format!("{}{}\n", indent, call_site.trim());
    let parent_end_byte = parent_fn.end_byte();

    let edits = vec![
        TextEdit {
            start_byte: parent_end_byte,
            end_byte: parent_end_byte,
            replacement: new_fn.clone(),
        },
        TextEdit {
            start_byte,
            end_byte,
            replacement: indented_call_site.clone(),
        },
    ];

    let patched = apply_edits(&content, edits)?;
    fs::write(file_path, patched)?;

    Ok(ExtractResult {
        success: true,
        file_path: file_path.to_path_buf(),
        extracted_function: new_fn,
        call_site: indented_call_site,
        parameters: params,
        return_types: return_vars,
        is_async,
        is_result,
        diff: String::new(),
    })
}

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
        assert!(res.call_site.contains("const [key, token] = generateTokens("));
    }
}
