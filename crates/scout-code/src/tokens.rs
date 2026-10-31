//! Language-aware token streams, used to tell a real edit from a reformat.

use scout_core::Lang;
use tree_sitter::{Node, Parser};

/// Text of every leaf node (identifiers, literals, punctuation, comments), in source order.
/// Two files with equal streams differ only in whitespace and layout. `None` when the
/// language has no grammar or the file does not parse.
pub fn leaf_tokens(content: &str, lang: Lang) -> Option<Vec<String>> {
    let language = crate::get_language(lang)?;
    let mut parser = Parser::new();
    parser.set_language(&language).ok()?;
    let tree = parser.parse(content, None)?;
    // A file with syntax errors has an unreliable tree: do not claim equivalence from it.
    if tree.root_node().has_error() {
        return None;
    }
    let mut out = Vec::new();
    collect(tree.root_node(), content.as_bytes(), &mut out);
    Some(out)
}

fn collect(node: Node, src: &[u8], out: &mut Vec<String>) {
    if node.child_count() == 0 {
        if let Ok(t) = node.utf8_text(src) {
            let t = t.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect(child, src, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reformatting_keeps_the_token_stream_and_edits_change_it() {
        let a = "fn add(a: i32, b: i32) -> i32 { a + b }\n";
        let b = "fn add(\n    a: i32,\n    b: i32,\n) -> i32 {\n    a + b\n}\n";
        let c = "fn add(a: i32, b: i32) -> i32 { a - b }\n";
        // A trailing comma is a real token, so b differs from a; layout-only variants do not.
        let layout = "fn add( a:i32 ,b : i32 )->i32{a+b}";
        let ta = leaf_tokens(a, Lang::Rust).unwrap();
        assert_eq!(ta, leaf_tokens(layout, Lang::Rust).unwrap());
        assert_ne!(ta, leaf_tokens(b, Lang::Rust).unwrap());
        assert_ne!(ta, leaf_tokens(c, Lang::Rust).unwrap());
    }

    #[test]
    fn broken_or_unsupported_input_gives_none() {
        assert!(leaf_tokens("fn (((", Lang::Rust).is_none());
        assert!(leaf_tokens("anything", Lang::Other).is_none());
    }
}
