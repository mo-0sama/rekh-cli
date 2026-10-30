use crate::get_language;
use scout_core::Lang;
use tree_sitter::{Node, Parser};

/// Generate a skeleton for source code by replacing function and method bodies with `{ … }`.
pub fn skeleton(content: &str, lang: Lang) -> String {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return content.to_string(),
    };

    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return content.to_string();
    }

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return content.to_string(),
    };

    let mut body_ranges: Vec<(usize, usize)> = Vec::new();
    find_bodies(tree.root_node(), lang, &mut body_ranges);

    if body_ranges.is_empty() {
        return content.to_string();
    }

    // Sort by start_byte and remove nested/overlapping ranges
    body_ranges.sort_by_key(|&(start, _)| start);
    let mut non_overlapping: Vec<(usize, usize)> = Vec::new();
    let mut last_end = 0;
    for (start, end) in body_ranges {
        if start >= last_end {
            non_overlapping.push((start, end));
            last_end = end;
        }
    }

    let bytes = content.as_bytes();
    let mut out = String::with_capacity(content.len() / 2);
    let mut cur = 0;

    for (start, end) in non_overlapping {
        if start > cur {
            if let Ok(slice) = std::str::from_utf8(&bytes[cur..start]) {
                out.push_str(slice);
            }
        }
        if lang == Lang::Python {
            out.push_str(" ...");
        } else {
            out.push_str("{ … }");
        }
        cur = end;
    }

    if cur < bytes.len() {
        if let Ok(slice) = std::str::from_utf8(&bytes[cur..]) {
            out.push_str(slice);
        }
    }

    out
}

fn find_bodies(node: Node, lang: Lang, ranges: &mut Vec<(usize, usize)>) {
    let kind = node.kind();
    let is_func_or_method = match lang {
        Lang::Rust => kind == "function_item",
        Lang::CSharp => {
            kind == "method_declaration"
                || kind == "constructor_declaration"
                || kind == "destructor_declaration"
                || kind == "operator_declaration"
                || kind == "local_function_statement"
                || kind == "accessor_declaration"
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

    if is_func_or_method {
        if let Some(body_node) = find_body_child(node, lang) {
            ranges.push((body_node.start_byte(), body_node.end_byte()));
            return; // don't recurse into replaced bodies
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        find_bodies(child, lang, ranges);
    }
}

fn find_body_child<'a>(node: Node<'a>, lang: Lang) -> Option<Node<'a>> {
    // Try field "body" first
    if let Some(b) = node.child_by_field_name("body") {
        return Some(b);
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let ck = child.kind();
        match lang {
            Lang::Rust if ck == "block" => return Some(child),
            Lang::CSharp if ck == "block" || ck == "arrow_expression_clause" => return Some(child),
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript if ck == "statement_block" => {
                return Some(child)
            }
            Lang::Python if ck == "block" => return Some(child),
            Lang::Go if ck == "block" => return Some(child),
            _ if crate::extra_body_kinds(lang).contains(&ck) => return Some(child),
            _ => {}
        }
    }
    None
}
