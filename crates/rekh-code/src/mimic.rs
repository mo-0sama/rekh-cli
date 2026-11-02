//! Exemplar-driven feature slice pattern cloner across naming conventions with AST body hollowing.

use crate::get_language;
use anyhow::{bail, Result};
use ignore::WalkBuilder;
use scout_core::Lang;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

/// Location of a hollowed `REKH_MIMIC_FILL` stub for LLM completion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MimicFillStub {
    pub file: PathBuf,
    pub line: usize,
    pub symbol: String,
    pub blob_handle: Option<String>,
}

/// Outcome of pattern cloning.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MimicResult {
    pub success: bool,
    pub source_pattern: String,
    pub target_pattern: String,
    pub created_files: Vec<PathBuf>,
    pub fill_stubs: Vec<MimicFillStub>,
    pub summary: String,
}

/// Case-preserving replacement rule.
#[derive(Debug, Clone)]
pub struct CaseMapping {
    pub from: String,
    pub to: String,
}

/// Decomposes an identifier in any casing convention into lowercase words.
pub fn split_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len();

    for i in 0..len {
        let c = chars[i];
        if c == '_' || c == '-' || c.is_whitespace() {
            if !current.is_empty() {
                words.push(current.to_ascii_lowercase());
                current.clear();
            }
            continue;
        }

        if c.is_ascii_uppercase() {
            let prev_is_lower_or_digit =
                i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_is_lower = (i + 1 < len) && chars[i + 1].is_ascii_lowercase();
            let has_multi_upper =
                current.chars().all(|ch| ch.is_ascii_uppercase()) && !current.is_empty();

            if (prev_is_lower_or_digit || (next_is_lower && has_multi_upper)) && !current.is_empty()
            {
                words.push(current.to_ascii_lowercase());
                current.clear();
            }
        }

        current.push(c);
    }

    if !current.is_empty() {
        words.push(current.to_ascii_lowercase());
    }

    words
}

pub fn to_snake_case(s: &str) -> String {
    split_words(s).join("_")
}

pub fn to_screaming_snake_case(s: &str) -> String {
    split_words(s).join("_").to_ascii_uppercase()
}

pub fn to_kebab_case(s: &str) -> String {
    split_words(s).join("-")
}

pub fn to_pascal_case(s: &str) -> String {
    split_words(s)
        .into_iter()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

pub fn to_camel_case(s: &str) -> String {
    let words = split_words(s);
    if words.is_empty() {
        return String::new();
    }
    let first = words[0].clone();
    let rest: String = words[1..]
        .iter()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect();
    format!("{}{}", first, rest)
}

pub fn pluralize_word(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    if lower.ends_with('y')
        && !lower.ends_with("ey")
        && !lower.ends_with("ay")
        && !lower.ends_with("oy")
    {
        format!("{}ies", &s[..s.len() - 1])
    } else if lower.ends_with('s')
        || lower.ends_with('x')
        || lower.ends_with('z')
        || lower.ends_with("ch")
        || lower.ends_with("sh")
    {
        format!("{}es", s)
    } else {
        format!("{}s", s)
    }
}

fn pluralize_words(words: &[String]) -> Vec<String> {
    if let Some((last, head)) = words.split_last() {
        let mut p = head.to_vec();
        p.push(pluralize_word(last));
        p
    } else {
        Vec::new()
    }
}

/// Build multi-case identifier morphism mapping.
pub fn build_casing_table(from: &str, to: &str) -> Vec<CaseMapping> {
    let mut table = Vec::new();
    let from_words = split_words(from);
    let to_words = split_words(to);

    let from_plural_words = pluralize_words(&from_words);
    let to_plural_words = pluralize_words(&to_words);

    // Helpers to build strings from words
    let make_pascal = |words: &[String]| -> String {
        words
            .iter()
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    Some(f) => f.to_ascii_uppercase().to_string() + ch.as_str(),
                    None => String::new(),
                }
            })
            .collect()
    };
    let make_camel = |words: &[String]| -> String {
        if words.is_empty() {
            return String::new();
        }
        let first = words[0].clone();
        let rest: String = words[1..]
            .iter()
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    Some(f) => f.to_ascii_uppercase().to_string() + ch.as_str(),
                    None => String::new(),
                }
            })
            .collect();
        format!("{}{}", first, rest)
    };

    // Plural forms
    table.push(CaseMapping {
        from: make_pascal(&from_plural_words),
        to: make_pascal(&to_plural_words),
    });
    table.push(CaseMapping {
        from: make_camel(&from_plural_words),
        to: make_camel(&to_plural_words),
    });
    table.push(CaseMapping {
        from: from_plural_words.join("_"),
        to: to_plural_words.join("_"),
    });
    table.push(CaseMapping {
        from: from_plural_words.join("_").to_ascii_uppercase(),
        to: to_plural_words.join("_").to_ascii_uppercase(),
    });
    table.push(CaseMapping {
        from: from_plural_words.join("-"),
        to: to_plural_words.join("-"),
    });

    // Singular forms
    table.push(CaseMapping {
        from: make_pascal(&from_words),
        to: make_pascal(&to_words),
    });
    table.push(CaseMapping {
        from: make_camel(&from_words),
        to: make_camel(&to_words),
    });
    table.push(CaseMapping {
        from: from_words.join("_"),
        to: to_words.join("_"),
    });
    table.push(CaseMapping {
        from: from_words.join("_").to_ascii_uppercase(),
        to: to_words.join("_").to_ascii_uppercase(),
    });
    table.push(CaseMapping {
        from: from_words.join("-"),
        to: to_words.join("-"),
    });

    // Sort descending by source length to prevent substring collision
    table.sort_by(|a, b| b.from.len().cmp(&a.from.len()));
    table.dedup_by(|a, b| a.from == b.from);
    table
}

/// Apply casing replacement table to text.
pub fn apply_casing_table(text: &str, table: &[CaseMapping]) -> String {
    let mut result = text.to_string();
    for mapping in table {
        result = result.replace(&mapping.from, &mapping.to);
    }
    result
}

/// Clone an exemplar feature slice across naming conventions with AST body hollowing.
pub fn clone_pattern(from: &str, to: &str, scope: &Path) -> Result<MimicResult> {
    if !scope.exists() {
        bail!("Scope path '{}' does not exist", scope.display());
    }

    let casing_table = build_casing_table(from, to);
    let store = Store::open(scope).ok();

    // 1. Discover exemplar files
    let mut exemplar_files = Vec::new();
    let walker = WalkBuilder::new(scope)
        .hidden(false)
        .git_ignore(true)
        .build();

    let from_lower = from.to_ascii_lowercase();
    let from_snake = to_snake_case(from);
    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(file_name) = path.file_name().and_then(|f| f.to_str()) {
                let name_lower = file_name.to_ascii_lowercase();
                if name_lower.contains(&from_lower) || name_lower.contains(&from_snake) {
                    exemplar_files.push(path.to_path_buf());
                }
            }
        }
    }

    if exemplar_files.is_empty() {
        bail!(
            "No exemplar files containing pattern '{}' found under '{}'",
            from,
            scope.display()
        );
    }

    let mut created_files = Vec::new();
    let mut fill_stubs = Vec::new();

    // 2. Clone and hollow each file
    for exemplar_path in exemplar_files {
        let content = fs::read_to_string(&exemplar_path)?;
        let lang = Lang::from_path(&exemplar_path);

        // Compute target file path
        let file_name = exemplar_path.file_name().unwrap().to_str().unwrap();
        let target_file_name = apply_casing_table(file_name, &casing_table);
        let target_path = exemplar_path.with_file_name(target_file_name);

        let (hollowed, stubs) = hollow_and_morph(
            &content,
            lang,
            to,
            &casing_table,
            &target_path,
            store.as_ref(),
        )?;

        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&target_path, hollowed)?;
        created_files.push(target_path);
        fill_stubs.extend(stubs);
    }

    let summary = format!(
        "Cloned {} files from '{}' to '{}'. Created {} REKH_MIMIC_FILL stubs for completion.",
        created_files.len(),
        from,
        to,
        fill_stubs.len()
    );

    Ok(MimicResult {
        success: true,
        source_pattern: from.to_string(),
        target_pattern: to.to_string(),
        created_files,
        fill_stubs,
        summary,
    })
}

/// Hollow non-constructor bodies $> 5$ lines and apply casing table.
pub fn hollow_and_morph(
    content: &str,
    lang: Lang,
    target_name: &str,
    casing_table: &[CaseMapping],
    target_path: &Path,
    store: Option<&Store>,
) -> Result<(String, Vec<MimicFillStub>)> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => {
            // Fallback: apply casing table directly
            return Ok((apply_casing_table(content, casing_table), Vec::new()));
        }
    };

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow::anyhow!("{:?}", e))?;
    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return Ok((apply_casing_table(content, casing_table), Vec::new())),
    };

    let root = tree.root_node();
    let bytes = content.as_bytes();

    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(content.match_indices('\n').map(|(i, _)| i + 1))
        .collect();

    let mut candidate_functions = Vec::new();
    collect_functions_to_hollow(root, bytes, lang, &mut candidate_functions);

    let mut edits = Vec::new();
    let mut stubs = Vec::new();

    for (fn_node, body_node, fn_name) in candidate_functions {
        let body_lines = body_node
            .end_position()
            .row
            .saturating_sub(body_node.start_position().row)
            + 1;
        if body_lines <= 5 {
            continue;
        }

        let body_start_line = body_node.start_position().row + 1;
        let original_body = &content[body_node.start_byte()..body_node.end_byte()];

        let handle = if let Some(s) = store {
            s.put(
                "exemplar",
                &format!("{}:{}", target_path.display(), body_start_line),
                original_body.as_bytes(),
            )
            .ok()
        } else {
            None
        };

        // Determine indentation from parent function line
        let fn_row = fn_node.start_position().row;
        let line_start_byte = line_starts.get(fn_row).copied().unwrap_or(0);
        let parent_indent = content[line_start_byte..fn_node.start_byte()]
            .chars()
            .take_while(|c| c.is_whitespace() && *c != '\n' && *c != '\r')
            .collect::<String>();
        let indent = format!("{}    ", parent_indent);

        let stub_replacement = match lang {
            Lang::Rust => format!("{{\n{}todo!(\"REKH_MIMIC_FILL: implement {} logic\");\n{}}}", indent, target_name, parent_indent),
            Lang::CSharp => format!("{{\n{}throw new System.NotImplementedException(\"REKH_MIMIC_FILL: implement {} logic\");\n{}}}", indent, target_name, parent_indent),
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript => format!("{{\n{}throw new Error(\"REKH_MIMIC_FILL: implement {} logic\");\n{}}}", indent, target_name, parent_indent),
            Lang::Python => format!("\n{}raise NotImplementedError(\"REKH_MIMIC_FILL: implement {} logic\")", indent, target_name),
            Lang::Go => format!("{{\n{}panic(\"REKH_MIMIC_FILL: implement {} logic\")\n{}}}", indent, target_name, parent_indent),
            _ => format!("{{\n{}// REKH_MIMIC_FILL: implement {} logic\n{}}}", indent, target_name, parent_indent),
        };

        edits.push(crate::morph::TextEdit {
            start_byte: body_node.start_byte(),
            end_byte: body_node.end_byte(),
            replacement: stub_replacement,
        });

        stubs.push(MimicFillStub {
            file: target_path.to_path_buf(),
            line: body_start_line,
            symbol: fn_name,
            blob_handle: handle,
        });
    }

    let hollowed_code = if edits.is_empty() {
        content.to_string()
    } else {
        crate::morph::apply_edits(content, edits)?
    };

    let morphed = apply_casing_table(&hollowed_code, casing_table);
    Ok((morphed, stubs))
}

fn collect_functions_to_hollow<'a>(
    node: Node<'a>,
    bytes: &[u8],
    lang: Lang,
    out: &mut Vec<(Node<'a>, Node<'a>, String)>,
) {
    let kind = node.kind();
    let is_func = kind == "function_item"
        || kind == "function_declaration"
        || kind == "method_declaration"
        || kind == "function_definition"
        || kind == "method_definition"
        || kind == "generator_function_declaration"
        || kind == "constructor_declaration";

    if is_func {
        let fn_name = crate::declared_name_node(node)
            .and_then(|n| n.utf8_text(bytes).ok())
            .unwrap_or("method")
            .to_string();

        let is_constructor = match lang {
            Lang::Rust => fn_name == "new" || fn_name.starts_with("new_") || fn_name == "default",
            Lang::Go => fn_name.starts_with("New"),
            Lang::Python => fn_name == "__init__" || fn_name == "__new__",
            Lang::TypeScript | Lang::JavaScript | Lang::Tsx => fn_name == "constructor",
            Lang::CSharp => kind == "constructor_declaration" || fn_name.starts_with("New"),
            _ => fn_name == "new" || fn_name == "constructor",
        };

        if !is_constructor {
            let body_node = node.child_by_field_name("body").or_else(|| {
                let mut walk = node.walk();
                let res = node
                    .children(&mut walk)
                    .find(|&c| c.kind() == "block" || c.kind() == "statement_block");
                res
            });

            if let Some(body) = body_node {
                out.push((node, body, fn_name));
            }
        }
    }

    let mut walk = node.walk();
    for child in node.children(&mut walk) {
        collect_functions_to_hollow(child, bytes, lang, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_casing_table_generation() {
        let table = build_casing_table("Order", "Invoice");
        let sample = "let order = Order::new(); let orders: Vec<Order> = Vec::new();";
        let replaced = apply_casing_table(sample, &table);
        assert_eq!(
            replaced,
            "let invoice = Invoice::new(); let invoices: Vec<Invoice> = Vec::new();"
        );
    }

    #[test]
    fn test_screaming_snake_case_replacement() {
        let table = build_casing_table("ORDER_ITEM", "INVOICE_ITEM");
        let sample = "const MAX_ORDER_ITEMS: usize = 100; struct OrderItem;";
        let replaced = apply_casing_table(sample, &table);
        assert_eq!(
            replaced,
            "const MAX_INVOICE_ITEMS: usize = 100; struct InvoiceItem;"
        );
    }

    #[test]
    fn test_screaming_snake_case_roundtrip() {
        assert_eq!(to_snake_case("ORDER_ITEM"), "order_item");
        assert_eq!(to_pascal_case("ORDER_ITEM"), "OrderItem");
        assert_eq!(to_camel_case("ORDER_ITEM"), "orderItem");
        assert_eq!(to_kebab_case("ORDER_ITEM"), "order-item");
        assert_eq!(to_screaming_snake_case("order_item"), "ORDER_ITEM");
    }

    #[test]
    fn test_acronym_single_capital_prefix_snake_case() {
        assert_eq!(to_snake_case("OAuth2Client"), "o_auth2_client");
        assert_eq!(to_snake_case("HTTPResponse"), "http_response");
        assert_eq!(to_snake_case("XMLParser"), "xml_parser");
        assert_eq!(to_snake_case("IDGenerator"), "id_generator");
        assert_eq!(to_snake_case("JSONWebToken"), "json_web_token");
        assert_eq!(to_snake_case("APIKeySecret"), "api_key_secret");
    }

    #[test]
    fn test_mimic_python_hollowing() {
        let py_code = r#"
class PaymentProcessor:
    def execute_payment(self, amount):
        line1 = 1
        line2 = 2
        line3 = 3
        line4 = 4
        line5 = 5
        line6 = 6
        return True
"#;
        let (hollowed, stubs) = hollow_and_morph(
            py_code,
            Lang::Python,
            "Refund",
            &[],
            Path::new("dummy.py"),
            None,
        )
        .unwrap();
        assert!(hollowed.contains("raise NotImplementedError"));
        assert!(
            !hollowed.contains('}'),
            "Python file must not contain closing brace"
        );
        assert_eq!(stubs.len(), 1);
    }

    #[test]
    fn test_clone_pattern_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let src_file = dir.path().join("order_service.rs");
        let content = r#"
pub struct OrderService;

impl OrderService {
    pub fn new() -> Self {
        Self
    }

    pub fn process_order(&self) -> bool {
        println!("line 1");
        println!("line 2");
        println!("line 3");
        println!("line 4");
        println!("line 5");
        println!("line 6");
        true
    }
}
"#;
        std::fs::write(&src_file, content).unwrap();

        let res = clone_pattern("Order", "Invoice", dir.path()).unwrap();
        assert_eq!(res.created_files.len(), 1);
        let gen_path = &res.created_files[0];
        assert!(gen_path.to_string_lossy().contains("invoice_service.rs"));
        let gen_content = std::fs::read_to_string(gen_path).unwrap();
        assert!(gen_content.contains("pub struct InvoiceService"));
        assert!(gen_content.contains("REKH_MIMIC_FILL"));
        assert_eq!(res.fill_stubs.len(), 1);
    }
}
