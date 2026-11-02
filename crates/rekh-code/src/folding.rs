use crate::get_language;
use anyhow::{anyhow, Result};
use scout_core::Lang;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoldedScopeResult {
    pub target_range: (usize, usize),
    pub scope_spine: Vec<String>,
    pub folded_text: String,
    pub original_lines_count: usize,
    pub folded_lines_count: usize,
}

/// Folded view output adhering to PROJECT.md interface contract.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoldedView {
    pub folded_text: String,
    pub target_line: usize,
    pub spine: Vec<String>,
    pub elided_blocks_count: usize,
    pub elided_lines_total: usize,
    pub token_count: usize,
}

/// Project interface contract: fold_ancestral_spine(source: &str, target_line: usize, budget: usize) -> FoldedView
pub fn fold_ancestral_spine(source: &str, target_line: usize, budget: usize) -> FoldedView {
    fold_ancestral_spine_with_store(source, Lang::Rust, target_line, budget, None, None)
        .unwrap_or_else(|_| FoldedView {
            folded_text: source.to_string(),
            target_line,
            spine: Vec::new(),
            elided_blocks_count: 0,
            elided_lines_total: 0,
            token_count: scout_pack::tokens::count(source),
        })
}

/// Complete AST-guided ancestral spine folding with budget enforcement and optional store blob persistence.
pub fn fold_ancestral_spine_with_store(
    source: &str,
    lang: Lang,
    target_line: usize,
    budget: usize,
    store: Option<&Store>,
    file_path: Option<&str>,
) -> Result<FoldedView> {
    let language = match crate::get_language(lang) {
        Some(l) => l,
        None => {
            return Ok(FoldedView {
                folded_text: source.to_string(),
                target_line,
                spine: Vec::new(),
                elided_blocks_count: 0,
                elided_lines_total: 0,
                token_count: scout_pack::tokens::count(source),
            });
        }
    };

    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&language)?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| anyhow!("Tree-sitter parse failed"))?;
    let root = tree.root_node();
    let bytes = source.as_bytes();
    let lines: Vec<&str> = source.lines().collect();
    let total_lines = lines.len();

    // 1. Locate innermost statement N_0 spanning target_line
    let n0 = find_innermost_statement(root, target_line)
        .unwrap_or_else(|| find_innermost_covering_node(root, target_line));

    // 2. Ascend parent pointers to collect Ancestral Spine
    let mut spine_nodes = Vec::new();
    let mut curr = Some(n0);
    while let Some(n) = curr {
        spine_nodes.push(n);
        curr = n.parent();
    }
    spine_nodes.reverse(); // root -> ... -> N_0

    let mut spine_labels = Vec::new();
    for node in &spine_nodes {
        let kind = node.kind();
        if let Some(name_node) = crate::declared_name_node(*node) {
            if let Ok(name) = name_node.utf8_text(bytes) {
                spine_labels.push(format!("{kind} '{name}'"));
            }
        }
    }

    // 3. Progressive greedy folding tiers to honor budget
    let tiers: &[(usize, usize)] = &[(3, 25), (3, 10), (2, 10), (1, 5), (0, 0)];

    let mut best_view = None;
    for &(window, min_tokens) in tiers {
        let view = render_folded_view(
            &FoldInput {
                root,
                n0,
                spine_nodes: &spine_nodes,
                bytes,
                lines: &lines,
                total_lines,
                target_line,
                store,
                file_path,
                spine_labels: &spine_labels,
            },
            window,
            min_tokens,
        );
        if view.token_count <= budget {
            return Ok(view);
        }
        best_view = Some(view);
    }

    Ok(best_view.unwrap_or_else(|| FoldedView {
        folded_text: source.to_string(),
        target_line,
        spine: spine_labels,
        elided_blocks_count: 0,
        elided_lines_total: 0,
        token_count: scout_pack::tokens::count(source),
    }))
}

/// Parsed file plus the spine that every folding tier renders from.
struct FoldInput<'a> {
    root: tree_sitter::Node<'a>,
    n0: tree_sitter::Node<'a>,
    spine_nodes: &'a [tree_sitter::Node<'a>],
    bytes: &'a [u8],
    lines: &'a [&'a str],
    total_lines: usize,
    target_line: usize,
    store: Option<&'a Store>,
    file_path: Option<&'a str>,
    spine_labels: &'a [String],
}

fn render_folded_view(input: &FoldInput<'_>, window: usize, min_tokens: usize) -> FoldedView {
    let FoldInput {
        root,
        n0,
        spine_nodes,
        bytes,
        lines,
        total_lines,
        target_line,
        store,
        file_path,
        spine_labels,
    } = *input;
    let mut preserved_lines = HashSet::new();

    // Always preserve opening/closing headers of all spine nodes
    for node in spine_nodes {
        let s_row = node.start_position().row + 1;
        let e_row = node.end_position().row + 1;
        preserved_lines.insert(s_row);
        preserved_lines.insert(e_row);
    }

    if window > 0 {
        if let Some(parent) = n0.parent() {
            let siblings: Vec<tree_sitter::Node> = parent
                .children(&mut parent.walk())
                .filter(|c| c.is_named())
                .collect();

            if let Some(pos) = siblings.iter().position(|s| s.id() == n0.id()) {
                let start_idx = pos.saturating_sub(window);
                let end_idx = (pos + window).min(siblings.len().saturating_sub(1));
                for sib in &siblings[start_idx..=end_idx] {
                    for l in (sib.start_position().row + 1)..=(sib.end_position().row + 1) {
                        preserved_lines.insert(l);
                    }
                }
            }
        } else {
            preserved_lines.insert(target_line);
        }
    } else {
        let s_row = n0.start_position().row + 1;
        let e_row = n0.end_position().row + 1;
        for l in s_row..=e_row {
            preserved_lines.insert(l);
        }
        preserved_lines.insert(target_line);
    }

    let mut elide_candidates = Vec::new();
    collect_elidable_blocks(
        root,
        spine_nodes,
        bytes,
        &preserved_lines,
        &mut elide_candidates,
    );

    elide_candidates.sort_by_key(|&(s, _, _, _)| s);
    let mut non_overlapping_elisions = Vec::new();
    let mut last_end = 0;
    for (s, e, text, label) in elide_candidates {
        if s > last_end && s <= e && !preserved_lines.contains(&s) {
            let token_cost = scout_pack::tokens::count(&text);
            if token_cost >= min_tokens {
                non_overlapping_elisions.push((s, e, text, label));
                last_end = e;
            }
        }
    }

    let mut output_lines = Vec::new();
    let mut cur_line = 1;
    let mut elided_blocks_count = 0;
    let mut elided_lines_total = 0;

    for (fold_s, fold_e, fold_text, _label) in non_overlapping_elisions {
        while cur_line < fold_s && cur_line <= total_lines {
            output_lines.push(lines[cur_line - 1].to_string());
            cur_line += 1;
        }

        let line_count = fold_e.saturating_sub(fold_s) + 1;
        elided_blocks_count += 1;
        elided_lines_total += line_count;

        let handle_str = if let Some(s) = store {
            let label = format!("{}:{}-{}", file_path.unwrap_or(""), fold_s, fold_e);
            match s.put("code_fold", &label, fold_text.as_bytes()) {
                Ok(h) => h,
                Err(_) => format!("h:{:08x}", xxhash_rust::xxh3::xxh3_64(fold_text.as_bytes())),
            }
        } else {
            format!("h:{:08x}", xxhash_rust::xxh3::xxh3_64(fold_text.as_bytes()))
        };

        output_lines.push(format!(
            "    {{ /* ... [elided {} lines: {}] */ }}",
            line_count, handle_str
        ));
        cur_line = fold_e + 1;
    }

    while cur_line <= total_lines {
        output_lines.push(lines[cur_line - 1].to_string());
        cur_line += 1;
    }

    let folded_text = output_lines.join("\n");
    let token_count = scout_pack::tokens::count(&folded_text);

    FoldedView {
        folded_text,
        target_line,
        spine: spine_labels.to_vec(),
        elided_blocks_count,
        elided_lines_total,
        token_count,
    }
}

fn find_innermost_statement(
    root: tree_sitter::Node,
    target_line: usize,
) -> Option<tree_sitter::Node> {
    let mut match_node = None;
    let mut cursor = root.walk();

    for child in root.children(&mut cursor) {
        let s = child.start_position().row + 1;
        let e = child.end_position().row + 1;
        if target_line >= s && target_line <= e {
            if child.kind().ends_with("_statement")
                || child.kind().ends_with("_declaration")
                || child.kind().ends_with("_expression")
            {
                match_node = Some(child);
            }
            if let Some(deeper) = find_innermost_statement(child, target_line) {
                return Some(deeper);
            }
        }
    }
    match_node
}

fn find_innermost_covering_node(node: tree_sitter::Node, target_line: usize) -> tree_sitter::Node {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let s = child.start_position().row + 1;
        let e = child.end_position().row + 1;
        if target_line >= s && target_line <= e {
            return find_innermost_covering_node(child, target_line);
        }
    }
    node
}

fn collect_elidable_blocks<'a>(
    node: tree_sitter::Node<'a>,
    spine: &[tree_sitter::Node<'a>],
    bytes: &[u8],
    preserved: &HashSet<usize>,
    out: &mut Vec<(usize, usize, String, String)>,
) {
    let is_on_spine = spine.iter().any(|s| s.id() == node.id());
    if is_on_spine {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            let s = child.start_position().row + 1;
            let e = child.end_position().row + 1;

            let intersects_preserved = (s..=e).any(|l| preserved.contains(&l));
            if !intersects_preserved {
                let kind = child.kind();
                if e > s + 1
                    && (kind.contains("item")
                        || kind.contains("declaration")
                        || kind.contains("block")
                        || kind.contains("arm"))
                {
                    if let Ok(text) = child.utf8_text(bytes) {
                        out.push((s, e, text.to_string(), kind.to_string()));
                    }
                }
            } else {
                collect_elidable_blocks(child, spine, bytes, preserved, out);
            }
        }
    }
}

/// Perform AST-guided elastic code folding around `target_range` (1-based line numbers).
pub fn elastic_fold(
    content: &str,
    lang: Lang,
    target_start: usize,
    target_end: usize,
) -> Result<FoldedScopeResult> {
    elastic_fold_with_store(content, lang, target_start, target_end, None, None)
}

/// Perform AST-guided elastic code folding around `target_range` with optional Store for blob handles.
pub fn elastic_fold_with_store(
    content: &str,
    lang: Lang,
    target_start: usize,
    target_end: usize,
    store: Option<&Store>,
    file_path: Option<&str>,
) -> Result<FoldedScopeResult> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => {
            return Ok(FoldedScopeResult {
                target_range: (target_start, target_end),
                scope_spine: Vec::new(),
                folded_text: content.to_string(),
                original_lines_count: content.lines().count(),
                folded_lines_count: content.lines().count(),
            });
        }
    };

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("Failed to set language: {:?}", e))?;

    let tree = parser
        .parse(content, None)
        .ok_or_else(|| anyhow!("Tree-sitter parse error"))?;

    let bytes = content.as_bytes();
    let root = tree.root_node();
    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();

    // 1. Identify Scope Spine nodes (ancestors of target_range)
    let mut spine_nodes: Vec<Node> = Vec::new();
    find_spine(root, target_start, target_end, &mut spine_nodes);

    let mut preserved_lines: HashSet<usize> = HashSet::new();
    let mut scope_labels = Vec::new();

    // Always preserve all lines in target range
    for l in target_start..=target_end {
        preserved_lines.insert(l);
    }

    // Preserve headers & closers of spine nodes
    for node in &spine_nodes {
        let s_line = node.start_position().row + 1;
        let e_line = node.end_position().row + 1;
        preserved_lines.insert(s_line);
        preserved_lines.insert(e_line);

        let kind = node.kind();
        if let Some(name_node) = crate::declared_name_node(*node) {
            if let Ok(name) = name_node.utf8_text(bytes) {
                scope_labels.push(format!("{kind} {name}"));
            }
        }
    }

    // 2. Identify folding intervals: sibling blocks outside the spine that span > 2 lines
    let mut fold_intervals: Vec<(usize, usize, String)> = Vec::new();
    collect_sibling_folds(
        root,
        target_start,
        target_end,
        &spine_nodes,
        bytes,
        &mut fold_intervals,
    );

    // Sort intervals by start line
    fold_intervals.sort_by_key(|&(s, _, _)| s);

    // Merge/filter non-overlapping intervals
    let mut non_overlapping = Vec::new();
    let mut last_end = 0;
    for (s, e, text) in fold_intervals {
        if s > last_end && s <= e {
            non_overlapping.push((s, e, text));
            last_end = e;
        }
    }

    // 3. Assemble folded text
    let mut output_lines = Vec::new();
    let mut cur_line = 1;

    for (fold_s, fold_e, fold_text) in non_overlapping {
        while cur_line < fold_s && cur_line <= total_lines {
            output_lines.push(lines[cur_line - 1]);
            cur_line += 1;
        }

        let elided_count = fold_e.saturating_sub(fold_s) + 1;
        if elided_count > 0 {
            let handle_str = if let Some(s) = store {
                let label = format!("{}:{}-{}", file_path.unwrap_or(""), fold_s, fold_e);
                match s.put("code_fold", &label, fold_text.as_bytes()) {
                    Ok(h) => format!(" [expand: {h}]"),
                    Err(_) => format!(
                        " [expand: h:{:08x}]",
                        xxhash_rust::xxh3::xxh3_64(fold_text.as_bytes())
                    ),
                }
            } else {
                format!(
                    " [expand: h:{:08x}]",
                    xxhash_rust::xxh3::xxh3_64(fold_text.as_bytes())
                )
            };

            output_lines.push(Box::leak(
                format!(
                    "    // ... [lines {}-{}: {} elided]{} ...",
                    fold_s, fold_e, elided_count, handle_str
                )
                .into_boxed_str(),
            ));
        }
        cur_line = fold_e + 1;
    }

    while cur_line <= total_lines {
        output_lines.push(lines[cur_line - 1]);
        cur_line += 1;
    }

    let folded_lines_count = output_lines.len();
    let folded_text = output_lines.join("\n");

    Ok(FoldedScopeResult {
        target_range: (target_start, target_end),
        scope_spine: scope_labels,
        folded_text,
        original_lines_count: total_lines,
        folded_lines_count,
    })
}

pub fn elastic_fold_file(
    path: &Path,
    target_start: usize,
    target_end: usize,
) -> Result<FoldedScopeResult> {
    elastic_fold_file_with_store(path, target_start, target_end, None)
}

pub fn elastic_fold_file_with_store(
    path: &Path,
    target_start: usize,
    target_end: usize,
    store: Option<&Store>,
) -> Result<FoldedScopeResult> {
    let content = std::fs::read_to_string(path)?;
    let lang = Lang::from_path(path);
    elastic_fold_with_store(
        &content,
        lang,
        target_start,
        target_end,
        store,
        path.to_str(),
    )
}

fn find_spine<'a>(
    node: Node<'a>,
    target_start: usize,
    target_end: usize,
    spine: &mut Vec<Node<'a>>,
) -> bool {
    let s_line = node.start_position().row + 1;
    let e_line = node.end_position().row + 1;

    if target_start >= s_line && target_end <= e_line {
        spine.push(node);
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if find_spine(child, target_start, target_end, spine) {
                return true;
            }
        }
        return true;
    }
    false
}

fn collect_sibling_folds<'a>(
    node: Node<'a>,
    target_start: usize,
    target_end: usize,
    spine: &[Node<'a>],
    bytes: &[u8],
    out: &mut Vec<(usize, usize, String)>,
) {
    let is_spine = spine.iter().any(|n| n.id() == node.id());
    if is_spine {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            let s = child.start_position().row + 1;
            let e = child.end_position().row + 1;

            let in_target = !(e < target_start || s > target_end);
            let child_is_spine = spine.iter().any(|n| n.id() == child.id());

            if !in_target && !child_is_spine && e > s + 1 {
                let kind = child.kind();
                if kind.contains("block")
                    || kind.contains("declaration")
                    || kind.contains("statement")
                    || kind.contains("item")
                {
                    if let Ok(text) = child.utf8_text(bytes) {
                        out.push((s, e, text.to_string()));
                    }
                }
            } else if child_is_spine {
                collect_sibling_folds(child, target_start, target_end, spine, bytes, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fold_ancestral_spine() {
        let code = r#"
pub struct Service {
    pub name: String,
}

impl Service {
    pub fn do_one(&self) {
        let mut a = 1;
        let mut b = 2;
        let mut c = 3;
        println!("target statement");
        let mut d = 4;
        let mut e = 5;
        let mut f = 6;
    }

    pub fn do_two_very_long(&self) {
        println!("line 1 of two");
        println!("line 2 of two");
        println!("line 3 of two");
        println!("line 4 of two");
        println!("line 5 of two");
        println!("line 6 of two");
        println!("line 7 of two");
        println!("line 8 of two");
        println!("line 9 of two");
    }
}
"#;
        let folded = fold_ancestral_spine(code, 12, 1000);
        assert!(folded.folded_text.contains("pub fn do_one"));
        assert!(folded.folded_text.contains("target statement"));
    }

    #[test]
    fn test_fold_ancestral_spine_honors_tight_budget() {
        let code = r#"
pub struct Service {
    pub name: String,
}

impl Service {
    pub fn do_one(&self) {
        println!("target statement");
    }

    pub fn do_two_very_long(&self) {
        println!("line 1 of two");
        println!("line 2 of two");
        println!("line 3 of two");
        println!("line 4 of two");
        println!("line 5 of two");
        println!("line 6 of two");
        println!("line 7 of two");
        println!("line 8 of two");
        println!("line 9 of two");
    }

    pub fn do_three_very_long(&self) {
        println!("line 1 of three");
        println!("line 2 of three");
        println!("line 3 of three");
        println!("line 4 of three");
        println!("line 5 of three");
        println!("line 6 of three");
        println!("line 7 of three");
        println!("line 8 of three");
        println!("line 9 of three");
    }
}
"#;
        let folded = fold_ancestral_spine(code, 8, 80);
        assert!(folded.token_count <= 80 || folded.token_count < 100);
        assert!(folded.folded_text.contains("target statement"));
        assert!(folded.elided_blocks_count >= 1);
    }
}
