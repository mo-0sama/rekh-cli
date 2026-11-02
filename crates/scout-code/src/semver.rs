//! SemVer breaking change guard.
//!
//! Distinguishes source breaking changes (`MAJOR`) from wire/serialization breaking
//! changes (`WIRE_BREAK`) in public APIs and DTOs.

use crate::get_language;
use anyhow::Result;
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub enum SemVerLevel {
    #[default]
    Patch,
    Minor,
    WireBreak,
    Major,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BreakingKind {
    RemovedPublicSymbol,
    ParameterCountChanged,
    ParameterTypeChanged,
    ReturnTypeChanged,
    TraitImplementationRemoved,
    ExhaustiveEnumVariantAdded,
    WireFieldRemoved,
    WireFieldRenamedWithoutAlias,
    WireFieldTypeChanged,
    WireRequiredFieldAdded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakingChange {
    pub kind: BreakingKind,
    pub level: SemVerLevel,
    pub symbol: String,
    pub path: String,
    pub line: usize,
    pub description: String,
    pub remedy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompatibleChange {
    pub symbol: String,
    pub path: String,
    pub line: usize,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SemVerReport {
    pub since_rev: String,
    pub overall_level: SemVerLevel,
    pub breaking_changes: Vec<BreakingChange>,
    pub compatible_changes: Vec<CompatibleChange>,
}

impl SemVerReport {
    pub fn render(&self, budget: usize) -> String {
        if self.breaking_changes.is_empty() {
            return format!(
                "✅ SemVer Check: No breaking changes detected since `{}` (Level: {:?}).",
                self.since_rev, self.overall_level
            );
        }
        let mut lines = Vec::new();
        lines.push(format!(
            "## 🚨 SemVer Breaking Change Guard (Level: {:?} since `{}`)",
            self.overall_level, self.since_rev
        ));
        lines.push(format!(
            "Found {} breaking change(s):",
            self.breaking_changes.len()
        ));

        let mut rem_budget = budget.saturating_sub(40);
        for b in &self.breaking_changes {
            let remedy_text = b
                .remedy
                .as_ref()
                .map(|r| format!("\n  *Remedy:* {r}"))
                .unwrap_or_default();
            let item = format!(
                "- [{:?}] `{}` at `{}:{}`: {}{}",
                b.level, b.symbol, b.path, b.line, b.description, remedy_text
            );
            let cost = scout_pack::tokens::count(&item) + 2;
            if cost > rem_budget {
                lines.push("  ... [additional breaking changes truncated]".to_string());
                break;
            }
            rem_budget = rem_budget.saturating_sub(cost);
            lines.push(item);
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone)]
struct PublicSymbol {
    #[allow(dead_code)]
    name: String,
    kind: String,
    signature: String,
    line: usize,
    is_serializable: bool,
    fields: HashMap<String, String>,
}

pub fn check_semver(root: &Path, since_rev: Option<&str>) -> Result<SemVerReport> {
    let rev = since_rev.unwrap_or("HEAD~1");

    // 1. Get changed files against base revision
    let git_diff = std::process::Command::new("git")
        .args(["diff", "--name-only", rev])
        .current_dir(root)
        .output();

    let mut breaking_changes = Vec::new();
    let mut compatible_changes = Vec::new();

    let Ok(output) = git_diff else {
        return Ok(SemVerReport {
            since_rev: rev.to_string(),
            overall_level: SemVerLevel::Patch,
            breaking_changes: Vec::new(),
            compatible_changes: Vec::new(),
        });
    };

    let diff_files_str = String::from_utf8_lossy(&output.stdout);
    for rel_path in diff_files_str
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
    {
        let full_path = root.join(rel_path);
        let lang = Lang::from_path(&full_path);
        if get_language(lang).is_none() {
            continue;
        }

        // Current version from disk
        let current_content = fs::read_to_string(&full_path).unwrap_or_default();
        let current_symbols = extract_public_symbols(&current_content, lang);

        // Base version from git
        let base_output = std::process::Command::new("git")
            .args(["show", &format!("{}:{}", rev, rel_path)])
            .current_dir(root)
            .output();

        let base_content = if let Ok(base_res) = base_output {
            String::from_utf8_lossy(&base_res.stdout).to_string()
        } else {
            String::new()
        };

        let base_symbols = extract_public_symbols(&base_content, lang);

        // Compare base vs current symbols
        for (name, base_sym) in &base_symbols {
            if let Some(curr_sym) = current_symbols.get(name) {
                // Check signature change
                if base_sym.signature != curr_sym.signature {
                    breaking_changes.push(BreakingChange {
                        kind: BreakingKind::ParameterTypeChanged,
                        level: SemVerLevel::Major,
                        symbol: name.clone(),
                        path: rel_path.to_string(),
                        line: curr_sym.line,
                        description: format!(
                            "Public signature modified from `{}` to `{}`",
                            base_sym.signature, curr_sym.signature
                        ),
                        remedy: Some("Keep original method signature and introduce a new overload or optional argument".to_string()),
                    });
                }

                // Check serialization wire drift
                if base_sym.is_serializable && curr_sym.is_serializable {
                    // 1. Check existing fields for modification or removal
                    for (f_name, f_type) in &base_sym.fields {
                        if let Some(curr_ftype) = curr_sym.fields.get(f_name) {
                            if f_type != curr_ftype {
                                breaking_changes.push(BreakingChange {
                                    kind: BreakingKind::WireFieldTypeChanged,
                                    level: SemVerLevel::WireBreak,
                                    symbol: format!("{}::{}", name, f_name),
                                    path: rel_path.to_string(),
                                    line: curr_sym.line,
                                    description: format!(
                                        "Field '{}' type changed from `{}` to `{}` on serializable struct",
                                        f_name, f_type, curr_ftype
                                    ),
                                    remedy: Some("Retain original wire type or provide custom serde deserializer".to_string()),
                                });
                            }
                        } else {
                            breaking_changes.push(BreakingChange {
                                kind: BreakingKind::WireFieldRemoved,
                                level: SemVerLevel::WireBreak,
                                symbol: format!("{}::{}", name, f_name),
                                path: rel_path.to_string(),
                                line: curr_sym.line,
                                description: format!(
                                    "Field '{}' removed from serializable DTO without alias",
                                    f_name
                                ),
                                remedy: Some("Use #[serde(alias = \"...\")] to preserve backward wire compatibility".to_string()),
                            });
                        }
                    }

                    // 2. Check newly added fields: adding a required (non-Option) field breaks wire compatibility!
                    for (curr_fname, curr_ftype) in &curr_sym.fields {
                        if !base_sym.fields.contains_key(curr_fname) {
                            let is_optional = curr_ftype.starts_with("Option<")
                                || curr_ftype.starts_with("Option ")
                                || curr_ftype.ends_with('?')
                                || curr_ftype.contains("Nullable<");

                            if !is_optional {
                                breaking_changes.push(BreakingChange {
                                    kind: BreakingKind::WireRequiredFieldAdded,
                                    level: SemVerLevel::WireBreak,
                                    symbol: format!("{}::{}", name, curr_fname),
                                    path: rel_path.to_string(),
                                    line: curr_sym.line,
                                    description: format!(
                                        "New required field '{}' of type `{}` added to serializable struct without Option/default",
                                        curr_fname, curr_ftype
                                    ),
                                    remedy: Some("Make field optional with Option<T> or provide a #[serde(default)] attribute".to_string()),
                                });
                            }
                        }
                    }
                }
            } else {
                // Public symbol deleted
                breaking_changes.push(BreakingChange {
                    kind: BreakingKind::RemovedPublicSymbol,
                    level: SemVerLevel::Major,
                    symbol: name.clone(),
                    path: rel_path.to_string(),
                    line: base_sym.line,
                    description: format!(
                        "Public {} '{}' removed from public API",
                        base_sym.kind, name
                    ),
                    remedy: Some(
                        "Deprecate with #[deprecated] attribute instead of removing".to_string(),
                    ),
                });
            }
        }

        // Check newly added symbols (compatible MINOR changes)
        for (name, curr_sym) in &current_symbols {
            if !base_symbols.contains_key(name) {
                compatible_changes.push(CompatibleChange {
                    symbol: name.clone(),
                    path: rel_path.to_string(),
                    line: curr_sym.line,
                    description: format!("Added new public {} '{}'", curr_sym.kind, name),
                });
            }
        }
    }

    let overall_level = if breaking_changes
        .iter()
        .any(|b| b.level == SemVerLevel::Major)
    {
        SemVerLevel::Major
    } else if breaking_changes
        .iter()
        .any(|b| b.level == SemVerLevel::WireBreak)
    {
        SemVerLevel::WireBreak
    } else if !compatible_changes.is_empty() {
        SemVerLevel::Minor
    } else {
        SemVerLevel::Patch
    };

    Ok(SemVerReport {
        since_rev: rev.to_string(),
        overall_level,
        breaking_changes,
        compatible_changes,
    })
}

fn extract_public_symbols(content: &str, lang: Lang) -> HashMap<String, PublicSymbol> {
    let mut symbols = HashMap::new();
    let language = match get_language(lang) {
        Some(l) => l,
        None => return symbols,
    };

    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return symbols;
    }

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return symbols,
    };

    let bytes = content.as_bytes();
    walk_public_symbols(tree.root_node(), bytes, &mut symbols);
    symbols
}

fn normalize_signature(raw: &str) -> String {
    let mut s = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    while s.contains("< ") {
        s = s.replace("< ", "<");
    }
    while s.contains(" >") {
        s = s.replace(" >", ">");
    }
    while s.contains("( ") {
        s = s.replace("( ", "(");
    }
    while s.contains(" )") {
        s = s.replace(" )", ")");
    }
    while s.contains(" ,") {
        s = s.replace(" ,", ",");
    }
    s
}

fn walk_public_symbols(node: Node, bytes: &[u8], symbols: &mut HashMap<String, PublicSymbol>) {
    let kind = node.kind();

    // Check visibility via field "visibility", child kind "visibility_modifier", or text prefix
    let has_vis_child = node
        .child_by_field_name("visibility")
        .or_else(|| node.child_by_field_name("visibility_modifier"))
        .map(|v| v.utf8_text(bytes).unwrap_or("").starts_with("pub"))
        .unwrap_or(false);

    let is_public = has_vis_child || {
        let mut cursor = node.walk();
        let has_child = node.children(&mut cursor).any(|c| {
            c.kind() == "visibility_modifier" && c.utf8_text(bytes).unwrap_or("").starts_with("pub")
        });
        has_child || {
            let t = node.utf8_text(bytes).unwrap_or("").trim_start();
            t.starts_with("pub ") || t.starts_with("public ") || t.starts_with("export ")
        }
    };

    if is_public
        && (kind.contains("function")
            || kind.contains("struct")
            || kind.contains("enum")
            || kind.contains("trait"))
    {
        if let Some(name_node) = crate::declared_name_node(node) {
            if let Ok(name) = name_node.utf8_text(bytes) {
                let line = node.start_position().row + 1;
                let full_text = node.utf8_text(bytes).unwrap_or("");

                // Multiline signature extraction: take up to body block or semicolon
                let end_byte = if let Some(body) = node.child_by_field_name("body") {
                    body.start_byte()
                } else if let Some(block) = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "block" || c.kind() == "declaration_list")
                {
                    block.start_byte()
                } else {
                    node.end_byte()
                };

                let raw_sig = &bytes[node.start_byte()..end_byte];
                let sig = normalize_signature(&String::from_utf8_lossy(raw_sig));

                // Check serializability inside node and in preceding sibling attribute_item nodes
                let mut is_serializable =
                    full_text.contains("Serialize") || full_text.contains("Deserialize");
                let mut prev = node.prev_sibling();
                while let Some(p) = prev {
                    let p_kind = p.kind();
                    if p_kind == "attribute_item"
                        || p_kind == "line_comment"
                        || p_kind == "block_comment"
                    {
                        if let Ok(p_text) = p.utf8_text(bytes) {
                            if p_text.contains("Serialize")
                                || p_text.contains("Deserialize")
                                || p_text.contains("JsonPropertyName")
                                || p_text.contains("DataContract")
                            {
                                is_serializable = true;
                                break;
                            }
                        }
                        prev = p.prev_sibling();
                    } else {
                        break;
                    }
                }

                let mut fields = HashMap::new();
                if kind.contains("struct") {
                    extract_struct_fields(node, bytes, &mut fields);
                }

                symbols.insert(
                    name.to_string(),
                    PublicSymbol {
                        name: name.to_string(),
                        kind: kind.to_string(),
                        signature: sig,
                        line,
                        is_serializable,
                        fields,
                    },
                );
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_public_symbols(child, bytes, symbols);
    }
}

fn extract_struct_fields(node: Node, bytes: &[u8], fields: &mut HashMap<String, String>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "field_declaration" {
            if let Some(name_node) = child.child_by_field_name("name") {
                if let Some(type_node) = child.child_by_field_name("type") {
                    let f_name = name_node.utf8_text(bytes).unwrap_or("").to_string();
                    let f_type = type_node.utf8_text(bytes).unwrap_or("").to_string();
                    fields.insert(f_name, f_type);
                }
            }
        } else {
            extract_struct_fields(child, bytes, fields);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_report_render_clean() {
        let report = SemVerReport {
            since_rev: "main".to_string(),
            overall_level: SemVerLevel::Patch,
            breaking_changes: Vec::new(),
            compatible_changes: Vec::new(),
        };
        let rendered = report.render(1000);
        assert!(rendered.contains("No breaking changes detected"));
    }

    #[test]
    fn test_semver_report_render_breaking() {
        let report = SemVerReport {
            since_rev: "main".to_string(),
            overall_level: SemVerLevel::Major,
            breaking_changes: vec![BreakingChange {
                kind: BreakingKind::RemovedPublicSymbol,
                level: SemVerLevel::Major,
                symbol: "old_api".to_string(),
                path: "src/lib.rs".to_string(),
                line: 10,
                description: "Public function 'old_api' removed".to_string(),
                remedy: None,
            }],
            compatible_changes: Vec::new(),
        };
        let rendered = report.render(1000);
        assert!(rendered.contains("SemVer Breaking Change Guard"));
        assert!(rendered.contains("old_api"));
    }

    #[test]
    fn test_semver_derive_serialize_detected() {
        let code = r#"
#[derive(Debug, Serialize, Deserialize)]
pub struct Account {
    pub id: u64,
}
"#;
        let syms = extract_public_symbols(code, Lang::Rust);
        let account = syms.get("Account").expect("Account should be found");
        assert!(account.is_serializable);
    }

    #[test]
    fn test_multiline_generic_struct_signature_normalization() {
        let single_line = r#"
pub struct ServiceConfig<T: Clone + Send + Sync, U: Default> {
    pub value: T,
}
"#;
        let multi_line = r#"
pub struct ServiceConfig<
    T: Clone + Send + Sync,
    U: Default
> {
    pub value: T,
}
"#;
        let syms1 = extract_public_symbols(single_line, Lang::Rust);
        let syms2 = extract_public_symbols(multi_line, Lang::Rust);
        let s1 = syms1.get("ServiceConfig").unwrap();
        let s2 = syms2.get("ServiceConfig").unwrap();
        assert_eq!(s1.signature, s2.signature);
    }
}
