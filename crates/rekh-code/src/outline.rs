use crate::get_language;
use crate::graph::RefGraph;
use crate::map::pagerank;
use anyhow::{anyhow, Context, Result};
use ignore::WalkBuilder;
use rekh_core::Lang;
use rekh_pack::tokens;
use rekh_store::{handle_for, Store};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutlineFileResult {
    pub path: String,
    pub text: String,
    pub tokens: usize,
    pub handles_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutlineDirResult {
    pub path: String,
    pub text: String,
    pub total_tokens: usize,
    pub total_files: usize,
    pub elided_files: usize,
    pub files: Vec<OutlineFileResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum OutlineResult {
    File(OutlineFileResult),
    Directory(OutlineDirResult),
}

impl OutlineResult {
    pub fn text(&self) -> &str {
        match self {
            OutlineResult::File(f) => &f.text,
            OutlineResult::Directory(d) => &d.text,
        }
    }

    pub fn tokens(&self) -> usize {
        match self {
            OutlineResult::File(f) => f.tokens,
            OutlineResult::Directory(d) => d.total_tokens,
        }
    }
}

struct BodyRange {
    start_byte: usize,
    end_byte: usize,
    start_row: usize,
    end_row: usize,
}

fn is_function_or_method(node: &Node, lang: Lang) -> bool {
    let kind = node.kind();
    match lang {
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
    }
}

fn find_body_child<'a>(node: Node<'a>, lang: Lang) -> Option<Node<'a>> {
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

fn find_bodies(node: Node, lang: Lang, ranges: &mut Vec<BodyRange>) {
    if is_function_or_method(&node, lang) {
        if let Some(body) = find_body_child(node, lang) {
            ranges.push(BodyRange {
                start_byte: body.start_byte(),
                end_byte: body.end_byte(),
                start_row: body.start_position().row,
                end_row: body.end_position().row,
            });
            return;
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        find_bodies(child, lang, ranges);
    }
}

/// Generate an outline for a single file: signatures only with [h:...] handles for folded bodies.
pub fn outline_file(
    file_path: &Path,
    content: &str,
    store: Option<&Store>,
    budget: usize,
) -> Result<OutlineFileResult> {
    let lang = Lang::from_path(file_path);
    let language = get_language(lang);

    let (outlined_text, handles_count) = if let Some(ts_lang) = language {
        let mut parser = Parser::new();
        if parser.set_language(&ts_lang).is_ok() {
            if let Some(tree) = parser.parse(content, None) {
                let mut ranges: Vec<BodyRange> = Vec::new();
                find_bodies(tree.root_node(), lang, &mut ranges);

                ranges.sort_by_key(|r| r.start_byte);
                let mut non_overlapping: Vec<BodyRange> = Vec::new();
                let mut last_end = 0;
                for r in ranges {
                    if r.start_byte >= last_end {
                        last_end = r.end_byte;
                        non_overlapping.push(r);
                    }
                }

                let bytes = content.as_bytes();
                let mut out = String::with_capacity(content.len());
                let mut cur = 0;
                let handles_cnt = non_overlapping.len();

                for r in non_overlapping {
                    if r.start_byte > cur {
                        if let Ok(slice) = std::str::from_utf8(&bytes[cur..r.start_byte]) {
                            out.push_str(slice);
                        }
                    }

                    let body_slice = &bytes[r.start_byte..r.end_byte];
                    let handle = if let Some(s) = store {
                        let label = format!(
                            "{}:{}-{}",
                            file_path.display(),
                            r.start_row + 1,
                            r.end_row + 1
                        );
                        s.put("code_body", &label, body_slice)
                            .unwrap_or_else(|_| handle_for(body_slice))
                    } else {
                        handle_for(body_slice)
                    };

                    let normalized_handle = if handle.starts_with("h:") {
                        handle
                    } else {
                        format!("h:{handle}")
                    };

                    if lang == Lang::Python {
                        out.push_str(&format!(" ... [{normalized_handle}]"));
                    } else {
                        out.push_str(&format!("{{ … [{normalized_handle}] }}"));
                    }
                    cur = r.end_byte;
                }

                if cur < bytes.len() {
                    if let Ok(slice) = std::str::from_utf8(&bytes[cur..]) {
                        out.push_str(slice);
                    }
                }

                (out, handles_cnt)
            } else {
                (content.to_string(), 0)
            }
        } else {
            (content.to_string(), 0)
        }
    } else {
        (content.to_string(), 0)
    };

    let (fitted_text, final_tokens) = fit_to_budget(&outlined_text, budget);

    Ok(OutlineFileResult {
        path: file_path.to_string_lossy().to_string(),
        text: fitted_text,
        tokens: final_tokens,
        handles_count,
    })
}

fn fit_to_budget(text: &str, budget: usize) -> (String, usize) {
    let tok = tokens::count(text);
    if tok <= budget {
        return (text.to_string(), tok);
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut chosen: Vec<String> = Vec::new();
    let mut current_tokens = 0;
    let mut elided_lines = 0;

    for (idx, line) in lines.iter().enumerate() {
        let line_tok = tokens::count(line) + 1;
        if current_tokens + line_tok + 15 > budget {
            elided_lines = lines.len() - idx;
            break;
        }
        chosen.push((*line).to_string());
        current_tokens += line_tok;
    }

    if elided_lines > 0 {
        chosen.push(format!(
            "// ... [{} lines elided (budget reached)]",
            elided_lines
        ));
    }

    let res = chosen.join("\n");
    let res_tok = tokens::count(&res);
    (res, res_tok)
}

/// Outline a directory: discover code files, rank by PageRank (or fallback), and accumulate outlines up to budget.
pub fn outline_dir(
    dir_path: &Path,
    root: &Path,
    store: Option<&Store>,
    budget: usize,
) -> Result<OutlineDirResult> {
    let mut file_scores: HashMap<PathBuf, f64> = HashMap::new();

    if let Some(s) = store {
        if let Ok(graph) = RefGraph::build(s.conn()) {
            if !graph.files.is_empty() {
                let ranks = pagerank(&graph, None);
                for (idx, rel_file) in graph.files.iter().enumerate() {
                    let score = ranks.get(idx).copied().unwrap_or(0.0);
                    file_scores.insert(root.join(rel_file), score);
                }
            }
        }
    }

    // Walk directory respecting .gitignore, .rekhignore, and legacy .scoutignore
    let mut walker_builder = WalkBuilder::new(dir_path);
    walker_builder.add_custom_ignore_filename(".rekhignore");
    walker_builder.add_custom_ignore_filename(".scoutignore");
    let walker = walker_builder.build();

    let mut discovered_files = Vec::new();
    for entry in walker.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_file() {
            let lang = Lang::from_path(p);
            if get_language(lang).is_some() {
                discovered_files.push(p.to_path_buf());
            }
        }
    }

    // Sort files by PageRank descending, then path ascending
    discovered_files.sort_by(|a, b| {
        let score_a = file_scores.get(a).copied().unwrap_or(0.0);
        let score_b = file_scores.get(b).copied().unwrap_or(0.0);
        score_b
            .partial_cmp(&score_a)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cmp(b))
    });

    let total_files = discovered_files.len();
    let mut files_out = Vec::new();
    let mut total_tokens = 0;
    let mut elided_files = 0;
    let mut sections = Vec::new();

    for file in discovered_files {
        if total_tokens >= budget {
            elided_files += 1;
            continue;
        }

        let content = match fs::read_to_string(&file) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let remaining_budget = budget.saturating_sub(total_tokens);
        if remaining_budget < 50 && !files_out.is_empty() {
            elided_files += 1;
            continue;
        }

        let rel_path = file.strip_prefix(root).unwrap_or(&file);
        let outline = outline_file(&file, &content, store, remaining_budget)?;

        let header = format!("// === {} ===", rel_path.display());
        let section_text = format!("{}\n{}", header, outline.text);
        let section_tokens = tokens::count(&section_text);

        if total_tokens + section_tokens > budget && !files_out.is_empty() {
            elided_files += 1;
            continue;
        }

        total_tokens += section_tokens;
        sections.push(section_text);
        files_out.push(outline);
    }

    if elided_files > 0 {
        sections.push(format!(
            "// ... [{} more files elided (budget reached)]",
            elided_files
        ));
        total_tokens = tokens::count(&sections.join("\n\n"));
    }

    let full_text = sections.join("\n\n");

    Ok(OutlineDirResult {
        path: dir_path.to_string_lossy().to_string(),
        text: full_text,
        total_tokens,
        total_files,
        elided_files,
        files: files_out,
    })
}

/// Outline target path (file or directory).
pub fn outline_target(
    target: &Path,
    root: &Path,
    store: Option<&Store>,
    budget: usize,
) -> Result<OutlineResult> {
    let candidate = if target.is_absolute() {
        target.to_path_buf()
    } else if root.join(target).exists() {
        root.join(target)
    } else if let Ok(cwd) = std::env::current_dir() {
        if cwd.join(target).exists() {
            cwd.join(target)
        } else {
            root.join(target)
        }
    } else {
        root.join(target)
    };
    if !candidate.exists() {
        return Err(anyhow!("Target path does not exist: {}", target.display()));
    }
    // Containment: the target must live under the workspace root (blocks `/etc/passwd`, `../x`).
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let resolved = candidate.canonicalize()?;
    if !resolved.starts_with(&root_canon) {
        return Err(anyhow!(
            "Target path is outside the workspace root: {}",
            target.display()
        ));
    }

    if resolved.is_file() {
        let content = fs::read_to_string(&resolved)
            .with_context(|| format!("Failed to read {}", resolved.display()))?;
        let res = outline_file(&resolved, &content, store, budget)?;
        Ok(OutlineResult::File(res))
    } else if resolved.is_dir() {
        let res = outline_dir(&resolved, root, store, budget)?;
        Ok(OutlineResult::Directory(res))
    } else {
        Err(anyhow!(
            "Target path is neither file nor directory: {}",
            target.display()
        ))
    }
}

#[cfg(test)]
mod containment_tests {
    use super::*;

    #[test]
    fn outline_target_rejects_paths_outside_root() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        fs::write(outer.path().join("secret.py"), "def s(): pass\n").unwrap();
        fs::write(root.join("ok.py"), "def ok(): pass\n").unwrap();

        let abs = outer.path().join("secret.py");
        assert!(outline_target(&abs, &root, None, 500).is_err());
        assert!(outline_target(Path::new("../secret.py"), &root, None, 500).is_err());
        assert!(outline_target(Path::new("ok.py"), &root, None, 500).is_ok());
    }
}
