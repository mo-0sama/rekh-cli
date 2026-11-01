//! Two-stage regression bisector:
//! Stage A: Call-graph-filtered commit binary search reducing search space by ~80-95%.
//! Stage B: Intra-commit AST hunk isolation with clean RAII workspace rollback.

use anyhow::{bail, Context, Result};
use scout_core::diff::parse_git_diff_text;
use scout_store::snapshot::WorkspaceRollbackGuard;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tree_sitter::{Node, Parser};

/// Options configuring regression bisection.
#[derive(Debug, Clone)]
pub struct BisectOptions {
    pub cwd: PathBuf,
    pub good_rev: String,
    pub bad_rev: Option<String>,
    pub test_cmd: Option<String>,
    pub timeout: Duration,
    pub isolate_hunks: bool,
}

impl Default for BisectOptions {
    fn default() -> Self {
        Self {
            cwd: PathBuf::from("."),
            good_rev: "HEAD~30".to_string(),
            bad_rev: Some("HEAD".to_string()),
            test_cmd: None,
            timeout: Duration::from_secs(60),
            isolate_hunks: true,
        }
    }
}

/// Culprit commit identified by bisection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CulpritCommit {
    pub commit_hash: String,
    pub author: String,
    pub message: String,
    pub files_changed: Vec<String>,
}

/// Isolated breaking AST hunk within culprit commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsolatedHunk {
    pub file: String,
    pub symbol: Option<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub diff_snippet: String,
    pub explanation: String,
}

/// Final report returned by `scout bisect`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BisectReport {
    pub test_name: String,
    pub good_rev: String,
    pub bad_rev: String,
    pub total_commits_in_range: usize,
    pub candidate_commits_tested: usize,
    pub culprit_commit: Option<CulpritCommit>,
    pub isolated_hunk: Option<IsolatedHunk>,
    pub steps_taken: usize,
    pub duration_ms: u64,
    pub summary: String,
}

impl BisectReport {
    pub fn to_markdown(&self) -> String {
        let mut out = format!("# Regression Bisect Report: `{}`\n\n", self.test_name);
        out.push_str(&format!("> **Summary**: {}\n\n", self.summary));

        if let Some(ref c) = self.culprit_commit {
            out.push_str("### Breaking Commit\n");
            out.push_str(&format!("- **Commit**: `{}`\n", c.commit_hash));
            out.push_str(&format!("- **Author**: {}\n", c.author));
            out.push_str(&format!("- **Message**: {}\n", c.message.trim()));
            out.push_str(&format!(
                "- **Files Modified**: {}\n\n",
                c.files_changed.join(", ")
            ));
        }

        if let Some(ref h) = self.isolated_hunk {
            out.push_str("### Isolated AST Hunk\n");
            out.push_str(&format!("- **File**: `{}`\n", h.file));
            if let Some(ref s) = h.symbol {
                out.push_str(&format!("- **Function/Symbol**: `{}`\n", s));
            }
            out.push_str(&format!("- **Lines**: {}-{}\n", h.start_line, h.end_line));
            out.push_str("```diff\n");
            out.push_str(&h.diff_snippet);
            out.push_str("\n```\n");
        }

        out
    }
}

/// RAII Guard restoring git working tree and checked-out branch upon exit.
pub struct GitBisectGuard<'a> {
    cwd: &'a Path,
    original_head: String,
    original_branch: Option<String>,
}

impl<'a> GitBisectGuard<'a> {
    pub fn new(cwd: &'a Path) -> Result<Self> {
        let head_out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(cwd)
            .output()
            .with_context(|| "Running git rev-parse HEAD")?;
        let original_head = String::from_utf8_lossy(&head_out.stdout).trim().to_string();

        let branch_out = Command::new("git")
            .args(["symbolic-ref", "--short", "-q", "HEAD"])
            .current_dir(cwd)
            .output();
        let original_branch = match branch_out {
            Ok(bo) if bo.status.success() => {
                let b = String::from_utf8_lossy(&bo.stdout).trim().to_string();
                if b.is_empty() {
                    None
                } else {
                    Some(b)
                }
            }
            _ => None,
        };

        Ok(Self {
            cwd,
            original_head,
            original_branch,
        })
    }
}

impl<'a> Drop for GitBisectGuard<'a> {
    fn drop(&mut self) {
        let target = self
            .original_branch
            .as_deref()
            .unwrap_or(&self.original_head);
        let _ = Command::new("git")
            .args(["checkout", "-f", target])
            .current_dir(self.cwd)
            .output();
    }
}

/// Main entry point adhering to PROJECT.md interface contract.
pub fn execute_bisect(test_name: &str, good_rev: &str) -> Result<BisectReport> {
    let opts = BisectOptions {
        good_rev: good_rev.to_string(),
        ..Default::default()
    };
    run_bisect(test_name, &opts)
}

/// Full bisection execution with custom options.
pub fn run_bisect(test_name: &str, options: &BisectOptions) -> Result<BisectReport> {
    let start = Instant::now();
    let bad_rev = options.bad_rev.as_deref().unwrap_or("HEAD");
    let test_cmd = options
        .test_cmd
        .clone()
        .unwrap_or_else(|| format!("cargo test --test {} -- --nocapture", test_name));

    // Ensure RAII restoration of git state
    let _git_guard = GitBisectGuard::new(&options.cwd)?;

    // 1. Stage A: Call-graph filtering
    let reachable_files = get_call_graph_files(test_name, &options.cwd);

    // List all commits between good and bad
    let rev_list_output = Command::new("git")
        .args([
            "rev-list",
            "--reverse",
            &format!("{}..{}", options.good_rev, bad_rev),
        ])
        .current_dir(&options.cwd)
        .output()
        .with_context(|| "Running git rev-list")?;
    let all_commits: Vec<String> = String::from_utf8_lossy(&rev_list_output.stdout)
        .lines()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let total_commits = all_commits.len();

    // Filter commits touching reachable files
    let mut candidate_commits = Vec::new();
    for commit in &all_commits {
        if commit_touches_files(commit, &reachable_files, &options.cwd)? {
            candidate_commits.push(commit.clone());
        }
    }

    if candidate_commits.is_empty() {
        // Fallback: search all commits if call graph was disjoint
        candidate_commits = all_commits.clone();
    }

    // 2. Binary search over candidates
    let (culprit_hash, steps_taken) = binary_search_commits(&candidate_commits, |rev| {
        if checkout_rev(rev, &options.cwd).is_err() {
            return false;
        }
        let out = crate::runner::run(&test_cmd, &options.cwd, options.timeout);
        match out {
            Ok(o) => o.exit_code != Some(0) || o.timed_out,
            Err(_) => false,
        }
    });

    let culprit = if let Some(ref ch) = culprit_hash {
        Some(inspect_commit(ch, &options.cwd)?)
    } else {
        None
    };

    // 3. Stage B: Intra-commit AST hunk isolation
    let mut isolated_hunk = None;
    if options.isolate_hunks {
        if let Some(ref c) = culprit {
            isolated_hunk =
                isolate_breaking_hunk(&c.commit_hash, &test_cmd, &options.cwd, options.timeout)?;
        }
    }

    let duration_ms = start.elapsed().as_millis() as u64;
    let summary = match (&culprit, &isolated_hunk) {
        (Some(c), Some(h)) => format!(
            "Isolated regression to commit {} and AST hunk {}:{} ({}) in {}ms",
            &c.commit_hash[..8.min(c.commit_hash.len())],
            h.file,
            h.start_line,
            h.symbol.as_deref().unwrap_or("block"),
            duration_ms
        ),
        (Some(c), None) => format!(
            "Identified culprit commit {} in {} steps ({}ms)",
            &c.commit_hash[..8.min(c.commit_hash.len())],
            steps_taken,
            duration_ms
        ),
        (None, _) => format!(
            "No regression detected between {} and {}",
            options.good_rev, bad_rev
        ),
    };

    Ok(BisectReport {
        test_name: test_name.to_string(),
        good_rev: options.good_rev.clone(),
        bad_rev: bad_rev.to_string(),
        total_commits_in_range: total_commits,
        candidate_commits_tested: steps_taken,
        culprit_commit: culprit,
        isolated_hunk,
        steps_taken,
        duration_ms,
        summary,
    })
}

/// Binary search algorithm over ordered commit hashes.
pub fn binary_search_commits<F>(commits: &[String], mut test_fn: F) -> (Option<String>, usize)
where
    F: FnMut(&str) -> bool, // returns true if test failed at this commit
{
    if commits.is_empty() {
        return (None, 0);
    }
    let mut low = 0;
    let mut high = commits.len().saturating_sub(1);
    let mut culprit = None;
    let mut steps = 0;

    while low <= high {
        steps += 1;
        let mid = (low + high) / 2;
        let rev = &commits[mid];
        let failed = test_fn(rev);

        if failed {
            culprit = Some(rev.clone());
            if mid == 0 {
                break;
            }
            high = mid - 1;
        } else {
            low = mid + 1;
        }
    }
    (culprit, steps)
}

fn get_call_graph_files(test_name: &str, cwd: &Path) -> HashSet<String> {
    let mut files = HashSet::new();
    let db_path = cwd.join(".scout").join("scout.db");
    if db_path.exists() {
        if let Ok(conn) = rusqlite::Connection::open(&db_path) {
            if let Ok(report) = scout_code::impact::analyze_impact(&conn, test_name, 3, 0.1) {
                if let Some(tp) = report.target_path {
                    files.insert(tp);
                }
                for dep in report.upstream_dependents {
                    files.insert(dep.path);
                }
            }
        }
    }
    files
}

pub fn commit_touches_files(commit: &str, reachable: &HashSet<String>, cwd: &Path) -> Result<bool> {
    if reachable.is_empty() {
        return Ok(true);
    }
    let out = Command::new("git")
        .args(["diff-tree", "--no-commit-id", "--name-only", "-r", commit])
        .current_dir(cwd)
        .output()?;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if reachable.contains(line.trim()) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn checkout_rev(rev: &str, cwd: &Path) -> Result<()> {
    let status = Command::new("git")
        .args(["checkout", "-f", rev])
        .current_dir(cwd)
        .status()?;
    if !status.success() {
        bail!("Failed to checkout git revision {}", rev);
    }
    Ok(())
}

fn inspect_commit(commit: &str, cwd: &Path) -> Result<CulpritCommit> {
    let out = Command::new("git")
        .args(["show", "--format=%H%n%an%n%B", "--name-only", commit])
        .current_dir(cwd)
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let hash = lines.next().unwrap_or(commit).trim().to_string();
    let author = lines.next().unwrap_or("unknown").trim().to_string();
    let msg = lines.next().unwrap_or("").trim().to_string();

    let diff_files_out = Command::new("git")
        .args(["diff-tree", "--no-commit-id", "--name-only", "-r", commit])
        .current_dir(cwd)
        .output()?;
    let files_changed: Vec<String> = String::from_utf8_lossy(&diff_files_out.stdout)
        .lines()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Ok(CulpritCommit {
        commit_hash: hash,
        author,
        message: msg,
        files_changed,
    })
}

/// Intra-commit AST hunk isolation:
/// Reverts diff hunks one-by-one under WorkspaceRollbackGuard. If reverting hunk H
/// makes the test pass, then H is the isolated breaking hunk.
pub fn isolate_breaking_hunk(
    commit: &str,
    test_cmd: &str,
    cwd: &Path,
    timeout: Duration,
) -> Result<Option<IsolatedHunk>> {
    checkout_rev(commit, cwd)?;

    let diff_out = Command::new("git")
        .args(["diff", &format!("{}^!", commit)])
        .current_dir(cwd)
        .output()?;
    let diff_text = String::from_utf8_lossy(&diff_out.stdout);
    let diff_changes = parse_git_diff_text(&diff_text);

    for change in &diff_changes {
        let file_path = cwd.join(&change.file);
        if !file_path.exists() {
            continue;
        }

        for hunk in &change.hunks {
            let guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&file_path))?;

            // Attempt to reverse-apply this specific hunk
            if let Ok(modified_content) = revert_single_hunk(&file_path, hunk) {
                if fs::write(&file_path, modified_content).is_ok() {
                    let run_out = crate::runner::run(test_cmd, cwd, timeout)?;
                    let now_passes = run_out.exit_code == Some(0) && !run_out.timed_out;

                    drop(guard); // Restore original file immediately

                    if now_passes {
                        let header_info = parse_hunk_header(hunk);
                        let (start_line, new_lines) = header_info
                            .map(|(_, _, s, n)| (s, n))
                            .unwrap_or((1, 1));

                        let symbol = resolve_hunk_symbol(&file_path, start_line);
                        let snippet = hunk.clone();
                        return Ok(Some(IsolatedHunk {
                            file: change.file.clone(),
                            symbol,
                            start_line,
                            end_line: start_line + new_lines,
                            diff_snippet: snippet,
                            explanation: format!(
                                "Reverting this hunk at {}:{} resolved the test regression",
                                change.file, start_line
                            ),
                        }));
                    }
                }
            }
        }
    }

    Ok(None)
}

/// Parses standard hunk header: @@ -old_start,old_lines +new_start,new_lines @@
pub fn parse_hunk_header(hunk_text: &str) -> Option<(u32, u32, u32, u32)> {
    let first_line = hunk_text.lines().next()?;
    if !first_line.starts_with("@@") {
        return None;
    }
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() < 3 {
        return None;
    }
    let old_part = parts[1].strip_prefix('-')?;
    let new_part = parts[2].strip_prefix('+')?;

    let (old_start, old_lines) = parse_range(old_part);
    let (new_start, new_lines) = parse_range(new_part);
    Some((old_start, old_lines, new_start, new_lines))
}

fn parse_range(s: &str) -> (u32, u32) {
    if let Some((start, count)) = s.split_once(',') {
        (start.parse().unwrap_or(1), count.parse().unwrap_or(1))
    } else {
        (s.parse().unwrap_or(1), 1)
    }
}

pub fn revert_single_hunk(path: &Path, hunk_text: &str) -> Result<String> {
    let content = fs::read_to_string(path)?;
    let Some((_old_start, _old_lines, new_start, new_lines)) = parse_hunk_header(hunk_text) else {
        bail!("Failed to parse hunk header from: {}", hunk_text);
    };

    let mut lines: Vec<&str> = content.lines().collect();
    let start = new_start.saturating_sub(1) as usize;
    let count = new_lines as usize;

    let mut old_lines = Vec::new();
    for l in hunk_text.lines().skip(1) {
        if let Some(stripped) = l.strip_prefix('-') {
            old_lines.push(stripped);
        } else if let Some(stripped) = l.strip_prefix(' ') {
            old_lines.push(stripped);
        }
    }

    if start <= lines.len() {
        let replace_end = (start + count).min(lines.len());
        lines.splice(start..replace_end, old_lines);
    }

    Ok(lines.join("\n"))
}

pub fn resolve_hunk_symbol(path: &Path, line: u32) -> Option<String> {
    if let Ok(content) = fs::read_to_string(path) {
        let lang = scout_core::Lang::from_path(path);
        if let Some(language) = scout_code::get_language(lang) {
            let mut parser = Parser::new();
            if parser.set_language(&language).is_ok() {
                if let Some(tree) = parser.parse(&content, None) {
                    return find_enclosing_symbol_name(
                        tree.root_node(),
                        line as usize,
                        content.as_bytes(),
                    );
                }
            }
        }
    }
    None
}

fn find_enclosing_symbol_name(node: Node, target_line: usize, bytes: &[u8]) -> Option<String> {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    if target_line < start_line || target_line > end_line {
        return None;
    }
    let kind = node.kind();
    if kind.contains("function") || kind.contains("method") {
        if let Some(name_node) = node.child_by_field_name("name") {
            return name_node.utf8_text(bytes).ok().map(|s| s.to_string());
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(name) = find_enclosing_symbol_name(child, target_line, bytes) {
            return Some(name);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_binary_search_commits_finds_breaking_commit() {
        let commits = vec![
            "c1".to_string(),
            "c2".to_string(),
            "c3".to_string(),
            "c4".to_string(),
            "c5".to_string(), // breaking commit
            "c6".to_string(),
            "c7".to_string(),
        ];

        // Test fails on and after c5
        let (culprit, steps) = binary_search_commits(&commits, |rev| {
            matches!(rev, "c5" | "c6" | "c7")
        });

        assert_eq!(culprit.as_deref(), Some("c5"));
        assert!(steps <= 4); // log2(7) <= 3 + 1
    }

    #[test]
    fn test_binary_search_commits_first_commit_breaking() {
        let commits = vec!["c1".to_string(), "c2".to_string(), "c3".to_string()];
        let (culprit, _steps) = binary_search_commits(&commits, |_| true);
        assert_eq!(culprit.as_deref(), Some("c1"));
    }

    #[test]
    fn test_binary_search_commits_none_breaking() {
        let commits = vec!["c1".to_string(), "c2".to_string(), "c3".to_string()];
        let (culprit, _steps) = binary_search_commits(&commits, |_| false);
        assert_eq!(culprit, None);
    }

    #[test]
    fn test_revert_single_hunk_restores_original_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("code.rs");
        // Patched content
        fs::write(
            &file_path,
            "fn main() {\n    let val = 999;\n    println!(\"{val}\");\n}\n",
        )
        .unwrap();

        let hunk = "@@ -2,1 +2,1 @@\n-    let val = 42;\n+    let val = 999;\n";

        let reverted = revert_single_hunk(&file_path, hunk).unwrap();
        assert!(reverted.contains("let val = 42;"));
        assert!(!reverted.contains("let val = 999;"));
    }

    #[test]
    fn test_bisect_report_markdown_formatting() {
        let report = BisectReport {
            test_name: "test_regression".into(),
            good_rev: "HEAD~10".into(),
            bad_rev: "HEAD".into(),
            total_commits_in_range: 10,
            candidate_commits_tested: 4,
            culprit_commit: Some(CulpritCommit {
                commit_hash: "abcdef123456".into(),
                author: "Dev <dev@example.com>".into(),
                message: "Refactor calculation logic".into(),
                files_changed: vec!["src/calc.rs".into()],
            }),
            isolated_hunk: Some(IsolatedHunk {
                file: "src/calc.rs".into(),
                symbol: Some("calculate".into()),
                start_line: 45,
                end_line: 48,
                diff_snippet: "+ val = val / 0;".into(),
                explanation: "Zero division introduced here".into(),
            }),
            steps_taken: 4,
            duration_ms: 320,
            summary: "Culprit isolated".into(),
        };

        let md = report.to_markdown();
        assert!(md.contains("# Regression Bisect Report: `test_regression`"));
        assert!(md.contains("abcdef123456"));
        assert!(md.contains("### Isolated AST Hunk"));
        assert!(md.contains("src/calc.rs"));
        assert!(md.contains("calculate"));
    }
}
