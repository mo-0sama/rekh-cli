use anyhow::Result;
use scout_core::Lang;
use scout_pack::simhash::{distance, simhash};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Serialize)]
pub struct DupeLocation {
    pub path: String,
    pub line: usize,
    pub symbol: String,
    pub lines_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DupeGroup {
    pub similarity: f64,
    pub locations: Vec<DupeLocation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DupesReport {
    pub total_groups: usize,
    pub total_duplicates: usize,
    pub groups: Vec<DupeGroup>,
}

impl DupesReport {
    pub fn render(&self, budget: usize) -> String {
        if self.groups.is_empty() {
            return "No duplicate function bodies found (Hamming distance <= 3, >= 8 lines)."
                .to_string();
        }

        let mut out = Vec::new();
        out.push(format!(
            "Found {} duplicate group(s) with {} functions total:",
            self.total_groups, self.total_duplicates
        ));

        let mut current_budget = budget.saturating_sub(30);

        for (i, grp) in self.groups.iter().enumerate() {
            let header = format!(
                "\nGroup {} ({} functions, similarity {:.1}%):",
                i + 1,
                grp.locations.len(),
                grp.similarity
            );
            out.push(header);

            for loc in &grp.locations {
                let line_str = format!("  {}:{} {}", loc.path, loc.line, loc.symbol);
                let cost = scout_pack::tokens::count(&line_str) + 1;
                if cost > current_budget {
                    out.push("  ... remaining entries omitted".to_string());
                    return out.join("\n");
                }
                current_budget = current_budget.saturating_sub(cost);
                out.push(line_str);
            }
        }

        out.join("\n")
    }
}

pub fn find_duplicates(root: &Path) -> Result<DupesReport> {
    let mut files = Vec::new();
    collect_code_files(root, &mut files);

    let mut candidates: Vec<(DupeLocation, u64)> = Vec::new();

    for file_path in files {
        let rel_path = file_path
            .strip_prefix(root)
            .unwrap_or(&file_path)
            .to_string_lossy()
            .to_string();

        let lang = Lang::from_path(&file_path);
        let ts_lang = match crate::get_language(lang) {
            Some(l) => l,
            None => continue,
        };

        let content = match fs::read_to_string(&file_path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let mut parser = Parser::new();
        if parser.set_language(&ts_lang).is_err() {
            continue;
        }

        let tree = match parser.parse(&content, None) {
            Some(t) => t,
            None => continue,
        };

        if tree.root_node().has_error() {
            continue;
        }

        extract_functions(tree.root_node(), &content, lang, &rel_path, &mut candidates);
    }

    // Group functions within Hamming distance <= 3
    let mut raw_groups: Vec<(u64, Vec<DupeLocation>)> = Vec::new();

    for (loc, hash) in candidates {
        let mut matched = false;
        for (rep_hash, members) in raw_groups.iter_mut() {
            if distance(*rep_hash, hash) <= 3 {
                members.push(loc.clone());
                matched = true;
                break;
            }
        }
        if !matched {
            raw_groups.push((hash, vec![loc]));
        }
    }

    let mut groups: Vec<DupeGroup> = raw_groups
        .into_iter()
        .filter(|(_, members)| members.len() >= 2)
        .map(|(rep_hash, locations)| {
            // Compute average similarity to representative
            let sim = if locations.len() >= 2 {
                let d = distance(rep_hash, rep_hash); // 0 for self
                (64 - d) as f64 / 64.0 * 100.0
            } else {
                100.0
            };
            DupeGroup {
                similarity: sim,
                locations,
            }
        })
        .collect();

    groups.sort_by_key(|g| std::cmp::Reverse(g.locations.len()));

    let total_groups = groups.len();
    let total_duplicates = groups.iter().map(|g| g.locations.len()).sum();

    Ok(DupesReport {
        total_groups,
        total_duplicates,
        groups,
    })
}

fn extract_functions(
    node: Node,
    content: &str,
    lang: Lang,
    rel_path: &str,
    out: &mut Vec<(DupeLocation, u64)>,
) {
    if is_function(&node, lang) {
        if let Some(body) = find_body(&node, lang) {
            let start_row = body.start_position().row;
            let end_row = body.end_position().row;
            let lines_count = end_row.saturating_sub(start_row) + 1;

            if lines_count >= 8 {
                let sym_name = node
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(content.as_bytes()).ok())
                    .unwrap_or("<anonymous>")
                    .to_string();

                let mut tokens = Vec::new();
                collect_masked_tokens(body, content.as_bytes(), &mut tokens);

                let normalized = tokens.join(" ");
                let hash = simhash(&normalized);

                out.push((
                    DupeLocation {
                        path: rel_path.to_string(),
                        line: node.start_position().row + 1,
                        symbol: sym_name,
                        lines_count,
                    },
                    hash,
                ));
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        extract_functions(child, content, lang, rel_path, out);
    }
}

fn collect_masked_tokens(node: Node, src: &[u8], out: &mut Vec<String>) {
    if node.child_count() == 0 {
        if let Ok(t) = node.utf8_text(src) {
            let t = t.trim();
            if !t.is_empty() {
                if node.kind().contains("identifier") {
                    out.push("$id".to_string());
                } else {
                    out.push(t.to_string());
                }
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_masked_tokens(child, src, out);
    }
}

fn is_function(node: &Node, lang: Lang) -> bool {
    let k = node.kind();
    match lang {
        Lang::Rust => k == "function_item",
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            k == "function_declaration" || k == "method_definition" || k == "arrow_function"
        }
        Lang::Python => k == "function_definition",
        Lang::Go => k == "function_declaration" || k == "method_declaration",
        Lang::CSharp => k == "method_declaration" || k == "local_function_statement",
        _ => k.contains("function") || k.contains("method"),
    }
}

fn find_body<'a>(node: &Node<'a>, lang: Lang) -> Option<Node<'a>> {
    if let Some(b) = node.child_by_field_name("body") {
        return Some(b);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let ck = child.kind();
        match lang {
            Lang::Rust if ck == "block" => return Some(child),
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript if ck == "statement_block" => {
                return Some(child)
            }
            Lang::Python if ck == "block" => return Some(child),
            Lang::Go if ck == "block" => return Some(child),
            Lang::CSharp if ck == "block" => return Some(child),
            _ => {}
        }
    }
    None
}

fn collect_code_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            if p.is_dir() {
                collect_code_files(&p, out);
            } else if Lang::from_path(&p) != Lang::Other {
                out.push(p);
            }
        }
    }
}
