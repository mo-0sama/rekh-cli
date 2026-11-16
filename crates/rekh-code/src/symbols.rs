use crate::{get_language, get_query};
use anyhow::Result;
use rekh_core::Lang;
use serde::{Deserialize, Serialize};
use streaming_iterator::StreamingIterator;
use tree_sitter::{Node, Parser, QueryCursor};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Symbol {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub line_start: u32,
    pub line_end: u32,
    pub signature: String,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reference {
    pub path: String,
    pub name: String,
    pub line: u32,
}

#[derive(Debug, Default)]
pub struct FileAnalysis {
    pub symbols: Vec<Symbol>,
    pub refs: Vec<Reference>,
}

/// Extract symbols and references from source code.
pub fn extract_symbols(path: &str, content: &str, lang: Lang) -> Result<FileAnalysis> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return Ok(FileAnalysis::default()),
    };

    let query = match get_query(lang) {
        Some(q) => q,
        None => return Ok(FileAnalysis::default()),
    };

    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return Ok(FileAnalysis::default());
    }

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return Ok(FileAnalysis::default()),
    };

    let bytes = content.as_bytes();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), bytes);
    let capture_names = query.capture_names();

    let mut symbols = Vec::new();
    let mut refs = Vec::new();

    while let Some(m) = matches.next() {
        let mut def_kind: Option<&str> = None;
        let mut def_node: Option<Node> = None;
        let mut ref_kind: Option<&str> = None;
        let mut name_node: Option<Node> = None;

        for capture in m.captures {
            let cap_name = capture_names[capture.index as usize];
            if let Some(kind) = cap_name.strip_prefix("definition.") {
                def_kind = Some(kind);
                def_node = Some(capture.node);
            } else if let Some(kind) = cap_name.strip_prefix("reference.") {
                ref_kind = Some(kind);
            } else if cap_name == "name" {
                name_node = Some(capture.node);
            }
        }

        if let (Some(kind), Some(d_node), Some(n_node)) = (def_kind, def_node, name_node) {
            let name = n_node.utf8_text(bytes).unwrap_or("").to_string();
            // `mod foo;` only declares where a file lives; indexing it would hand every
            // module-list file the reference weight of identically named functions.
            let is_mod_declaration =
                d_node.kind() == "mod_item" && d_node.child_by_field_name("body").is_none();
            if !name.is_empty() && !is_mod_declaration {
                let line_start = d_node.start_position().row as u32 + 1;
                let line_end = d_node.end_position().row as u32 + 1;
                let signature = extract_signature(d_node, bytes);
                let parent = extract_parent(d_node, bytes);

                symbols.push(Symbol {
                    path: path.to_string(),
                    name,
                    kind: kind.to_string(),
                    line_start,
                    line_end,
                    signature,
                    parent,
                });
            }
        } else if let (Some(_), Some(n_node)) = (ref_kind, name_node) {
            let name = n_node.utf8_text(bytes).unwrap_or("").to_string();
            if name.len() > 1 {
                let line = n_node.start_position().row as u32 + 1;
                refs.push(Reference {
                    path: path.to_string(),
                    name,
                    line,
                });
            }
        }
    }

    if lang == Lang::Rust {
        macro_call_refs(tree.root_node(), bytes, path, &mut refs);
    }

    Ok(FileAnalysis { symbols, refs })
}

/// Rust macro arguments are opaque `token_tree`s, so the tags query never sees calls inside
/// `println!(..)` or `assert_eq!(..)`. An identifier directly followed by a parenthesised group
/// is a call (`util::helper(2)` yields `helper`).
fn macro_call_refs(node: Node, bytes: &[u8], path: &str, refs: &mut Vec<Reference>) {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.children(&mut cursor).collect();
    if node.kind() == "token_tree" {
        for pair in children.windows(2) {
            let (ident, group) = (pair[0], pair[1]);
            if ident.kind() == "identifier"
                && group.kind() == "token_tree"
                && bytes.get(group.start_byte()) == Some(&b'(')
            {
                let name = ident.utf8_text(bytes).unwrap_or("");
                if name.len() > 1 {
                    refs.push(Reference {
                        path: path.to_string(),
                        name: name.to_string(),
                        line: ident.start_position().row as u32 + 1,
                    });
                }
            }
        }
    }
    for child in children {
        macro_call_refs(child, bytes, path, refs);
    }
}

fn extract_signature(node: Node, bytes: &[u8]) -> String {
    // If the node has a body child, take up to the start of the body
    let end_byte = if let Some(body) = node.child_by_field_name("body") {
        body.start_byte()
    } else {
        node.end_byte()
    };

    let start = node.start_byte();
    let text = if end_byte > start && end_byte <= bytes.len() {
        std::str::from_utf8(&bytes[start..end_byte]).unwrap_or("")
    } else {
        std::str::from_utf8(&bytes[start..node.end_byte()]).unwrap_or("")
    };

    // Take the first line or collapse multi-line signatures
    let first_line = text.lines().next().unwrap_or("").trim();
    if first_line.ends_with('{') {
        first_line.trim_end_matches('{').trim().to_string()
    } else {
        first_line.to_string()
    }
}

fn extract_parent(node: Node, bytes: &[u8]) -> Option<String> {
    let mut cur = node.parent();
    while let Some(parent) = cur {
        let kind = parent.kind();
        if kind == "class_declaration"
            || kind == "struct_item"
            || kind == "impl_item"
            || kind == "trait_item"
            || kind == "interface_declaration"
            || kind == "mod_item"
            || kind == "class_definition"
            || matches!(
                kind,
                "class_specifier"
                    | "struct_specifier"
                    | "class"
                    | "module"
                    | "trait_declaration"
                    | "object_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            )
        {
            if let Some(name_node) = parent.child_by_field_name("name") {
                if let Ok(name) = name_node.utf8_text(bytes) {
                    return Some(name.to_string());
                }
            } else if let Some(type_node) = parent.child_by_field_name("type") {
                if let Ok(name) = type_node.utf8_text(bytes) {
                    return Some(name.to_string());
                }
            }
        }
        cur = parent.parent();
    }
    None
}
