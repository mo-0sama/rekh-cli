use crate::get_language;
use anyhow::{anyhow, Result};
use rekh_core::Lang;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tree_sitter::{Node, Parser};

pub use rekh_core::contracts::{
    GuardClause, GuardKind, PanicCondition, PanicKind, SideEffect, SymbolicContract,
};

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

/// Analyze function AST nodes in `content` and extract legacy FunctionContracts.
pub fn extract_contracts(content: &str, lang: Lang) -> Result<Vec<FunctionContract>> {
    let symbolic = extract_symbolic_contracts(content, lang)?;
    Ok(symbolic
        .into_iter()
        .map(|s| {
            let primary = s.primary_effect();
            let io_kind = match primary {
                SideEffect::Pure => "pure",
                SideEffect::MutatesSelf => "state-mutating",
                SideEffect::FsIo => "fs",
                SideEffect::NetIo => "net",
                SideEffect::DbIo => "db",
                SideEffect::SpawnsProcess => "cmd",
                SideEffect::Locks => "io",
            }
            .to_string();

            let legacy_guards: Vec<String> = s
                .guards
                .iter()
                .map(|g| match g.kind {
                    GuardKind::Assert => format!("assert!({})", g.condition),
                    _ => g.condition.clone(),
                })
                .collect();

            let guard_str = if legacy_guards.is_empty() {
                "none".to_string()
            } else {
                legacy_guards.join(", ")
            };
            let panic_str = if s.panics.is_empty() {
                "never".to_string()
            } else {
                s.panics
                    .iter()
                    .map(|p| p.kind.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };

            FunctionContract {
                function_name: s.function_name,
                signature: s.signature,
                line_start: s.line_start,
                line_end: s.line_end,
                guards: legacy_guards,
                panics: s
                    .panics
                    .into_iter()
                    .map(|p| p.kind.as_str().to_string())
                    .collect(),
                io_kind: io_kind.clone(),
                summary_annotation: format!(
                    "// @guards: {} | @panics: {} | @io: {}",
                    guard_str, panic_str, io_kind
                ),
            }
        })
        .collect())
}

pub fn extract_contracts_file(path: &Path) -> Result<Vec<FunctionContract>> {
    let content = std::fs::read_to_string(path)?;
    let lang = Lang::from_path(path);
    extract_contracts(&content, lang)
}

/// Extract rich SymbolicContracts for all functions in `content`.
pub fn extract_symbolic_contracts(content: &str, lang: Lang) -> Result<Vec<SymbolicContract>> {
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
    find_symbolic_contracts(tree.root_node(), bytes, lang, &mut contracts);

    Ok(contracts)
}

pub fn extract_symbolic_contracts_file(path: &Path) -> Result<Vec<SymbolicContract>> {
    let content = std::fs::read_to_string(path)?;
    let lang = Lang::from_path(path);
    extract_symbolic_contracts(&content, lang)
}

fn find_symbolic_contracts(node: Node, bytes: &[u8], lang: Lang, out: &mut Vec<SymbolicContract>) {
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
        if let Some(c) = synthesize_symbolic_contract_from_node(node, bytes, lang) {
            out.push(c);
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        find_symbolic_contracts(child, bytes, lang, out);
    }
}

/// Synthesize a SymbolicContract from an AST function node and source bytes.
pub fn synthesize_symbolic_contract_from_node(
    node: Node,
    bytes: &[u8],
    _lang: Lang,
) -> Option<SymbolicContract> {
    let name_node = crate::declared_name_node(node)?;
    let function_name = name_node.utf8_text(bytes).ok()?.to_string();

    let line_start = node.start_position().row + 1;
    let line_end = node.end_position().row + 1;

    let body_node = node.child_by_field_name("body").unwrap_or(node);

    // Extract signature
    let mut signature = String::new();
    if let Some(body) = node.child_by_field_name("body") {
        let sig_bytes = &bytes[node.start_byte()..body.start_byte()];
        signature = String::from_utf8_lossy(sig_bytes).trim().to_string();
    }
    if signature.is_empty() {
        let full = node.utf8_text(bytes).unwrap_or("");
        signature = full.lines().next().unwrap_or("").trim().to_string();
    }

    let mut guards = Vec::new();
    let mut panics = Vec::new();
    let mut effects = Vec::new();

    // Check self-mutation from signature
    if signature.contains("&mut self") || signature.contains("mut this") {
        effects.push(SideEffect::MutatesSelf);
    }

    // 1. Synthesize @guards from first 5 statements of function body
    extract_entry_guards(body_node, bytes, &mut guards);

    // 2. Synthesize @panics and @effects by walking the full function AST
    walk_panics_and_effects(body_node, bytes, &mut panics, &mut effects);

    if effects.is_empty() {
        effects.push(SideEffect::Pure);
    } else {
        effects.sort();
        effects.dedup();
    }

    panics.sort_by_key(|p| p.line);
    panics.dedup_by(|a, b| a.kind == b.kind && a.line == b.line);

    Some(SymbolicContract {
        function_name,
        signature,
        line_start,
        line_end,
        guards,
        panics,
        effects,
    })
}

/// Interface contract for ARCHITECTURE.md: contracts::synthesize_symbolic_contract(ast_node: Node) -> SymbolicContract
pub fn synthesize_symbolic_contract(ast_node: Node) -> SymbolicContract {
    // If no bytes available directly, build placeholder
    let line_start = ast_node.start_position().row + 1;
    let line_end = ast_node.end_position().row + 1;
    SymbolicContract {
        function_name: "unknown".to_string(),
        signature: String::new(),
        line_start,
        line_end,
        guards: Vec::new(),
        panics: Vec::new(),
        effects: vec![SideEffect::Pure],
    }
}

/// Inspects the first 5 statements of a function body for guard patterns.
fn extract_entry_guards(body_node: Node, bytes: &[u8], guards: &mut Vec<GuardClause>) {
    let mut statement_count = 0;
    let mut cursor = body_node.walk();

    for child in body_node.children(&mut cursor) {
        if !child.is_named() {
            continue;
        }
        statement_count += 1;
        if statement_count > 5 {
            break;
        }

        let mut actual_node = child;
        if actual_node.kind() == "expression_statement" {
            if let Some(inner) = actual_node.named_child(0) {
                actual_node = inner;
            }
        }

        let kind = actual_node.kind();
        let text = actual_node.utf8_text(bytes).unwrap_or("");
        let line = actual_node.start_position().row + 1;

        // Pattern A: Assertions
        if text.starts_with("assert!")
            || text.starts_with("assert_eq!")
            || text.starts_with("debug_assert!")
        {
            if let Some(inner) = extract_assertion_condition(text) {
                guards.push(GuardClause::with_kind(inner, line, GuardKind::Assert));
                continue;
            }
        }

        // Pattern B: if <cond> { <early-exit>; }
        if kind == "if_expression" || kind == "if_statement" {
            if let Some(cond_node) = actual_node.child_by_field_name("condition") {
                let cond_text = cond_node.utf8_text(bytes).unwrap_or("").trim();
                if let Some(consequence) = actual_node.child_by_field_name("consequence") {
                    let cons_text = consequence.utf8_text(bytes).unwrap_or("");
                    if let Some(guard_kind) = classify_consequence(cons_text) {
                        let inverted = invert_condition(cond_text);
                        guards.push(GuardClause::with_kind(inverted, line, guard_kind));
                    }
                }
            }
        }
    }
}

/// Invert an if-condition into the invariant required for normal execution.
pub fn invert_condition(cond: &str) -> String {
    let mut trimmed = cond.trim();
    while trimmed.starts_with('(') && trimmed.ends_with(')') {
        let mut depth = 0;
        let mut balanced = true;
        for (i, c) in trimmed.char_indices() {
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
                if depth == 0 && i < trimmed.len() - 1 {
                    balanced = false;
                    break;
                }
            }
        }
        if balanced && depth == 0 {
            trimmed = trimmed[1..trimmed.len() - 1].trim();
        } else {
            break;
        }
    }

    // 1. Invert binary comparison operators
    if let Some((lhs, rhs)) = trimmed.split_once(" == ") {
        return format!("{} != {}", lhs.trim(), rhs.trim());
    }
    if let Some((lhs, rhs)) = trimmed.split_once(" != ") {
        return format!("{} == {}", lhs.trim(), rhs.trim());
    }
    if let Some((lhs, rhs)) = trimmed.split_once(" <= ") {
        return format!("{} > {}", lhs.trim(), rhs.trim());
    }
    if let Some((lhs, rhs)) = trimmed.split_once(" >= ") {
        return format!("{} < {}", lhs.trim(), rhs.trim());
    }
    if let Some((lhs, rhs)) = trimmed.split_once(" < ") {
        return format!("{} >= {}", lhs.trim(), rhs.trim());
    }
    if let Some((lhs, rhs)) = trimmed.split_once(" > ") {
        return format!("{} <= {}", lhs.trim(), rhs.trim());
    }

    // 2. Invert boolean negation prefix
    if let Some(rest) = trimmed.strip_prefix('!') {
        return rest.trim().to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("not ") {
        return rest.trim().to_string();
    }

    // 3. Invert common standard methods
    if trimmed.ends_with(".is_empty()") {
        return format!("!{}", trimmed);
    }
    if trimmed.ends_with(".is_none()") {
        return trimmed.replace(".is_none()", ".is_some()");
    }
    if trimmed.ends_with(".is_err()") {
        return trimmed.replace(".is_err()", ".is_ok()");
    }

    // 4. Default: wrap in negation
    format!("!({})", trimmed)
}

fn classify_consequence(text: &str) -> Option<GuardKind> {
    if text.contains("return Err") || text.contains("bail!") {
        Some(GuardKind::EarlyReturnErr)
    } else if text.contains("return None")
        || text.contains("return false")
        || text.contains("return null")
    {
        Some(GuardKind::EarlyReturnNone)
    } else if text.contains("throw ") || text.contains("raise ") {
        Some(GuardKind::ThrowException)
    } else if text.contains("panic!") {
        Some(GuardKind::Panic)
    } else {
        None
    }
}

fn extract_assertion_condition(text: &str) -> Option<String> {
    let start = text.find('(')?;
    let end = text.rfind(')')?;
    if end > start {
        let inner = &text[start + 1..end];
        let cond = inner.split(',').next().unwrap_or(inner).trim();
        Some(cond.to_string())
    } else {
        None
    }
}

fn walk_panics_and_effects(
    node: Node,
    bytes: &[u8],
    panics: &mut Vec<PanicCondition>,
    effects: &mut Vec<SideEffect>,
) {
    let kind = node.kind();
    let text = node.utf8_text(bytes).unwrap_or("");
    let line = node.start_position().row + 1;

    // Panics: .unwrap(), .expect(), panic!, unreachable!, todo!, arr[i]
    if kind == "call_expression" || kind == "method_invocation" {
        if text.contains(".unwrap()") {
            panics.push(PanicCondition::new(PanicKind::Unwrap, line));
        } else if text.contains(".expect(") {
            panics.push(PanicCondition::new(
                PanicKind::Expect { message: None },
                line,
            ));
        } else if text.starts_with("panic!") {
            panics.push(PanicCondition::new(
                PanicKind::ExplicitPanic { message: None },
                line,
            ));
        } else if text.starts_with("unreachable!") {
            panics.push(PanicCondition::new(PanicKind::Unreachable, line));
        } else if text.starts_with("todo!") || text.starts_with("unimplemented!") {
            panics.push(PanicCondition::new(PanicKind::Todo, line));
        }
    }

    if kind == "throw_statement" || kind == "throw_expression" {
        panics.push(PanicCondition::new(
            PanicKind::Throw {
                exception_type: None,
            },
            line,
        ));
    }

    // Array indexing outside bounds
    if kind == "index_expression" || kind == "element_access_expression" {
        // Flag non-literal index access
        if !text.contains("[0]") && !text.contains("[1]") {
            panics.push(PanicCondition::new(PanicKind::UnboundedIndex, line));
        }
    }

    // Side Effects: FsIo, NetIo, DbIo, SpawnsProcess, Locks, MutatesSelf
    if text.contains("std::fs")
        || text.contains("tokio::fs")
        || text.contains("File::")
        || text.contains("read_to_string")
        || text.contains("FileStream")
    {
        effects.push(SideEffect::FsIo);
    }
    if text.contains("reqwest")
        || text.contains("HttpClient")
        || text.contains("fetch(")
        || text.contains("http::")
        || text.contains("axios.")
    {
        effects.push(SideEffect::NetIo);
    }
    if text.contains("rusqlite")
        || text.contains("sqlx")
        || text.contains("diesel")
        || text.contains("query(")
        || text.contains("execute(")
        || text.contains("DbContext")
    {
        effects.push(SideEffect::DbIo);
    }
    if text.contains("Command::new")
        || text.contains("process::Command")
        || text.contains("Process.Start")
        || text.contains("exec(")
    {
        effects.push(SideEffect::SpawnsProcess);
    }
    if text.contains("Mutex::lock")
        || text.contains(".lock()")
        || text.contains("RwLock::write")
        || text.contains("RwLock::read")
        || text.contains("Monitor.Enter")
    {
        effects.push(SideEffect::Locks);
    }
    if kind == "assignment_expression" && (text.starts_with("self.") || text.starts_with("this.")) {
        effects.push(SideEffect::MutatesSelf);
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_panics_and_effects(child, bytes, panics, effects);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_invert_condition() {
        assert_eq!(invert_condition("budget == 0"), "budget != 0");
        assert_eq!(invert_condition("id <= 0"), "id > 0");
        assert_eq!(invert_condition("!valid"), "valid");
        assert_eq!(invert_condition("items.is_empty()"), "!items.is_empty()");
        assert_eq!(invert_condition("opt.is_none()"), "opt.is_some()");
        assert_eq!(invert_condition("res.is_err()"), "res.is_ok()");
    }

    #[test]
    fn test_symbolic_contract_synthesis_rust() {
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
        let contracts = extract_symbolic_contracts(code, Lang::Rust).unwrap();
        assert_eq!(contracts.len(), 1);
        let c = &contracts[0];
        assert_eq!(c.function_name, "validate_and_save");
        assert!(c.guards.iter().any(|g| g.condition == "id != 0"));
        assert!(c.guards.iter().any(|g| g.condition == "!name.is_empty()"));
        assert!(c.panics.iter().any(|p| p.kind == PanicKind::Unwrap));
        assert!(c.effects.contains(&SideEffect::FsIo));
        let ann = c.format_annotation();
        assert!(ann.contains("@guards:"));
        assert!(ann.contains("id != 0"));
        assert!(ann.contains("@effects: fs_io"));
    }
}
