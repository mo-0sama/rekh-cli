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

/// Perform AST-guided elastic code folding around `target_range` (1-based line numbers).
/// Preserves the scope spine (module, class, method, enclosing control blocks),
/// keeps target lines verbatim, and folds unrelated sibling branches.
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
            // Fallback for unsupported languages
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

    // Filter overlapping intervals
    fold_intervals.sort_by_key(|&(s, _, _)| s);
    let mut clean_folds: Vec<(usize, usize, String)> = Vec::new();
    let mut last_end = 0;
    for (s, e, label) in fold_intervals {
        if s > last_end && s < e && !preserved_lines.contains(&s) {
            clean_folds.push((s, e, label));
            last_end = e;
        }
    }

    // 3. Assemble folded view
    let mut output_lines = Vec::new();
    let mut cur_line = 1;

    for (fold_s, fold_e, fold_label) in clean_folds {
        while cur_line < fold_s && cur_line <= total_lines {
            output_lines.push(lines[cur_line - 1].to_string());
            cur_line += 1;
        }

        let elided_count = fold_e.saturating_sub(fold_s) + 1;
        if elided_count > 0 {
            let handle_str = if let Some(s) = store {
                let folded_content = lines[fold_s - 1..=fold_e - 1].join("\n");
                let label = format!("{}:{}-{}", file_path.unwrap_or(""), fold_s, fold_e);
                match s.put("code_fold", &label, folded_content.as_bytes()) {
                    Ok(h) => format!(" [expand: {h}]"),
                    Err(_) => String::new(),
                }
            } else {
                String::new()
            };

            output_lines.push(format!(
                "    // ... [lines {}-{}: {} elided ({})]{} ...",
                fold_s, fold_e, elided_count, fold_label, handle_str
            ));
        }
        cur_line = fold_e + 1;
    }

    while cur_line <= total_lines {
        output_lines.push(lines[cur_line - 1].to_string());
        cur_line += 1;
    }

    let folded_text = output_lines.join("\n");
    let folded_lines_count = output_lines.len();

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
    let path_str = path.to_string_lossy();
    elastic_fold_with_store(
        &content,
        lang,
        target_start,
        target_end,
        store,
        Some(&path_str),
    )
}

fn find_spine<'a>(node: Node<'a>, target_s: usize, target_e: usize, spine: &mut Vec<Node<'a>>) {
    let n_s = node.start_position().row + 1;
    let n_e = node.end_position().row + 1;

    if target_s >= n_s && target_e <= n_e {
        spine.push(node);
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            find_spine(child, target_s, target_e, spine);
        }
    }
}

fn collect_sibling_folds<'a>(
    node: Node<'a>,
    target_s: usize,
    target_e: usize,
    spine: &[Node<'a>],
    bytes: &[u8],
    folds: &mut Vec<(usize, usize, String)>,
) {
    let _n_s = node.start_position().row + 1;
    let _n_e = node.end_position().row + 1;

    // If node is inside spine, check its children
    let is_on_spine = spine.iter().any(|s| s.id() == node.id());
    if is_on_spine {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            let c_s = child.start_position().row + 1;
            let c_e = child.end_position().row + 1;

            // Child does not intersect target range
            if c_e < target_s || c_s > target_e {
                let kind = child.kind();
                if c_e > c_s + 1
                    && (kind.contains("item")
                        || kind.contains("declaration")
                        || kind.contains("arm")
                        || kind.contains("branch")
                        || kind.contains("block"))
                {
                    let label = crate::declared_name_node(child)
                        .and_then(|n| n.utf8_text(bytes).ok())
                        .map(|name| format!("{kind} '{name}'"))
                        .unwrap_or_else(|| kind.to_string());
                    folds.push((c_s, c_e, label));
                }
            } else {
                collect_sibling_folds(child, target_s, target_e, spine, bytes, folds);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_elastic_fold_rust() {
        let code = r#"
pub struct Service {
    pub name: String,
}

impl Service {
    pub fn helper_one(&self) -> bool {
        let mut x = 1;
        x += 2;
        x > 0
    }

    pub fn target_method(&self, flag: bool) -> Result<(), ()> {
        let a = 10;
        if flag {
            println!("target line");
        }
        Ok(())
    }

    pub fn helper_two(&self) -> bool {
        let y = 10;
        y < 100
    }
}
"#;
        let res = elastic_fold(code, Lang::Rust, 16, 18).unwrap();
        // target_method body is preserved
        assert!(res.folded_text.contains("println!(\"target line\");"));
        // helper_one or helper_two are folded
        assert!(res.folded_text.contains("elided"));
        assert!(res.folded_lines_count < res.original_lines_count);
    }
}
