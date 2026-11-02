use crate::get_language;
use anyhow::{anyhow, Result};
use rusqlite::Connection;
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallerSlice {
    pub caller_path: String,
    pub caller_line: usize,
    pub caller_function: Option<String>,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SliceResult {
    pub function_name: String,
    pub target_line: usize,
    pub target_var: Option<String>,
    pub kept_lines: Vec<usize>,
    pub sliced_text: String,
    pub total_function_lines: usize,
    pub kept_lines_count: usize,
    pub caller_slices: Vec<CallerSlice>,
}

#[derive(Debug, Clone)]
struct StatementInfo {
    line_start: usize,
    line_end: usize,
    defs: Vec<String>,
    uses: Vec<String>,
    control_parent_line: Option<usize>,
}

/// Computes a backward static program slice within the function enclosing `target_line`.
pub fn backward_slice(
    content: &str,
    lang: Lang,
    target_line: usize,
    target_var: Option<&str>,
) -> Result<SliceResult> {
    let language = get_language(lang)
        .ok_or_else(|| anyhow!("Unsupported language for slicing: {:?}", lang))?;
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("Failed to set language: {:?}", e))?;

    let tree = parser
        .parse(content, None)
        .ok_or_else(|| anyhow!("Failed to parse source file"))?;

    let bytes = content.as_bytes();
    let root = tree.root_node();

    // 1. Find enclosing function node for target_line
    let func_node = find_enclosing_function(root, target_line, bytes)
        .ok_or_else(|| anyhow!("No enclosing function found for line {}", target_line))?;

    let func_start_line = func_node.start_position().row + 1;
    let func_end_line = func_node.end_position().row + 1;
    let func_name =
        extract_function_name(func_node, bytes).unwrap_or_else(|| "anonymous_fn".to_string());

    // 2. Extract statements, defs, and uses within the function
    let mut stmts = Vec::new();
    collect_statements(func_node, bytes, None, &mut stmts);

    // 3. Determine seed variables
    let mut vars_to_trace: HashSet<String> = HashSet::new();
    if let Some(v) = target_var {
        vars_to_trace.insert(v.to_string());
    } else {
        // Find identifiers at target_line
        for stmt in &stmts {
            if target_line >= stmt.line_start && target_line <= stmt.line_end {
                vars_to_trace.extend(stmt.uses.iter().cloned());
                vars_to_trace.extend(stmt.defs.iter().cloned());
            }
        }
    }

    // 4. Backward walk along Def-Use chains & control dependencies
    let mut kept_lines: HashSet<usize> = HashSet::new();
    kept_lines.insert(target_line);

    let mut queue: VecDeque<String> = vars_to_trace.into_iter().collect();
    let mut visited_vars: HashSet<String> = queue.iter().cloned().collect();

    while let Some(var) = queue.pop_front() {
        for stmt in &stmts {
            if stmt.line_end <= target_line && stmt.defs.contains(&var) {
                for l in stmt.line_start..=stmt.line_end {
                    kept_lines.insert(l);
                }
                for u in &stmt.uses {
                    if visited_vars.insert(u.clone()) {
                        queue.push_back(u.clone());
                    }
                }
                if let Some(ctrl_line) = stmt.control_parent_line {
                    kept_lines.insert(ctrl_line);
                }
            }
        }
    }

    // Always include control guards enclosing kept lines
    for stmt in &stmts {
        for l in stmt.line_start..=stmt.line_end {
            if kept_lines.contains(&l) {
                if let Some(ctrl_line) = stmt.control_parent_line {
                    kept_lines.insert(ctrl_line);
                }
            }
        }
    }

    // Always preserve function signature and closing brace
    kept_lines.insert(func_start_line);
    kept_lines.insert(func_end_line);

    // 5. Build Sliced Function View
    let lines: Vec<&str> = content.lines().collect();
    let mut sliced_lines = Vec::new();
    let mut in_elision = false;
    let mut elision_start = 0;

    for line_num in func_start_line..=func_end_line {
        if line_num > lines.len() {
            break;
        }
        let line_content = lines[line_num - 1];

        if kept_lines.contains(&line_num) {
            if in_elision {
                let elided_count = (line_num - 1) - elision_start + 1;
                sliced_lines.push(format!(
                    "    // ... [lines {}-{}: {} lines elided (unrelated dataflow)] ...",
                    elision_start,
                    line_num - 1,
                    elided_count
                ));
                in_elision = false;
            }
            sliced_lines.push(line_content.to_string());
        } else if !in_elision {
            in_elision = true;
            elision_start = line_num;
        }
    }

    if in_elision {
        let elided_count = func_end_line.saturating_sub(elision_start);
        if elided_count > 0 {
            sliced_lines.push(format!(
                "    // ... [lines {}-{}: {} lines elided (unrelated dataflow)] ...",
                elision_start,
                func_end_line.saturating_sub(1),
                elided_count
            ));
        }
    }

    let mut sorted_kept: Vec<usize> = kept_lines.into_iter().collect();
    sorted_kept.sort_unstable();

    let total_function_lines = func_end_line.saturating_sub(func_start_line) + 1;
    let kept_count = sorted_kept.len();
    let sliced_text = sliced_lines.join("\n");

    Ok(SliceResult {
        function_name: func_name,
        target_line,
        target_var: target_var.map(|s| s.to_string()),
        kept_lines: sorted_kept,
        sliced_text,
        total_function_lines,
        kept_lines_count: kept_count,
        caller_slices: Vec::new(),
    })
}

/// Computes a forward static program slice tracing downstream dataflow from `target_line`.
pub fn forward_slice(
    content: &str,
    lang: Lang,
    target_line: usize,
    target_var: Option<&str>,
) -> Result<SliceResult> {
    let language = get_language(lang)
        .ok_or_else(|| anyhow!("Unsupported language for slicing: {:?}", lang))?;
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("Failed to set language: {:?}", e))?;

    let tree = parser
        .parse(content, None)
        .ok_or_else(|| anyhow!("Failed to parse source file"))?;

    let bytes = content.as_bytes();
    let root = tree.root_node();

    let func_node = find_enclosing_function(root, target_line, bytes)
        .ok_or_else(|| anyhow!("No enclosing function found for line {}", target_line))?;

    let func_start_line = func_node.start_position().row + 1;
    let func_end_line = func_node.end_position().row + 1;
    let func_name =
        extract_function_name(func_node, bytes).unwrap_or_else(|| "anonymous_fn".to_string());

    let mut stmts = Vec::new();
    collect_statements(func_node, bytes, None, &mut stmts);

    // Determine seed variables defined or modified at target_line
    let mut vars_to_trace: HashSet<String> = HashSet::new();
    if let Some(v) = target_var {
        vars_to_trace.insert(v.to_string());
    } else {
        for stmt in &stmts {
            if target_line >= stmt.line_start && target_line <= stmt.line_end {
                vars_to_trace.extend(stmt.defs.iter().cloned());
                if vars_to_trace.is_empty() {
                    vars_to_trace.extend(stmt.uses.iter().cloned());
                }
            }
        }
    }

    let mut kept_lines: HashSet<usize> = HashSet::new();
    kept_lines.insert(target_line);

    let mut queue: VecDeque<String> = vars_to_trace.into_iter().collect();
    let mut visited_vars: HashSet<String> = queue.iter().cloned().collect();

    while let Some(var) = queue.pop_front() {
        for stmt in &stmts {
            if stmt.line_start >= target_line && stmt.uses.contains(&var) {
                for l in stmt.line_start..=stmt.line_end {
                    kept_lines.insert(l);
                }
                for d in &stmt.defs {
                    if visited_vars.insert(d.clone()) {
                        queue.push_back(d.clone());
                    }
                }
                if let Some(ctrl_line) = stmt.control_parent_line {
                    kept_lines.insert(ctrl_line);
                }
            }
        }
    }

    // Always include control guards enclosing kept lines
    for stmt in &stmts {
        for l in stmt.line_start..=stmt.line_end {
            if kept_lines.contains(&l) {
                if let Some(ctrl_line) = stmt.control_parent_line {
                    kept_lines.insert(ctrl_line);
                }
            }
        }
    }

    kept_lines.insert(func_start_line);
    kept_lines.insert(func_end_line);

    let lines: Vec<&str> = content.lines().collect();
    let mut sliced_lines = Vec::new();
    let mut in_elision = false;
    let mut elision_start = 0;

    for line_num in func_start_line..=func_end_line {
        if line_num > lines.len() {
            break;
        }
        let line_content = lines[line_num - 1];

        if kept_lines.contains(&line_num) {
            if in_elision {
                let elided_count = (line_num - 1) - elision_start + 1;
                sliced_lines.push(format!(
                    "    // ... [lines {}-{}: {} lines elided (unrelated dataflow)] ...",
                    elision_start,
                    line_num - 1,
                    elided_count
                ));
                in_elision = false;
            }
            sliced_lines.push(line_content.to_string());
        } else if !in_elision {
            in_elision = true;
            elision_start = line_num;
        }
    }

    if in_elision {
        let elided_count = func_end_line.saturating_sub(elision_start);
        if elided_count > 0 {
            sliced_lines.push(format!(
                "    // ... [lines {}-{}: {} lines elided (unrelated dataflow)] ...",
                elision_start,
                func_end_line.saturating_sub(1),
                elided_count
            ));
        }
    }

    let mut sorted_kept: Vec<usize> = kept_lines.into_iter().collect();
    sorted_kept.sort_unstable();

    let total_function_lines = func_end_line.saturating_sub(func_start_line) + 1;
    let kept_count = sorted_kept.len();
    let sliced_text = sliced_lines.join("\n");

    Ok(SliceResult {
        function_name: func_name,
        target_line,
        target_var: target_var.map(|s| s.to_string()),
        kept_lines: sorted_kept,
        sliced_text,
        total_function_lines,
        kept_lines_count: kept_count,
        caller_slices: Vec::new(),
    })
}

pub fn backward_slice_file(
    file_path: &Path,
    target_line: usize,
    target_var: Option<&str>,
) -> Result<SliceResult> {
    let content = fs::read_to_string(file_path)?;
    let lang = Lang::from_path(file_path);
    backward_slice(&content, lang, target_line, target_var)
}

pub fn forward_slice_file(
    file_path: &Path,
    target_line: usize,
    target_var: Option<&str>,
) -> Result<SliceResult> {
    let content = fs::read_to_string(file_path)?;
    let lang = Lang::from_path(file_path);
    forward_slice(&content, lang, target_line, target_var)
}

/// Attach one-hop caller sites of the sliced function using SQLite `refs` table.
pub fn attach_caller_slices(
    conn: &Connection,
    root: &Path,
    mut res: SliceResult,
) -> Result<SliceResult> {
    let fn_name = &res.function_name;
    if fn_name.is_empty() || fn_name == "anonymous_fn" {
        return Ok(res);
    }

    let mut stmt =
        conn.prepare("SELECT path, line FROM refs WHERE name = ?1 ORDER BY path, line LIMIT 5")?;

    let callers: Vec<(String, usize)> = stmt
        .query_map([fn_name], |r| Ok((r.get(0)?, r.get(1)?)))?
        .flatten()
        .collect();

    for (rel_path, line_num) in callers {
        let full = root.join(&rel_path);
        if let Ok(file_content) = fs::read_to_string(&full) {
            let lines: Vec<&str> = file_content.lines().collect();
            let start = line_num.saturating_sub(2).max(1);
            let end = (line_num + 2).min(lines.len());
            if start <= lines.len() && start <= end {
                let snippet = lines[start - 1..end].join("\n");
                res.caller_slices.push(CallerSlice {
                    caller_path: rel_path,
                    caller_line: line_num,
                    caller_function: None,
                    snippet,
                });
            }
        }
    }

    if !res.caller_slices.is_empty() {
        res.sliced_text
            .push_str("\n\n// === 1-Hop Caller Sites ===\n");
        for c in &res.caller_slices {
            res.sliced_text.push_str(&format!(
                "// Call site at {}:{}\n{}\n",
                c.caller_path, c.caller_line, c.snippet
            ));
        }
    }

    Ok(res)
}

fn find_enclosing_function<'a>(
    node: Node<'a>,
    target_line: usize,
    _bytes: &[u8],
) -> Option<Node<'a>> {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;

    if target_line < start_line || target_line > end_line {
        return None;
    }

    let kind = node.kind();
    let is_func = kind.contains("function")
        || kind.contains("method")
        || kind == "local_function_statement"
        || kind == "constructor_declaration";

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(inner) = find_enclosing_function(child, target_line, _bytes) {
            return Some(inner);
        }
    }

    if is_func {
        Some(node)
    } else {
        None
    }
}

fn extract_function_name(node: Node, bytes: &[u8]) -> Option<String> {
    crate::declared_name_node(node)
        .and_then(|n| n.utf8_text(bytes).ok())
        .map(|s| s.to_string())
}

/// Containers whose named children are statements without a `*_statement` node of their own
/// (Ruby bodies; Kotlin blocks that belong to a function or control-structure body).
fn is_bare_statement_container(node: &Node) -> bool {
    match node.kind() {
        "body_statement" | "statements" | "then" | "else" | "begin" | "do_block" => true,
        "block" => node
            .parent()
            .is_some_and(|p| matches!(p.kind(), "function_body" | "control_structure_body")),
        _ => false,
    }
}

fn collect_statements(
    node: Node,
    bytes: &[u8],
    control_parent_line: Option<usize>,
    stmts: &mut Vec<StatementInfo>,
) {
    let kind = node.kind();
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;

    let is_control_block = kind == "if_expression"
        || kind == "if_statement"
        || kind == "match_expression"
        || kind == "switch_statement"
        || kind == "for_expression"
        || kind == "for_statement"
        || kind == "while_expression"
        || kind == "while_statement"
        || kind == "when_expression"
        || (node.is_named()
            && matches!(kind, "if" | "unless" | "while" | "until" | "for" | "case"));

    let current_ctrl = if is_control_block {
        Some(start_line)
    } else {
        control_parent_line
    };

    let is_stmt = kind.ends_with("_statement")
        || kind.ends_with("_item")
        || kind == "let_declaration"
        || kind == "assignment_expression"
        || kind == "variable_declaration"
        || kind == "variable_declarator"
        || kind == "local_declaration_statement"
        || kind == "init_declarator"
        || kind == "property_declaration"
        || kind == "assignment"
        // Ruby and Kotlin have no `*_statement` wrapper: expressions sit directly in the body.
        || (node.is_named() && node.parent().is_some_and(|p| is_bare_statement_container(&p)));

    if is_stmt {
        let (defs, uses) = extract_defs_and_uses(node, bytes);
        stmts.push(StatementInfo {
            line_start: start_line,
            line_end: end_line,
            defs,
            uses,
            control_parent_line,
        });
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_statements(child, bytes, current_ctrl, stmts);
    }
}

fn extract_defs_and_uses(node: Node, bytes: &[u8]) -> (Vec<String>, Vec<String>) {
    let mut defs = Vec::new();
    let mut uses = Vec::new();

    // Check pattern / left side / name for defs
    if let Some(pattern) = node.child_by_field_name("pattern") {
        collect_identifiers(pattern, bytes, &mut defs);
    } else if let Some(left) = node.child_by_field_name("left") {
        collect_identifiers(left, bytes, &mut defs);
    } else if let Some(name) = node.child_by_field_name("name") {
        collect_identifiers(name, bytes, &mut defs);
    } else if let Some(decl) = node.child_by_field_name("declarator") {
        // C/C++: `int x = ...` is an init_declarator whose declarator is the defined name.
        collect_identifiers(decl, bytes, &mut defs);
    } else if let Some(decl) = {
        // Kotlin: `val x = ...` is a property_declaration with a variable_declaration child.
        let mut c = node.walk();
        let found = node
            .children(&mut c)
            .find(|ch| ch.kind() == "variable_declaration");
        found
    } {
        collect_identifiers(decl, bytes, &mut defs);
    }

    // Check value / right side for uses
    if let Some(val) = node.child_by_field_name("value") {
        collect_identifiers(val, bytes, &mut uses);
    } else if let Some(right) = node.child_by_field_name("right") {
        collect_identifiers(right, bytes, &mut uses);
    } else {
        let mut all_ids = Vec::new();
        collect_identifiers(node, bytes, &mut all_ids);
        for id in all_ids {
            if !defs.contains(&id) {
                uses.push(id);
            }
        }
    }

    (defs, uses)
}

fn collect_identifiers(node: Node, bytes: &[u8], out: &mut Vec<String>) {
    let kind = node.kind();
    if kind == "identifier"
        || kind == "field_identifier"
        || kind == "property_identifier"
        || kind == "variable_name"
    {
        if let Ok(text) = node.utf8_text(bytes) {
            if !text.is_empty() && !out.contains(&text.to_string()) {
                out.push(text.to_string());
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_identifiers(child, bytes, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backward_slice_rust() {
        let code = r#"
fn compute_fee(base: u64, is_vip: bool) -> u64 {
    let audit_log = "starting fee calc";
    let multiplier = 2;
    let mut fee = base * multiplier;
    let unused_cache = 42;
    if is_vip {
        fee = fee / 2;
    }
    let dummy_metric = audit_log.len();
    fee
}
"#;
        let res = backward_slice(code, Lang::Rust, 9, Some("fee")).unwrap();
        assert_eq!(res.function_name, "compute_fee");
        assert!(res.sliced_text.contains("let mut fee = base * multiplier;"));
        assert!(res.sliced_text.contains("fee = fee / 2;"));
        assert!(res.sliced_text.contains("fee"));
        assert!(res.sliced_text.contains("elided"));
    }

    #[test]
    fn test_forward_slice_rust() {
        let code = r#"
fn process_order(input: u64) -> u64 {
    let seed = input + 10;
    let unused_val = 999;
    let downstream = seed * 2;
    let ignored = unused_val + 5;
    let final_res = downstream + 1;
    final_res
}
"#;
        let res = forward_slice(code, Lang::Rust, 3, Some("seed")).unwrap();
        assert_eq!(res.function_name, "process_order");
        assert!(res.sliced_text.contains("let seed = input + 10;"));
        assert!(res.sliced_text.contains("let downstream = seed * 2;"));
        assert!(res.sliced_text.contains("let final_res = downstream + 1;"));
        assert!(res.sliced_text.contains("final_res"));
        assert!(!res.sliced_text.contains("unused_val = 999"));
        assert!(!res.sliced_text.contains("ignored = unused_val"));
    }

    #[test]
    fn test_slice_typescript() {
        let code = r#"
function calculateDiscount(price: number, isVip: boolean): number {
    const logMsg = "calc discount";
    let factor = 1.0;
    if (isVip) {
        factor = 0.8;
    }
    const unusedMetric = logMsg.length;
    const finalPrice = price * factor;
    return finalPrice;
}
"#;
        let b_res = backward_slice(code, Lang::TypeScript, 9, Some("finalPrice")).unwrap();
        assert_eq!(b_res.function_name, "calculateDiscount");
        assert!(b_res.sliced_text.contains("finalPrice = price * factor"));
        assert!(b_res.sliced_text.contains("factor"));
        assert!(!b_res.sliced_text.contains("unusedMetric"));

        let f_res = forward_slice(code, Lang::TypeScript, 4, Some("factor")).unwrap();
        assert!(f_res.sliced_text.contains("let factor = 1.0"));
        assert!(f_res.sliced_text.contains("factor = 0.8"));
        assert!(f_res.sliced_text.contains("finalPrice = price * factor"));
        assert!(!f_res.sliced_text.contains("unusedMetric"));
    }

    #[test]
    fn test_slice_csharp() {
        let code = r#"
public int ProcessTransaction(int amount, bool taxExempt) {
    int auditId = 12345;
    int tax = 0;
    if (!taxExempt) {
        tax = amount / 10;
    }
    int dummy = auditId * 2;
    int total = amount + tax;
    return total;
}
"#;
        let res = backward_slice(code, Lang::CSharp, 9, Some("total")).unwrap();
        assert_eq!(res.function_name, "ProcessTransaction");
        assert!(res.sliced_text.contains("int total = amount + tax;"));
        assert!(res.sliced_text.contains("tax = amount / 10;"));
        assert!(!res.sliced_text.contains("auditId"));
        assert!(!res.sliced_text.contains("dummy"));
    }

    #[test]
    fn test_caller_slice_attachment() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        let caller_file = root.join("caller.rs");
        let caller_code = r#"
fn run_caller() {
    let base = 100;
    let res = compute_fee(base, true);
    println!("{}", res);
}
"#;
        fs::write(&caller_file, caller_code).unwrap();

        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE refs (
                 id INTEGER PRIMARY KEY,
                 path TEXT NOT NULL,
                 name TEXT NOT NULL,
                 line INTEGER NOT NULL
             )",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('caller.rs', 'compute_fee', 4)",
            [],
        )
        .unwrap();

        let base_slice = SliceResult {
            function_name: "compute_fee".to_string(),
            target_line: 1,
            target_var: None,
            kept_lines: vec![1, 2],
            sliced_text: "fn compute_fee() {}".to_string(),
            total_function_lines: 2,
            kept_lines_count: 2,
            caller_slices: Vec::new(),
        };

        let enriched = attach_caller_slices(&conn, root, base_slice).unwrap();
        assert_eq!(enriched.caller_slices.len(), 1);
        assert_eq!(enriched.caller_slices[0].caller_path, "caller.rs");
        assert_eq!(enriched.caller_slices[0].caller_line, 4);
        assert!(enriched.sliced_text.contains("1-Hop Caller Sites"));
        assert!(enriched.sliced_text.contains("caller.rs:4"));
    }
}
