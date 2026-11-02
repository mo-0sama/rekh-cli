//! Static complexity & async linter.
//!
//! Detects $O(N \times M)$ nested scans, loop clones, blocking IO in async,
//! loop-invariant heavy initializations, and unbounded memory slurps.

use crate::get_language;
use anyhow::{anyhow, Result};
use ignore::WalkBuilder;
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PerfRule {
    NestedLinearScan,
    LoopInvariantInit,
    TightLoopAllocation,
    BlockingIoInAsync,
    UnboundedMemorySlurp,
}

impl PerfRule {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NestedLinearScan => "PERF001",
            Self::LoopInvariantInit => "PERF002",
            Self::TightLoopAllocation => "PERF003",
            Self::BlockingIoInAsync => "PERF004",
            Self::UnboundedMemorySlurp => "PERF005",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PerfSeverity {
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfFinding {
    pub rule: PerfRule,
    pub severity: PerfSeverity,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub function_name: Option<String>,
    pub snippet: String,
    pub message: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PerfReport {
    pub findings: Vec<PerfFinding>,
    pub files_scanned: usize,
}

impl PerfReport {
    pub fn render(&self, budget: usize) -> String {
        if self.findings.is_empty() {
            return "✅ No performance anti-patterns or async-blocking calls detected.".to_string();
        }
        let mut lines = Vec::new();
        lines.push(format!(
            "## ⚠️ Performance & Async Linter ({} findings across {} files)",
            self.findings.len(),
            self.files_scanned
        ));

        let mut rem_budget = budget.saturating_sub(40);
        for f in &self.findings {
            let item = format!(
                "- [{}] **{}** at `{}:{}` in `{}`: {}\n  *Code:* `{}`\n  *Fix:* {}",
                f.rule.code(),
                match f.severity {
                    PerfSeverity::Error => "ERROR",
                    PerfSeverity::Warning => "WARN",
                },
                f.file,
                f.line,
                f.function_name.as_deref().unwrap_or("anonymous"),
                f.message,
                f.snippet,
                f.suggestion
            );
            let cost = scout_pack::tokens::count(&item) + 2;
            if cost > rem_budget {
                lines.push("  ... [additional findings truncated to fit budget]".to_string());
                break;
            }
            rem_budget = rem_budget.saturating_sub(cost);
            lines.push(item);
        }
        lines.join("\n")
    }
}

pub fn check_code(path: &str, content: &str, lang: Lang) -> Result<Vec<PerfFinding>> {
    let language = match get_language(lang) {
        Some(l) => l,
        None => return Ok(Vec::new()),
    };

    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("Failed to set language: {:?}", e))?;

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return Ok(Vec::new()),
    };

    let bytes = content.as_bytes();
    let mut findings = Vec::new();

    walk_perf_checks(tree.root_node(), bytes, path, 0, false, None, &mut findings);

    Ok(findings)
}

pub fn check_file(path: &Path) -> Result<Vec<PerfFinding>> {
    let content = fs::read_to_string(path)?;
    let lang = Lang::from_path(path);
    check_code(&path.to_string_lossy(), &content, lang)
}

pub fn check_workspace(root: &Path, changed_only: bool) -> Result<PerfReport> {
    let mut files_scanned = 0;
    let mut all_findings = Vec::new();

    let changed_lines = if changed_only {
        let output = std::process::Command::new("git")
            .args(["diff", "HEAD"])
            .current_dir(root)
            .output();
        if let Ok(out) = output {
            let diff_str = String::from_utf8_lossy(&out.stdout);
            let parsed = scout_core::diff::parse_git_diff_text(&diff_str);
            Some(parsed)
        } else {
            None
        }
    } else {
        None
    };

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            let lang = Lang::from_path(path);
            if get_language(lang).is_some() {
                if let Ok(findings) = check_file(path) {
                    files_scanned += 1;
                    if let Some(ref changed) = changed_lines {
                        let rel_path = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
                        if let Some(file_change) = changed.iter().find(|c| c.file == rel_path) {
                            for f in findings {
                                if file_change.modified_lines.contains(&(f.line as u32)) {
                                    all_findings.push(f);
                                }
                            }
                        }
                    } else {
                        all_findings.extend(findings);
                    }
                }
            }
        }
    }

    Ok(PerfReport {
        findings: all_findings,
        files_scanned,
    })
}

fn walk_perf_checks(
    node: Node,
    bytes: &[u8],
    file: &str,
    mut loop_depth: usize,
    mut in_async_fn: bool,
    mut current_fn: Option<String>,
    findings: &mut Vec<PerfFinding>,
) {
    let kind = node.kind();
    let text = node.utf8_text(bytes).unwrap_or("");
    let start_pos = node.start_position();
    let line = start_pos.row + 1;
    let column = start_pos.column + 1;

    // Track function context and asyncness
    if kind.contains("function") || kind.contains("method") {
        if let Some(name_node) = crate::declared_name_node(node) {
            if let Ok(name) = name_node.utf8_text(bytes) {
                current_fn = Some(name.to_string());
            }
        }
        let sig = node
            .child_by_field_name("body")
            .map(|body| &bytes[node.start_byte()..body.start_byte()])
            .unwrap_or(&bytes[node.start_byte()..node.end_byte()]);
        let sig_text = String::from_utf8_lossy(sig);
        if sig_text.contains("async") {
            in_async_fn = true;
        }
    } else if kind == "async_block" {
        in_async_fn = true;
        current_fn = current_fn.or_else(|| Some("async_block".to_string()));
    } else if kind == "closure_expression" || kind == "lambda_expression" {
        // Prevent async leak: spawn_blocking runs synchronously on dedicated worker thread
        let mut curr = node.parent();
        let mut is_offload_closure = false;
        while let Some(p) = curr {
            let p_kind = p.kind();
            if p_kind == "call_expression"
                || p_kind == "method_invocation"
                || p_kind == "invocation_expression"
            {
                let p_text = p.utf8_text(bytes).unwrap_or("");
                if p_text.contains("spawn_blocking") || p_text.contains("Task.Run") {
                    is_offload_closure = true;
                }
                break;
            } else if p_kind.contains("function") || p_kind.contains("method") {
                break;
            }
            curr = p.parent();
        }

        if is_offload_closure {
            in_async_fn = false;
        }
    }

    // Track loop depth
    let is_loop = kind == "for_expression"
        || kind == "while_expression"
        || kind == "loop_expression"
        || kind == "for_statement"
        || kind == "while_statement"
        || kind == "do_statement"
        || kind == "for_in_statement"
        || kind == "for_of_statement";

    if is_loop {
        loop_depth += 1;
    }

    // PERF001: Nested linear scan in loop
    if loop_depth > 0 && (kind == "call_expression" || kind == "method_invocation") {
        let is_linear_scan = text.contains(".contains(")
            || text.contains(".find(")
            || text.contains(".position(")
            || text.contains(".indexOf(")
            || text.contains(".includes(")
            || text.contains(".Any(")
            || text.contains(".Find(");

        if is_linear_scan {
            let is_string_literal_arg = text.contains(".contains(\"")
                || text.contains(".contains('")
                || text.contains(".find(\"")
                || text.contains(".indexOf(\"")
                || text.contains(".includes(\"");

            let receiver = text.split('.').next().unwrap_or("").trim();
            let is_string_var = receiver == "line"
                || receiver == "str"
                || receiver == "text"
                || receiver == "content"
                || receiver == "buf"
                || receiver == "s"
                || receiver.ends_with("_str")
                || receiver.ends_with("_text");

            let is_set_or_map = text.contains("HashMap")
                || text.contains("HashSet")
                || text.contains("BTreeSet")
                || text.contains("BTreeMap")
                || text.contains("Map")
                || text.contains("Set")
                || receiver.ends_with("cache")
                || receiver.ends_with("set")
                || receiver.ends_with("map");

            if !is_string_literal_arg && !is_string_var && !is_set_or_map {
                let snippet = text
                    .lines()
                    .next()
                    .unwrap_or(text)
                    .chars()
                    .take(80)
                    .collect::<String>();
                findings.push(PerfFinding {
                    rule: PerfRule::NestedLinearScan,
                    severity: PerfSeverity::Warning,
                    file: file.to_string(),
                    line,
                    column,
                    function_name: current_fn.clone(),
                    snippet,
                    message:
                        "Nested linear scan inside loop body increases time complexity to O(N * M)"
                            .to_string(),
                    suggestion: "Pre-index items into a HashSet or HashMap prior to the loop"
                        .to_string(),
                });
            }
        }
    }

    // PERF002: Loop-invariant heavy initialization
    if loop_depth > 0 && (kind == "call_expression" || kind == "object_creation_expression") {
        let is_heavy_init = text.contains("Regex::new(")
            || text.contains("new Regex(")
            || text.contains("re.compile(")
            || text.contains("serde_json::from_str(")
            || text.contains("JsonSerializer.Deserialize(")
            || text.contains("reqwest::Client::new()")
            || text.contains("new HttpClient()");

        if is_heavy_init {
            let snippet = text
                .lines()
                .next()
                .unwrap_or(text)
                .chars()
                .take(80)
                .collect::<String>();
            findings.push(PerfFinding {
                rule: PerfRule::LoopInvariantInit,
                severity: PerfSeverity::Warning,
                file: file.to_string(),
                line,
                column,
                function_name: current_fn.clone(),
                snippet,
                message: "Heavy object initialized inside loop body on every iteration".to_string(),
                suggestion:
                    "Hoist object instantiation outside loop or use a static LazyLock/OnceLock"
                        .to_string(),
            });
        }
    }

    // PERF003: Tight loop allocation (.clone() or .to_string())
    if loop_depth > 0
        && (kind == "call_expression" || kind == "method_invocation")
        && (text.ends_with(".clone()") || text.ends_with(".to_string()"))
        && !text.contains("std::")
    {
        let snippet = text
            .lines()
            .next()
            .unwrap_or(text)
            .chars()
            .take(80)
            .collect::<String>();
        findings.push(PerfFinding {
            rule: PerfRule::TightLoopAllocation,
            severity: PerfSeverity::Warning,
            file: file.to_string(),
            line,
            column,
            function_name: current_fn.clone(),
            snippet,
            message: "Frequent allocation (.clone() / .to_string()) inside loop body".to_string(),
            suggestion: "Pass by reference &T or reuse buffer to reduce allocator pressure"
                .to_string(),
        });
    }

    // PERF004: Blocking IO in async function
    if in_async_fn && (kind == "call_expression" || kind == "method_invocation") {
        let callee = if let Some(func_node) = node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("name"))
        {
            let fk = func_node.kind();
            if fk == "field_expression" || fk == "attribute" {
                let field = func_node
                    .child_by_field_name("field")
                    .or_else(|| func_node.child_by_field_name("attribute"))
                    .map(|f| f.utf8_text(bytes).unwrap_or(""))
                    .unwrap_or("");
                let value = func_node
                    .child_by_field_name("value")
                    .or_else(|| func_node.child_by_field_name("object"));
                let is_simple_value = value
                    .map(|v| v.kind() == "identifier" || v.kind() == "scoped_identifier")
                    .unwrap_or(false);
                if is_simple_value {
                    func_node.utf8_text(bytes).unwrap_or("")
                } else {
                    field
                }
            } else {
                func_node.utf8_text(bytes).unwrap_or("")
            }
        } else {
            ""
        };

        let is_blocking = callee.contains("std::fs::")
            || callee.contains("std::thread::sleep")
            || callee.contains("Thread.Sleep")
            || callee.contains("time.sleep")
            || (text.contains(".lock().unwrap()") && text.contains("await"));

        if is_blocking {
            let snippet = text
                .lines()
                .next()
                .unwrap_or(text)
                .chars()
                .take(80)
                .collect::<String>();
            findings.push(PerfFinding {
                rule: PerfRule::BlockingIoInAsync,
                severity: PerfSeverity::Error,
                file: file.to_string(),
                line,
                column,
                function_name: current_fn.clone(),
                snippet,
                message:
                    "Synchronous blocking I/O or sleep inside async function blocks worker threads"
                        .to_string(),
                suggestion:
                    "Use asynchronous runtime equivalents (e.g. tokio::fs, tokio::time::sleep)"
                        .to_string(),
            });
        }
    }

    // PERF005: Unbounded memory slurp
    if kind == "call_expression" || kind == "method_invocation" {
        let is_unbounded_slurp = (text.contains("fs::read_to_string")
            || text.contains("File.ReadAllText")
            || text.contains("io.ReadAll"))
            && !text.contains("take(")
            && !text.contains("limit");

        if is_unbounded_slurp {
            let snippet = text
                .lines()
                .next()
                .unwrap_or(text)
                .chars()
                .take(80)
                .collect::<String>();
            findings.push(PerfFinding {
                rule: PerfRule::UnboundedMemorySlurp,
                severity: PerfSeverity::Warning,
                file: file.to_string(),
                line,
                column,
                function_name: current_fn.clone(),
                snippet,
                message:
                    "Reading file or stream into memory without bounds check risks OOM crashes"
                        .to_string(),
                suggestion: "Use streaming reader with explicit byte limit or chunked iterator"
                    .to_string(),
            });
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_perf_checks(
            child,
            bytes,
            file,
            loop_depth,
            in_async_fn,
            current_fn.clone(),
            findings,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_perf_nested_linear_scan() {
        let code = r#"
fn process(items: &[String], target: &[String]) {
    for x in items {
        if target.contains(x) {
            println!("found");
        }
    }
}
"#;
        let findings = check_code("test.rs", code, Lang::Rust).unwrap();
        assert!(findings
            .iter()
            .any(|f| f.rule == PerfRule::NestedLinearScan));
    }

    #[test]
    fn test_perf_blocking_io_in_async() {
        let code = r#"
async fn handle_req() {
    std::fs::read_to_string("/tmp/config").unwrap();
}
"#;
        let findings = check_code("test.rs", code, Lang::Rust).unwrap();
        assert!(findings
            .iter()
            .any(|f| f.rule == PerfRule::BlockingIoInAsync));
    }

    #[test]
    fn test_perf_async_block_blocking_io() {
        let code = r#"
fn spawn_worker() {
    let handle = tokio::spawn(async {
        std::thread::sleep(std::time::Duration::from_secs(1));
    });
}
"#;
        let findings = check_code("worker.rs", code, Lang::Rust).unwrap();
        assert!(findings
            .iter()
            .any(|f| f.rule == PerfRule::BlockingIoInAsync));
    }

    #[test]
    fn test_perf_benign_string_contains_not_flagged() {
        let code = r#"
fn count_matches(lines: &[String]) -> usize {
    let mut matches = 0;
    for line in lines {
        if line.contains("needle") {
            matches += 1;
        }
    }
    matches
}
"#;
        let findings = check_code("search.rs", code, Lang::Rust).unwrap();
        assert!(!findings
            .iter()
            .any(|f| f.rule == PerfRule::NestedLinearScan));
    }

    #[test]
    fn test_perf_spawn_blocking_not_flagged() {
        let code = r#"
async fn handle_file_operation() {
    tokio::task::spawn_blocking(|| {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }).await.unwrap();
}
"#;
        let findings = check_code("handler.rs", code, Lang::Rust).unwrap();
        assert!(!findings
            .iter()
            .any(|f| f.rule == PerfRule::BlockingIoInAsync));
    }
}
