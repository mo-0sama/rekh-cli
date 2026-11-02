//! Differential AST mutation harvesting (`rekh mutate --diff`).
//!
//! Mutants are produced only for operators on lines changed in the uncommitted diff, and are
//! applied by byte-range splicing in descending `start_byte` order so earlier offsets stay valid.

use anyhow::{bail, Result};
use scout_core::research::{MutantCandidate, MutationOperator};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use tree_sitter::Node;

/// Operator pairs the harvester knows how to flip.
fn flip(op: &str) -> Option<(&'static str, MutationOperator)> {
    let pair = |o: &str, m: &'static str| (o.to_string(), m.to_string());
    let (replacement, operator) = match op {
        "<" => {
            let (original, mutated) = pair("<", "<=");
            (
                "<=",
                MutationOperator::RelationalBoundary { original, mutated },
            )
        }
        "<=" => {
            let (original, mutated) = pair("<=", "<");
            (
                "<",
                MutationOperator::RelationalBoundary { original, mutated },
            )
        }
        ">" => {
            let (original, mutated) = pair(">", ">=");
            (
                ">=",
                MutationOperator::RelationalBoundary { original, mutated },
            )
        }
        ">=" => {
            let (original, mutated) = pair(">=", ">");
            (
                ">",
                MutationOperator::RelationalBoundary { original, mutated },
            )
        }
        "==" => {
            let (original, mutated) = pair("==", "!=");
            (
                "!=",
                MutationOperator::EqualityInversion { original, mutated },
            )
        }
        "!=" => {
            let (original, mutated) = pair("!=", "==");
            (
                "==",
                MutationOperator::EqualityInversion { original, mutated },
            )
        }
        "&&" => {
            let (original, mutated) = pair("&&", "||");
            (
                "||",
                MutationOperator::LogicalConnector { original, mutated },
            )
        }
        "||" => {
            let (original, mutated) = pair("||", "&&");
            (
                "&&",
                MutationOperator::LogicalConnector { original, mutated },
            )
        }
        _ => return None,
    };
    Some((replacement, operator))
}

struct Walk<'a> {
    bytes: &'a [u8],
    file: &'a Path,
    ranges: &'a [Range<usize>],
    max: usize,
    out: Vec<MutantCandidate>,
}

impl Walk<'_> {
    fn line_modified(&self, line: usize) -> bool {
        self.ranges.iter().any(|r| line >= r.start && line <= r.end)
    }

    fn visit(&mut self, node: Node<'_>, enclosing: &str) {
        if self.out.len() >= self.max {
            return;
        }
        let kind = node.kind();
        // Attributes, macro bodies (logging/assert plumbing) and comments carry no logic.
        if matches!(kind, "attribute_item" | "macro_invocation" | "comment") {
            return;
        }
        if is_test_scope(node, self.bytes) {
            return;
        }

        let current: String = if kind.contains("function") || kind.contains("method") {
            node.child_by_field_name("name")
                .and_then(|n| n.utf8_text(self.bytes).ok())
                .unwrap_or(enclosing)
                .to_string()
        } else {
            enclosing.to_string()
        };

        if kind == "binary_expression" {
            self.try_mutate(node, &current);
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit(child, &current);
        }
    }

    fn try_mutate(&mut self, node: Node<'_>, enclosing: &str) {
        let Some(op_node) = node.child_by_field_name("operator") else {
            return;
        };
        // The operator's own line decides: a multi-line expression may start on an untouched line.
        let line = op_node.start_position().row + 1;
        if !self.line_modified(line) {
            return;
        }
        let Ok(op_text) = op_node.utf8_text(self.bytes) else {
            return;
        };
        let Some((replacement, operator)) = flip(op_text) else {
            return;
        };
        self.out.push(MutantCandidate {
            id: self.out.len() + 1,
            file: self.file.to_path_buf(),
            line,
            column: op_node.start_position().column + 1,
            start_byte: op_node.start_byte(),
            end_byte: op_node.end_byte(),
            original_text: op_text.to_string(),
            replacement_text: replacement.to_string(),
            operator,
            enclosing_symbol: enclosing.to_string(),
        });
    }
}

/// True for Rust items that are test-only: `#[test]` functions and `#[cfg(test)]` / `mod tests`.
fn is_test_scope(node: Node<'_>, bytes: &[u8]) -> bool {
    match node.kind() {
        "function_item" | "mod_item" => {}
        _ => return false,
    }
    if node.kind() == "mod_item"
        && node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(bytes).ok())
            .is_some_and(|n| n == "tests" || n == "test")
    {
        return true;
    }
    let mut prev = node.prev_sibling();
    while let Some(p) = prev {
        if p.kind() != "attribute_item" {
            break;
        }
        let text = p.utf8_text(bytes).unwrap_or("");
        if text.contains("test") {
            return true;
        }
        prev = p.prev_sibling();
    }
    false
}

/// Harvests up to `max_mutants` high-signal boundary and logic mutations restricted strictly
/// to `modified_line_ranges` (1-indexed, inclusive).
pub fn harvest_diff_mutants(
    file_path: &Path,
    source_code: &str,
    tree: &tree_sitter::Tree,
    modified_line_ranges: &[Range<usize>],
    max_mutants: usize,
) -> Vec<MutantCandidate> {
    let mut walk = Walk {
        bytes: source_code.as_bytes(),
        file: file_path,
        ranges: modified_line_ranges,
        max: max_mutants,
        out: Vec::new(),
    };
    walk.visit(tree.root_node(), "<root>");
    walk.out
}

/// Splices every mutant into `source`, highest `start_byte` first so lower offsets stay valid.
/// Fails (without partial output) on stale offsets, mismatched original text or overlap.
pub fn splice_descending(source: &str, mutants: &[&MutantCandidate]) -> Result<String> {
    let mut ordered: Vec<&MutantCandidate> = mutants.to_vec();
    ordered.sort_by_key(|m| std::cmp::Reverse(m.start_byte));
    let mut out = source.to_string();
    let mut floor = usize::MAX;
    for m in ordered {
        if m.start_byte > m.end_byte || m.end_byte > source.len() {
            bail!("mutant {} has out-of-range bytes", m.id);
        }
        if m.end_byte > floor {
            bail!("mutant {} overlaps another mutant", m.id);
        }
        match source.get(m.start_byte..m.end_byte) {
            Some(orig) if orig == m.original_text => {}
            _ => bail!(
                "mutant {} is stale: source no longer holds `{}` at {}..{}",
                m.id,
                m.original_text,
                m.start_byte,
                m.end_byte
            ),
        }
        out.replace_range(m.start_byte..m.end_byte, &m.replacement_text);
        floor = m.start_byte;
    }
    Ok(out)
}

/// Parses `git diff -U0` output into new-side changed line ranges per file (1-indexed,
/// inclusive). Pure deletions (zero new lines) and deleted files are skipped.
pub fn parse_diff_ranges(diff: &str) -> BTreeMap<PathBuf, Vec<Range<usize>>> {
    let mut map: BTreeMap<PathBuf, Vec<Range<usize>>> = BTreeMap::new();
    let mut current: Option<PathBuf> = None;
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            current = if rest == "/dev/null" {
                None
            } else {
                Some(PathBuf::from(rest.strip_prefix("b/").unwrap_or(rest)))
            };
        } else if line.starts_with("@@") {
            let Some(file) = &current else { continue };
            if let Some(r) = parse_hunk_new_range(line) {
                map.entry(file.clone()).or_default().push(r);
            }
        }
    }
    map
}

fn parse_hunk_new_range(header: &str) -> Option<Range<usize>> {
    let plus = header.split_whitespace().find(|t| t.starts_with('+'))?;
    let spec = plus.trim_start_matches('+');
    let (start, count) = match spec.split_once(',') {
        Some((s, c)) => (s.parse::<usize>().ok()?, c.parse::<usize>().ok()?),
        None => (spec.parse::<usize>().ok()?, 1),
    };
    if count == 0 {
        return None;
    }
    Some(start..start + count - 1)
}

/// Concrete advice for the test that would kill a surviving mutant.
pub fn kill_hint(m: &MutantCandidate) -> String {
    match &m.operator {
        MutationOperator::RelationalBoundary { original, mutated } => format!(
            "assert the exact boundary: operands equal (`{original}` vs `{mutated}` differ only there), plus one either side"
        ),
        MutationOperator::EqualityInversion { original, .. } => format!(
            "assert both an equal pair and an unequal pair around `{original}`"
        ),
        MutationOperator::LogicalConnector { original, mutated } => format!(
            "assert a case where exactly one operand is true so `{original}` and `{mutated}` disagree"
        ),
        MutationOperator::ArithmeticSign { .. } => {
            "assert with a non-zero second operand and check the sign of the result".to_string()
        }
        MutationOperator::GuardConditionBypass => {
            "assert the input that should trigger the guard".to_string()
        }
        MutationOperator::BooleanReturnFlip { .. } => {
            "assert the returned boolean for both outcomes".to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::get_language;
    use scout_core::Lang;

    fn span(a: usize, b: usize) -> Vec<Range<usize>> {
        std::iter::once(a..b).collect()
    }

    fn parse(src: &str) -> tree_sitter::Tree {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&get_language(Lang::Rust).unwrap()).unwrap();
        p.parse(src, None).unwrap()
    }

    const SRC: &str = "fn gate(x: i32) -> bool {\n    x >= 5\n}\n\nfn other(a: bool, b: bool) -> bool {\n    a && b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        assert!(1 < 2);\n        let _ = 3 > 2;\n    }\n}\n";

    #[test]
    fn mutates_only_modified_lines() {
        let tree = parse(SRC);
        let all = harvest_diff_mutants(Path::new("a.rs"), SRC, &tree, &span(1, 20), 10);
        assert_eq!(all.len(), 2, "test module must be skipped: {all:?}");
        let only_gate = harvest_diff_mutants(Path::new("a.rs"), SRC, &tree, &span(2, 2), 10);
        assert_eq!(only_gate.len(), 1);
        assert_eq!(only_gate[0].original_text, ">=");
        assert_eq!(only_gate[0].replacement_text, ">");
        assert_eq!(only_gate[0].enclosing_symbol, "gate");
        assert_eq!((only_gate[0].line, only_gate[0].column), (2, 7));
        assert!(harvest_diff_mutants(Path::new("a.rs"), SRC, &tree, &span(1, 1), 10).is_empty());
    }

    #[test]
    fn respects_max_mutants() {
        let tree = parse(SRC);
        assert_eq!(
            harvest_diff_mutants(Path::new("a.rs"), SRC, &tree, &span(1, 20), 1).len(),
            1
        );
    }

    #[test]
    fn descending_splice_keeps_offsets_valid() {
        let src = "fn f(a: i32, b: i32) -> bool { a < 1 && b >= 2 }\n";
        let tree = parse(src);
        let ms = harvest_diff_mutants(Path::new("a.rs"), src, &tree, &span(1, 1), 10);
        assert_eq!(ms.len(), 3);
        let refs: Vec<&MutantCandidate> = ms.iter().collect();
        // Replacement lengths differ ("<" -> "<=", "&&" -> "||", ">=" -> ">"); order must not matter.
        let out = splice_descending(src, &refs).unwrap();
        assert_eq!(out, "fn f(a: i32, b: i32) -> bool { a <= 1 || b > 2 }\n");
        let mut rev = refs.clone();
        rev.reverse();
        assert_eq!(splice_descending(src, &rev).unwrap(), out);
    }

    #[test]
    fn splice_rejects_stale_and_overlapping() {
        let src = "fn f(a: i32) -> bool { a < 1 }\n";
        let tree = parse(src);
        let ms = harvest_diff_mutants(Path::new("a.rs"), src, &tree, &span(1, 1), 10);
        assert!(splice_descending("fn f(a: i32) -> bool { a > 1 }\n", &[&ms[0]]).is_err());
        assert!(splice_descending(src, &[&ms[0], &ms[0]]).is_err());
    }

    #[test]
    fn parses_unified_zero_context_diff() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -3,0 +4,2 @@ fn x\n+a\n+b\n@@ -9 +11 @@\n-c\n+d\n@@ -20,2 +21,0 @@\n-gone\n-gone\ndiff --git a/old.rs b/old.rs\n--- a/old.rs\n+++ /dev/null\n@@ -1,3 +0,0 @@\n";
        let m = parse_diff_ranges(diff);
        assert_eq!(m.len(), 1);
        assert_eq!(m[Path::new("src/a.rs")], vec![4..5, 11..11]);
    }
}
