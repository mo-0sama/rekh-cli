//! Git co-change & hotspot radar.
//!
//! Combines AST Cognitive Complexity $\times$ Churn to prioritize critical code paths,
//! and mines evolutionary git co-change coupling edges to alert on forgotten edits.

use anyhow::{anyhow, Result};
use ignore::WalkBuilder;
use rusqlite::Connection;
use scout_core::Lang;
use scout_store::migrations::GitCochangeEdgeRecord;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotspotEntry {
    pub file: String,
    pub cognitive_complexity: u32,
    pub commits_180d: usize,
    pub hotspot_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CochangeAlert {
    pub edited_file: String,
    pub missing_coupled_file: String,
    pub confidence: f64,
    pub lift: f64,
    pub co_commits: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HotspotReport {
    pub top_hotspots: Vec<HotspotEntry>,
    pub coupling_alerts: Vec<CochangeAlert>,
}

impl HotspotReport {
    pub fn render(&self, budget: usize) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "## 🎯 Hotspot Radar & Co-Change Coupling ({} hotspots, {} coupling alerts)",
            self.top_hotspots.len(),
            self.coupling_alerts.len()
        ));

        let mut rem_budget = budget.saturating_sub(40);

        for alert in &self.coupling_alerts {
            let item = format!(
                "- 💡 Hidden Co-Change Coupling: Editing `{}` historically requires updating `{}` ({:.0}% co-change across {} commits, Lift {:.1})",
                alert.edited_file,
                alert.missing_coupled_file,
                alert.confidence * 100.0,
                alert.co_commits,
                alert.lift
            );
            rem_budget = rem_budget.saturating_sub(scout_pack::tokens::count(&item) + 2);
            lines.push(item);
        }

        for h in &self.top_hotspots {
            let item = format!(
                "- `{}`: Hotspot Score {:.1} (Complexity {}, {} commits in 180d)",
                h.file, h.hotspot_score, h.cognitive_complexity, h.commits_180d
            );
            let cost = scout_pack::tokens::count(&item) + 2;
            if cost > rem_budget {
                lines.push("  ... [additional hotspots truncated]".to_string());
                break;
            }
            rem_budget = rem_budget.saturating_sub(cost);
            lines.push(item);
        }

        lines.join("\n")
    }
}

/// Compute AST Cognitive Complexity for a source code buffer.
pub fn compute_cognitive_complexity(content: &str, lang: Lang) -> Result<u32> {
    let language = match scout_code::get_language(lang) {
        Some(l) => l,
        None => return Ok(0),
    };

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("Failed to set language: {:?}", e))?;

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return Ok(0),
    };

    let mut score = 0;
    walk_cognitive_complexity(tree.root_node(), 0, &mut score);
    Ok(score)
}

fn walk_cognitive_complexity(node: Node, nesting_level: u32, score: &mut u32) {
    let kind = node.kind();
    let mut next_nesting = nesting_level;

    let is_else_if = (kind == "if_expression" || kind == "if_statement")
        && node
            .parent()
            .map(|p| {
                p.kind() == "else_clause"
                    || p.kind() == "else"
                    || (p.kind() == "if_statement"
                        && p.child_by_field_name("alternative") == Some(node))
            })
            .unwrap_or(false);

    let is_nesting_branch = (kind == "if_expression"
        || kind == "if_statement"
        || kind == "match_expression"
        || kind == "switch_statement"
        || kind == "for_expression"
        || kind == "for_statement"
        || kind == "while_expression"
        || kind == "while_statement"
        || kind == "loop_expression"
        || kind == "catch_clause"
        || kind == "except_clause")
        && !is_else_if;

    if is_else_if || kind == "elif_clause" {
        // SonarQube rule: `else if` receives +1 with ZERO nesting penalty and no nesting increment
        *score += 1;
        // next_nesting remains nesting_level
    } else if is_nesting_branch {
        *score += 1 + nesting_level;
        next_nesting += 1;
    } else if kind == "else_clause" {
        // Only count `else_clause` if it is a pure else (does not contain an inner if_expression)
        let has_inner_if = node
            .children(&mut node.walk())
            .any(|c| c.kind() == "if_expression" || c.kind() == "if_statement");
        if !has_inner_if {
            *score += 1;
        }
    } else if node
        .parent()
        .map(|p| p.kind() == "if_statement" && p.child_by_field_name("alternative") == Some(node))
        .unwrap_or(false)
        && kind != "if_statement"
        && kind != "if_expression"
    {
        // Pure else branch in C / JS / TS
        *score += 1;
    } else if kind == "match_arm" || kind == "case_statement" {
        *score += 1;
    } else if kind == "binary_expression" {
        let op = node
            .child_by_field_name("operator")
            .map(|c| c.kind())
            .unwrap_or("");
        if op == "&&" || op == "||" || op == "and" || op == "or" {
            *score += 1;
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_cognitive_complexity(child, next_nesting, score);
    }
}

/// Compute top hotspots across workspace: CognitiveComplexity * log2(1 + Commits_180d).
pub fn compute_hotspots(root: &Path, limit: usize) -> Result<Vec<HotspotEntry>> {
    let commit_counts = query_git_commit_counts_180d(root).unwrap_or_default();
    let mut hotspots = Vec::new();

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            let lang = Lang::from_path(path);
            if scout_code::get_language(lang).is_some() {
                if let Ok(content) = fs::read_to_string(path) {
                    let rel_path = path
                        .strip_prefix(root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .to_string();
                    let complexity = compute_cognitive_complexity(&content, lang).unwrap_or(0);
                    let commits = *commit_counts.get(&rel_path).unwrap_or(&1);

                    let hotspot_score = (complexity as f64) * ((1.0 + commits as f64).log2());
                    hotspots.push(HotspotEntry {
                        file: rel_path,
                        cognitive_complexity: complexity,
                        commits_180d: commits,
                        hotspot_score,
                    });
                }
            }
        }
    }

    hotspots.sort_by(|a, b| {
        b.hotspot_score
            .partial_cmp(&a.hotspot_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hotspots.truncate(limit);
    Ok(hotspots)
}

fn query_git_commit_counts_180d(root: &Path) -> Result<HashMap<String, usize>> {
    let mut counts = HashMap::new();
    let output = std::process::Command::new("git")
        .args(["log", "--since=180 days ago", "--name-only", "--format="])
        .current_dir(root)
        .output()?;

    let log_str = String::from_utf8_lossy(&output.stdout);
    for line in log_str.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            *counts.entry(trimmed.to_string()).or_default() += 1;
        }
    }
    Ok(counts)
}

/// Mine evolutionary git co-change coupling edges and save to SQLite.
///
/// Uses the single shared miner [`scout_index::mine_git_history`] (also behind the indexer's
/// `temporal_coupling` table) and keeps the stricter association rules:
/// confidence >= 0.70, lift >= 3.0, co-commits >= 3.
pub fn mine_cochange_edges(root: &Path, store_conn: &mut Connection) -> Result<usize> {
    let rules = scout_index::mine_git_history(root, 500)?;
    let head = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    let edges: Vec<GitCochangeEdgeRecord> = rules
        .into_iter()
        .filter(|r| r.confidence >= 0.70 && r.lift >= 3.0)
        .map(|r| GitCochangeEdgeRecord {
            file_a: r.file_a,
            file_b: r.file_b,
            co_commits: r.co_commits,
            commits_a: r.total_a,
            commits_b: r.total_b,
            confidence_a_to_b: r.confidence,
            lift: r.lift,
            last_commit_sha: head.clone(),
        })
        .collect();

    let edge_count = edges.len();
    if !edges.is_empty() {
        scout_store::migrations::save_git_cochange_edges(store_conn, &edges)?;
    }
    Ok(edge_count)
}

/// Files modified in the working tree (tracked changes plus untracked, relative paths).
pub fn working_tree_files(root: &Path) -> Vec<String> {
    let Ok(out) = std::process::Command::new("git")
        .args(["status", "--porcelain", "--no-renames"])
        .current_dir(root)
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.get(3..))
        .map(|p| p.trim().trim_matches('"').to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

/// Mine the history into the workspace store and report coupled files that the current
/// working-tree edits forgot to touch. Best effort: returns no alerts outside a git repo.
pub fn working_tree_coupling_alerts(root: &Path) -> Result<Vec<CochangeAlert>> {
    let modified = working_tree_files(root);
    if modified.is_empty() {
        return Ok(Vec::new());
    }
    let mut store = scout_store::Store::open(root)?;
    mine_cochange_edges(root, store.conn_mut())?;
    check_missing_cochanges(root, &modified, store.conn())
}

/// Check if currently modified files are missing historically coupled co-change files.
pub fn check_missing_cochanges(
    _root: &Path,
    modified_files: &[String],
    store_conn: &Connection,
) -> Result<Vec<CochangeAlert>> {
    let mut alerts = Vec::new();

    for edited in modified_files {
        let edges = scout_store::migrations::query_cochange_edges(store_conn, edited, 0.70)?;
        for edge in edges {
            if !modified_files.contains(&edge.file_b) {
                alerts.push(CochangeAlert {
                    edited_file: edge.file_a,
                    missing_coupled_file: edge.file_b,
                    confidence: edge.confidence_a_to_b,
                    lift: edge.lift,
                    co_commits: edge.co_commits,
                });
            }
        }
    }

    Ok(alerts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_cognitive_complexity_rust() {
        let code = r#"
fn calculate(x: i32) -> i32 {
    if x > 0 {
        for i in 0..x {
            if i % 2 == 0 {
                println!("{}", i);
            }
        }
    }
    x
}
"#;
        let score = compute_cognitive_complexity(code, Lang::Rust).unwrap();
        // if: 1
        // for (nested in if): 1 + 1 = 2
        // if (nested in for): 1 + 2 = 3
        // total = 1 + 2 + 3 = 6
        assert_eq!(score, 6);
    }

    #[test]
    fn test_cognitive_complexity_else_if_chain() {
        let code_chain = r#"
fn classify(x: i32) -> &'static str {
    if x == 1 {
        "one"
    } else if x == 2 {
        "two"
    } else if x == 3 {
        "three"
    } else if x == 4 {
        "four"
    } else {
        "other"
    }
}
"#;
        let score = compute_cognitive_complexity(code_chain, Lang::Rust).expect("compute failed");
        // SonarQube Cognitive Complexity:
        // if: 1
        // else if: 1
        // else if: 1
        // else if: 1
        // else: 1
        // total = 5
        assert_eq!(score, 5);
    }

    #[test]
    fn test_missing_cochange_alert() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = scout_store::Store::open(dir.path()).unwrap();
        let edges = vec![scout_store::migrations::GitCochangeEdgeRecord {
            file_a: "src/auth.rs".to_string(),
            file_b: "src/session.rs".to_string(),
            co_commits: 5,
            commits_a: 5,
            commits_b: 5,
            confidence_a_to_b: 1.0,
            lift: 5.0,
            last_commit_sha: "abcd1234".to_string(),
        }];
        store.save_git_cochange_edges(&edges).unwrap();

        let modified = vec!["src/auth.rs".to_string()];
        let alerts = check_missing_cochanges(Path::new("."), &modified, store.conn()).unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].edited_file, "src/auth.rs");
        assert_eq!(alerts[0].missing_coupled_file, "src/session.rs");
        assert!((alerts[0].confidence - 1.0).abs() < f64::EPSILON);
    }
}
