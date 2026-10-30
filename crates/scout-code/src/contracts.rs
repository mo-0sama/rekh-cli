use crate::get_language;
use anyhow::{anyhow, Result};
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionContract {
    pub function_name: String,
    pub signature: String,
    pub line_start: usize,
    pub line_end: usize,
    pub guards: Vec<String>,
    pub panics: Vec<String>,
    pub io_kind: String, // "pure", "fs", "net", "cmd", "db", "io", "state-mutating"
    pub summary_annotation: String,
}

/// Analyze function AST nodes in `content` and extract symbolic contracts and guard annotations.
pub fn extract_contracts(content: &str, lang: Lang) -> Result<Vec<FunctionContract>> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return Ok(Vec::new()),
    };

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("Failed to set language: {:?}", e))?;

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return Ok(Vec::new()),
    };

    let bytes = content.as_bytes();
    let mut contracts = Vec::new();

    find_functions_and_extract_contracts(tree.root_node(), bytes, lang, &mut contracts);

    Ok(contracts)
}

pub fn extract_contracts_file(path: &Path) -> Result<Vec<FunctionContract>> {
    let content = std::fs::read_to_string(path)?;
    let lang = Lang::from_path(path);
    extract_contracts(&content, lang)
}

fn find_functions_and_extract_contracts(
    node: Node,
    bytes: &[u8],
    lang: Lang,
    out: &mut Vec<FunctionContract>,
) {
    let kind = node.kind();
    let is_func = match lang {
        Lang::Rust => kind == "function_item",
        Lang::CSharp => {
            kind == "method_declaration"
                || kind == "constructor_declaration"
                || kind == "local_function_statement"
        }
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            kind == "function_declaration"
                || kind == "method_definition"
                || kind == "generator_function_declaration"
        }
        Lang::Python => kind == "function_definition",
        Lang::Go => kind == "function_declaration" || kind == "method_declaration",
        _ => crate::extra_function_kinds(lang).contains(&kind),
    };

    if is_func {
        if let Some(c) = analyze_function_node(node, bytes) {
            out.push(c);
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        find_functions_and_extract_contracts(child, bytes, lang, out);
    }
}

fn analyze_function_node(node: Node, bytes: &[u8]) -> Option<FunctionContract> {
    let name_node = crate::declared_name_node(node)?;
    let function_name = name_node.utf8_text(bytes).ok()?.to_string();

    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;

    // Extract signature
    let mut signature = String::new();
    if let Some(body) = node.child_by_field_name("body") {
        let sig_bytes = &bytes[node.start_byte()..body.start_byte()];
        signature = String::from_utf8_lossy(sig_bytes).trim().to_string();
    }
    if signature.is_empty() {
        // Fallback to first line
        let full = node.utf8_text(bytes).unwrap_or("");
        signature = full.lines().next().unwrap_or("").trim().to_string();
    }

    let mut guards = Vec::new();
    let mut panics = Vec::new();
    let mut io_markers = Vec::new();
    let mut is_mutating = false;

    // Check signature for mutability
    if signature.contains("&mut self") || signature.contains("mut ") {
        is_mutating = true;
    }

    let body_node = node.child_by_field_name("body").unwrap_or(node);
    scan_body(
        body_node,
        bytes,
        &mut guards,
        &mut panics,
        &mut io_markers,
        &mut is_mutating,
    );

    // Determine IO kind
    let io_kind = if io_markers
        .iter()
        .any(|m| m.contains("net") || m.contains("http") || m.contains("fetch"))
    {
        "net".to_string()
    } else if io_markers
        .iter()
        .any(|m| m.contains("fs") || m.contains("file") || m.contains("path"))
    {
        "fs".to_string()
    } else if io_markers
        .iter()
        .any(|m| m.contains("cmd") || m.contains("process"))
    {
        "cmd".to_string()
    } else if io_markers
        .iter()
        .any(|m| m.contains("db") || m.contains("sql"))
    {
        "db".to_string()
    } else if !io_markers.is_empty() {
        "io".to_string()
    } else if is_mutating {
        "state-mutating".to_string()
    } else {
        "pure".to_string()
    };

    // Format summary annotation
    let guard_str = if guards.is_empty() {
        "none".to_string()
    } else {
        guards.join(", ")
    };

    let panic_str = if panics.is_empty() {
        "never".to_string()
    } else {
        panics.join(", ")
    };

    let summary_annotation = format!(
        "// @guards: {} | @panics: {} | @io: {}",
        guard_str, panic_str, io_kind
    );

    Some(FunctionContract {
        function_name,
        signature,
        line_start,
        line_end,
        guards,
        panics,
        io_kind,
        summary_annotation,
    })
}

fn scan_body(
    node: Node,
    bytes: &[u8],
    guards: &mut Vec<String>,
    panics: &mut Vec<String>,
    io_markers: &mut Vec<String>,
    is_mutating: &mut bool,
) {
    let kind = node.kind();
    let text = node.utf8_text(bytes).unwrap_or("");

    // Check for guard clauses (if cond { return Err/None/false; })
    if kind == "if_expression" || kind == "if_statement" {
        if let Some(cond) = node.child_by_field_name("condition") {
            let cond_str = cond.utf8_text(bytes).unwrap_or("").trim();
            if let Some(consequence) = node.child_by_field_name("consequence") {
                let cons_text = consequence.utf8_text(bytes).unwrap_or("");
                if cons_text.contains("return Err")
                    || cons_text.contains("return None")
                    || cons_text.contains("throw ")
                    || cons_text.contains("bail!")
                {
                    let short_cond = cond_str.chars().take(40).collect::<String>();
                    let guard_summary = format!("{short_cond} early-return");
                    if !guards.contains(&guard_summary) && guards.len() < 3 {
                        guards.push(guard_summary);
                    }
                }
            }
        }
    }

    // Assertions
    if text.starts_with("assert!")
        || text.starts_with("assert_eq!")
        || text.starts_with("debug_assert!")
    {
        let name = text.split('(').next().unwrap_or("assert!").trim();
        if !guards.contains(&name.to_string()) && guards.len() < 3 {
            guards.push(name.to_string());
        }
    }

    // Panics
    if kind == "call_expression" || kind == "method_invocation" {
        if text.contains(".unwrap()") && !panics.contains(&"unwrap".to_string()) {
            panics.push("unwrap".to_string());
        } else if text.contains(".expect(") && !panics.contains(&"expect".to_string()) {
            panics.push("expect".to_string());
        } else if text.starts_with("panic!") && !panics.contains(&"panic!".to_string()) {
            panics.push("panic!".to_string());
        }
    }

    if (kind == "throw_statement" || kind == "throw_expression")
        && !panics.contains(&"throw".to_string())
    {
        panics.push("throw".to_string());
    }

    // IO markers
    if (text.contains("fs::") || text.contains("File::") || text.contains("read_to_string"))
        && !io_markers.contains(&"fs".to_string())
    {
        io_markers.push("fs".to_string());
    }
    if (text.contains("reqwest::") || text.contains("http::") || text.contains("fetch("))
        && !io_markers.contains(&"net".to_string())
    {
        io_markers.push("net".to_string());
    }
    if (text.contains("Command::new") || text.contains("process::"))
        && !io_markers.contains(&"cmd".to_string())
    {
        io_markers.push("cmd".to_string());
    }
    if (text.contains("query(") || text.contains("execute(") || text.contains("rusqlite"))
        && !io_markers.contains(&"db".to_string())
    {
        io_markers.push("db".to_string());
    }

    // Mutating
    if kind == "assignment_expression" || text.contains(".insert(") || text.contains(".push(") {
        *is_mutating = true;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        scan_body(child, bytes, guards, panics, io_markers, is_mutating);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_contract_rust() {
        let code = r#"
pub fn validate_and_save(id: u64, name: &str) -> Result<(), String> {
    if id == 0 {
        return Err("invalid id".to_string());
    }
    assert!(!name.is_empty());
    std::fs::write("/tmp/log", name).unwrap();
    Ok(())
}
"#;
        let contracts = extract_contracts(code, Lang::Rust).unwrap();
        assert_eq!(contracts.len(), 1);
        let c = &contracts[0];
        assert_eq!(c.function_name, "validate_and_save");
        assert!(c.guards.iter().any(|g| g.contains("id == 0")));
        assert!(c.guards.contains(&"assert!".to_string()));
        assert!(c.panics.contains(&"unwrap".to_string()));
        assert_eq!(c.io_kind, "fs");
        assert!(c.summary_annotation.contains("@guards:"));
        assert!(c.summary_annotation.contains("@io: fs"));
    }
}
