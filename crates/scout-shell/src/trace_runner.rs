//! Ephemeral AST runtime tracer with Tree-sitter probe injection, process execution,
//! 250-event capped timeline collection, anomaly detection, and RAII rollback.

use anyhow::{anyhow, bail, Context, Result};
use scout_core::trace::{
    AnomalyFlag, AnomalyKind, TraceEvent, TraceEventKind, TraceTimeline,
};
use scout_core::Lang;
use scout_store::snapshot::WorkspaceRollbackGuard;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tree_sitter::{Node, Parser};

/// Maximum number of trace events collected per execution to protect token budgets.
pub const MAX_TRACE_EVENTS: usize = 250;

/// Configuration options for executing runtime tracing.
#[derive(Debug, Clone)]
pub struct TraceOptions {
    pub cwd: PathBuf,
    pub timeout: Duration,
    pub max_events: usize,
}

impl Default for TraceOptions {
    fn default() -> Self {
        Self {
            cwd: PathBuf::from("."),
            timeout: Duration::from_secs(30),
            max_events: MAX_TRACE_EVENTS,
        }
    }
}

/// Raw JSON format emitted by the ephemeral probes.
#[derive(Debug, serde::Deserialize)]
struct RawProbePayload {
    line: u32,
    kind: String,
    variable: Option<String>,
    value: Option<String>,
    iteration: Option<u32>,
}

pub struct TraceRunner;

impl TraceRunner {
    /// Injects ephemeral AST probes into `target_spec`, executes `test_command`,
    /// collects runtime events, analyzes anomalies, and cleans working tree via RAII.
    pub fn run_trace(
        target_spec: &str,
        test_command: &str,
        options: &TraceOptions,
    ) -> Result<TraceTimeline> {
        // 1. Resolve file path and function name
        let (file_path, fn_name) = parse_target_spec(target_spec, &options.cwd)?;
        if !file_path.exists() {
            bail!("Target file '{}' does not exist", file_path.display());
        }

        let source_code = fs::read_to_string(&file_path)
            .with_context(|| format!("Reading '{}'", file_path.display()))?;
        let lang = Lang::from_path(&file_path);

        // 2. Snapshot workspace file under RAII guard
        let guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&file_path))
            .with_context(|| "Creating WorkspaceRollbackGuard snapshot")?;

        // 3. Inject AST probes into source code
        let instrumented_code = inject_ast_probes(&source_code, lang, &fn_name)?;
        fs::write(&file_path, instrumented_code)?;

        // 4. Execute test command using runner
        let run_res = crate::runner::run(test_command, &options.cwd, options.timeout);

        // Guard automatically restores original file on drop, but we drop explicitly here
        drop(guard);

        let run_output = run_res?;

        // 5. Parse timeline events from captured output
        let mut timeline = TraceTimeline::new(test_command, target_spec);
        let raw_events = parse_probe_events(&run_output.stderr, &run_output.stdout);

        timeline.total_events = raw_events.len();
        if raw_events.len() > options.max_events {
            timeline.truncated = true;
            timeline.events = raw_events.into_iter().take(options.max_events).collect();
        } else {
            timeline.events = raw_events;
        }

        // 6. Detect runtime anomalies
        detect_anomalies(&mut timeline);

        Ok(timeline)
    }
}

/// Convenience entry point adhering to PROJECT.md interface contract.
pub fn execute_trace(symbol: &str, filter: &str) -> Result<TraceTimeline> {
    let opts = TraceOptions::default();
    TraceRunner::run_trace(symbol, filter, &opts)
}

/// Convenience function targeting file, function, test command, and cwd.
pub fn trace_failing_test(
    file_path: &Path,
    fn_name: &str,
    test_command: &str,
    cwd: &Path,
) -> Result<TraceTimeline> {
    let spec = format!("{}::{}", file_path.display(), fn_name);
    let opts = TraceOptions {
        cwd: cwd.to_path_buf(),
        ..Default::default()
    };
    TraceRunner::run_trace(&spec, test_command, &opts)
}

/// Parse target spec format: "path/to/file.rs::fn_name" or "fn_name".
fn parse_target_spec(spec: &str, cwd: &Path) -> Result<(PathBuf, String)> {
    if let Some((path_str, name)) = spec.split_once("::") {
        let p = if Path::new(path_str).is_absolute() {
            PathBuf::from(path_str)
        } else {
            cwd.join(path_str)
        };
        Ok((p, name.trim().to_string()))
    } else {
        bail!("Target specification must be in format 'path/to/file.ext::function_name'");
    }
}

/// Represents an injection edit to be applied to the source code.
#[derive(Debug, Clone)]
struct ProbeEdit {
    byte_offset: usize,
    text: String,
}

/// Injects probes into function entry, variable mutations, branch arms, and loop headers.
pub fn inject_ast_probes(source: &str, lang: Lang, fn_name: &str) -> Result<String> {
    let language = scout_code::get_language(lang)
        .ok_or_else(|| anyhow!("Unsupported language for tracing: {:?}", lang))?;
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| anyhow!("{:?}", e))?;

    let tree = parser
        .parse(source, None)
        .ok_or_else(|| anyhow!("Failed to parse source file"))?;
    let root = tree.root_node();
    let bytes = source.as_bytes();

    let fn_node = find_function_node(root, fn_name, bytes)
        .ok_or_else(|| anyhow!("Function '{}' not found in source AST", fn_name))?;

    let mut edits: Vec<ProbeEdit> = Vec::new();
    collect_function_probes(fn_node, bytes, lang, &mut edits)?;

    // Apply edits from bottom to top (descending byte offset)
    edits.sort_by(|a, b| b.byte_offset.cmp(&a.byte_offset));

    let mut result = source.to_string();
    for edit in edits {
        if edit.byte_offset <= result.len() {
            result.insert_str(edit.byte_offset, &edit.text);
        }
    }

    Ok(result)
}

fn find_function_node<'a>(node: Node<'a>, name: &str, bytes: &[u8]) -> Option<Node<'a>> {
    let kind = node.kind();
    if kind.contains("function") || kind.contains("method") {
        if let Some(name_node) = node.child_by_field_name("name") {
            if name_node.utf8_text(bytes).unwrap_or("") == name {
                return Some(node);
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(found) = find_function_node(child, name, bytes) {
            return Some(found);
        }
    }
    None
}

fn collect_function_probes(
    fn_node: Node,
    bytes: &[u8],
    lang: Lang,
    edits: &mut Vec<ProbeEdit>,
) -> Result<()> {
    // 1. Function Entry Probe
    if let Some(body) = fn_node.child_by_field_name("body") {
        let entry_offset = if body.start_byte() < bytes.len() && bytes[body.start_byte()] == b'{' {
            body.start_byte() + 1
        } else {
            body.start_byte()
        };
        let line = body.start_position().row as u32 + 1;
        let probe = format_entry_probe(lang, line);
        edits.push(ProbeEdit {
            byte_offset: entry_offset,
            text: probe,
        });

        // Walk body for mutations, branches, loops
        walk_body_for_probes(body, bytes, lang, edits);
    }
    Ok(())
}

fn walk_body_for_probes(
    node: Node,
    bytes: &[u8],
    lang: Lang,
    edits: &mut Vec<ProbeEdit>,
) {
    let kind = node.kind();
    let line = node.start_position().row as u32 + 1;

    // 2. Variable Mutations
    if kind == "let_declaration"
        || kind == "assignment_expression"
        || kind == "variable_declaration"
    {
        if let Some(var_name) = extract_variable_name(node, bytes) {
            let insert_offset = node.end_byte();
            let probe = format_mutation_probe(lang, line, &var_name);
            edits.push(ProbeEdit {
                byte_offset: insert_offset,
                text: probe,
            });
        }
    }

    // 3. Branch Conditions
    if kind == "if_expression" || kind == "if_statement" {
        if let Some(conseq) = node.child_by_field_name("consequence") {
            let offset = if conseq.start_byte() < bytes.len() && bytes[conseq.start_byte()] == b'{' {
                conseq.start_byte() + 1
            } else {
                conseq.start_byte()
            };
            let c_line = conseq.start_position().row as u32 + 1;
            edits.push(ProbeEdit {
                byte_offset: offset,
                text: format_branch_probe(lang, c_line, "then"),
            });
        }
        if let Some(alt) = node.child_by_field_name("alternative") {
            let offset = if alt.start_byte() < bytes.len() && bytes[alt.start_byte()] == b'{' {
                alt.start_byte() + 1
            } else {
                alt.start_byte()
            };
            let a_line = alt.start_position().row as u32 + 1;
            edits.push(ProbeEdit {
                byte_offset: offset,
                text: format_branch_probe(lang, a_line, "else"),
            });
        }
    }

    // 4. Loop Headers
    if kind == "for_expression"
        || kind == "while_expression"
        || kind == "loop_expression"
        || kind == "for_statement"
        || kind == "while_statement"
    {
        if let Some(body) = node.child_by_field_name("body") {
            let l_line = body.start_position().row as u32 + 1;
            let pre_probe = format_loop_pre_probe(lang, l_line);
            if !pre_probe.is_empty() {
                edits.push(ProbeEdit {
                    byte_offset: node.start_byte(),
                    text: pre_probe,
                });
            }
            let offset = if body.start_byte() < bytes.len() && bytes[body.start_byte()] == b'{' {
                body.start_byte() + 1
            } else {
                body.start_byte()
            };
            edits.push(ProbeEdit {
                byte_offset: offset,
                text: format_loop_probe(lang, l_line),
            });
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_body_for_probes(child, bytes, lang, edits);
    }
}

fn extract_variable_name(node: Node, bytes: &[u8]) -> Option<String> {
    if let Some(p) = node.child_by_field_name("pattern") {
        return p.utf8_text(bytes).ok().map(|s| s.trim().to_string());
    }
    if let Some(l) = node.child_by_field_name("left") {
        return l.utf8_text(bytes).ok().map(|s| s.trim().to_string());
    }
    None
}

// Formatting helpers emitting `[SCOUT_TRACE] { ... }`
fn format_entry_probe(lang: Lang, line: u32) -> String {
    match lang {
        Lang::Rust => format!(
            "\n    eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"entry\\\", \\\"variable\\\": null, \\\"value\\\": null, \\\"iteration\\\": null }}}}\");"
        ),
        Lang::Python => format!(
            "\n    import sys; sys.stderr.write(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"entry\\\", \\\"variable\\\": null, \\\"value\\\": null, \\\"iteration\\\": null }}}}\\n\")\n"
        ),
        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => format!(
            "\n    console.error(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"entry\\\", \\\"variable\\\": null, \\\"value\\\": null, \\\"iteration\\\": null }}}}\");"
        ),
        Lang::Go => format!(
            "\n    fmt.Fprintf(os.Stderr, \"[SCOUT_TRACE] {{{{ \\\"line\\\": %d, \\\"kind\\\": \\\"entry\\\", \\\"variable\\\": null, \\\"value\\\": null, \\\"iteration\\\": null }}}}\\n\", {line})"
        ),
        _ => format!(
            "\n    eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"entry\\\" }}}}\");"
        ),
    }
}

fn format_mutation_probe(lang: Lang, line: u32, var: &str) -> String {
    match lang {
        Lang::Rust => format!(
            "\n    eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"mutation\\\", \\\"variable\\\": \\\"{var}\\\", \\\"value\\\": \\\"{{:?}}\\\", \\\"iteration\\\": null }}}}\", {var});"
        ),
        Lang::Python => format!(
            "\n    import sys; sys.stderr.write(f\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"mutation\\\", \\\"variable\\\": \\\"{var}\\\", \\\"value\\\": \\\"{{repr({var})}}\\\", \\\"iteration\\\": null }}}}\\n\")\n"
        ),
        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => format!(
            "\n    console.error(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"mutation\\\", \\\"variable\\\": \\\"{var}\\\", \\\"value\\\": \\\"\" + JSON.stringify({var}) + \"\\\", \\\"iteration\\\": null }}}}\");"
        ),
        Lang::Go => format!(
            "\n    fmt.Fprintf(os.Stderr, \"[SCOUT_TRACE] {{{{ \\\"line\\\": %d, \\\"kind\\\": \\\"mutation\\\", \\\"variable\\\": \\\"%s\\\", \\\"value\\\": \\\"%v\\\", \\\"iteration\\\": null }}}}\\n\", {line}, \"{var}\", {var})"
        ),
        _ => format!(
            "\n    eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"mutation\\\", \\\"variable\\\": \\\"{var}\\\" }}}}\");"
        ),
    }
}

fn format_branch_probe(lang: Lang, line: u32, branch: &str) -> String {
    match lang {
        Lang::Rust => format!(
            "\n    eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"branch\\\", \\\"variable\\\": null, \\\"value\\\": \\\"{branch}\\\", \\\"iteration\\\": null }}}}\");"
        ),
        Lang::Python => format!(
            "\n    import sys; sys.stderr.write(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"branch\\\", \\\"variable\\\": null, \\\"value\\\": \\\"{branch}\\\", \\\"iteration\\\": null }}}}\\n\")\n"
        ),
        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => format!(
            "\n    console.error(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"branch\\\", \\\"variable\\\": null, \\\"value\\\": \\\"{branch}\\\", \\\"iteration\\\": null }}}}\");"
        ),
        Lang::Go => format!(
            "\n    fmt.Fprintf(os.Stderr, \"[SCOUT_TRACE] {{{{ \\\"line\\\": %d, \\\"kind\\\": \\\"branch\\\", \\\"variable\\\": null, \\\"value\\\": \\\"%s\\\", \\\"iteration\\\": null }}}}\\n\", {line}, \"{branch}\")"
        ),
        _ => format!(
            "\n    eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"branch\\\", \\\"variable\\\": null, \\\"value\\\": \\\"{branch}\\\", \\\"iteration\\\": null }}}}\");"
        ),
    }
}

fn format_loop_pre_probe(lang: Lang, line: u32) -> String {
    match lang {
        Lang::Rust => format!("let mut __scout_iter_{line}: usize = 0;\n    "),
        Lang::Python => format!("__scout_iter_{line} = 0\n    "),
        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => {
            format!("let __scout_iter_{line} = 0;\n    ")
        }
        Lang::Go => format!("var __scout_iter_{line} int = 0;\n    "),
        _ => String::new(),
    }
}

fn format_loop_probe(lang: Lang, line: u32) -> String {
    match lang {
        Lang::Rust => format!(
            "\n    __scout_iter_{line} += 1;\n    if __scout_iter_{line} < 5 || (__scout_iter_{line} % 50 == 0) {{\n        eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"loop\\\", \\\"variable\\\": null, \\\"value\\\": \\\"iter\\\", \\\"iteration\\\": {{}} }}}}\", __scout_iter_{line});\n    }}"
        ),
        Lang::Python => format!(
            "\n    __scout_iter_{line} += 1\n    if __scout_iter_{line} < 5 or (__scout_iter_{line} % 50 == 0):\n        import sys; sys.stderr.write(f\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"loop\\\", \\\"variable\\\": null, \\\"value\\\": \\\"iter\\\", \\\"iteration\\\": {{__scout_iter_{line}}} }}}}\\n\")\n"
        ),
        Lang::TypeScript | Lang::JavaScript | Lang::Tsx => format!(
            "\n    __scout_iter_{line}++;\n    if (__scout_iter_{line} < 5 || (__scout_iter_{line} % 50 === 0)) {{\n        console.error(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"loop\\\", \\\"variable\\\": null, \\\"value\\\": \\\"iter\\\", \\\"iteration\\\": \" + __scout_iter_{line} + \" }}}}\");\n    }}"
        ),
        Lang::Go => format!(
            "\n    __scout_iter_{line}++;\n    if __scout_iter_{line} < 5 || (__scout_iter_{line} % 50 == 0) {{\n        fmt.Fprintf(os.Stderr, \"[SCOUT_TRACE] {{{{ \\\"line\\\": %d, \\\"kind\\\": \\\"loop\\\", \\\"variable\\\": null, \\\"value\\\": \\\"iter\\\", \\\"iteration\\\": %d }}}}\\n\", __scout_iter_{line})\n    }}"
        ),
        _ => format!(
            "\n    eprintln!(\"[SCOUT_TRACE] {{{{ \\\"line\\\": {line}, \\\"kind\\\": \\\"loop\\\", \\\"variable\\\": null, \\\"value\\\": \\\"iter\\\", \\\"iteration\\\": 1 }}}}\");"
        ),
    }
}

/// Parses stderr and stdout for `[SCOUT_TRACE] {json}` entries.
pub fn parse_probe_events(stderr: &str, stdout: &str) -> Vec<TraceEvent> {
    let mut events = Vec::new();
    for stream in [stderr, stdout] {
        for line in stream.lines() {
            if let Some(pos) = line.find("[SCOUT_TRACE]") {
                let json_slice = line[pos + 13..].trim();
                if let Ok(raw) = serde_json::from_str::<RawProbePayload>(json_slice) {
                    let kind = match raw.kind.as_str() {
                        "entry" => TraceEventKind::FunctionEntry,
                        "mutation" => TraceEventKind::VariableMutation,
                        "branch" => TraceEventKind::BranchCondition,
                        "loop" => TraceEventKind::LoopIteration,
                        _ => TraceEventKind::Custom,
                    };
                    events.push(TraceEvent {
                        line: raw.line,
                        kind,
                        variable: raw.variable,
                        value: raw.value,
                        iteration: raw.iteration,
                        payload: json_slice.to_string(),
                    });
                }
            }
        }
    }
    events
}

/// Detects deterministic runtime anomalies across timeline events.
pub fn detect_anomalies(timeline: &mut TraceTimeline) {
    let mut var_numeric_history: HashMap<String, f64> = HashMap::new();
    let mut loop_counts: HashMap<u32, usize> = HashMap::new();

    for ev in &timeline.events {
        // 1. Sudden Zeroing Detection
        if ev.kind == TraceEventKind::VariableMutation {
            if let (Some(ref var), Some(ref val_str)) = (&ev.variable, &ev.value) {
                if let Ok(val_num) = val_str.parse::<f64>() {
                    if let Some(&prev_val) = var_numeric_history.get(var) {
                        if prev_val.abs() > 1e-6 && val_num.abs() < 1e-6 {
                            timeline.anomalies.push(AnomalyFlag {
                                kind: AnomalyKind::SuddenZeroing,
                                line: ev.line,
                                variable: Some(var.clone()),
                                detail: Some(format!("{} -> 0", prev_val)),
                                message: format!("Variable '{}' dropped to zero from {}", var, prev_val),
                            });
                        }
                    }
                    var_numeric_history.insert(var.clone(), val_num);
                }
            }
        }

        // 2. NaN & Infinity Transitions
        if let Some(ref val_str) = ev.value {
            let trimmed = val_str.trim().trim_matches('"');
            let lower = trimmed.to_ascii_lowercase();

            let parsed_float = lower.parse::<f64>().ok();
            let is_nan = parsed_float.map(|f| f.is_nan()).unwrap_or(false)
                || lower == "nan"
                || lower == "+nan"
                || lower == "-nan"
                || lower == "nan_f32"
                || lower == "nan_f64";

            let is_inf = parsed_float.map(|f| f.is_infinite()).unwrap_or(false)
                || lower == "inf"
                || lower == "+inf"
                || lower == "-inf"
                || lower == "infinity"
                || lower == "+infinity"
                || lower == "-infinity";

            if is_nan {
                timeline.anomalies.push(AnomalyFlag {
                    kind: AnomalyKind::NanTransition,
                    line: ev.line,
                    variable: ev.variable.clone(),
                    detail: Some(val_str.clone()),
                    message: format!("Variable transitioned to NaN at line {}", ev.line),
                });
            } else if is_inf {
                timeline.anomalies.push(AnomalyFlag {
                    kind: AnomalyKind::InfTransition,
                    line: ev.line,
                    variable: ev.variable.clone(),
                    detail: Some(val_str.clone()),
                    message: format!("Variable transitioned to Infinity at line {}", ev.line),
                });
            } else if (lower == "none" || lower == "null" || lower == "nil" || lower == "undefined")
                && ev.kind == TraceEventKind::VariableMutation
            {
                timeline.anomalies.push(AnomalyFlag {
                    kind: AnomalyKind::NullTransition,
                    line: ev.line,
                    variable: ev.variable.clone(),
                    detail: Some(val_str.clone()),
                    message: format!("Variable dropped to null/None at line {}", ev.line),
                });
            }
        }

        // 3. Loop Count Tracking & Saturation
        if ev.kind == TraceEventKind::LoopIteration {
            *loop_counts.entry(ev.line).or_insert(0) += 1;
        }
    }

    // Check for Loop Saturation: flag only if loop iterations >= MAX_TRACE_EVENTS (250)
    for (line, count) in loop_counts {
        if count >= MAX_TRACE_EVENTS {
            timeline.anomalies.push(AnomalyFlag {
                kind: AnomalyKind::LoopSaturation,
                line,
                variable: None,
                detail: Some(format!("{} iterations observed", count)),
                message: format!(
                    "Loop at line {} reached iteration limit (possible infinite loop)",
                    line
                ),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ast_probe_injection_rust() {
        let code = r#"
fn calculate_ratio(num: f64, denom: f64) -> f64 {
    let mut x = num;
    if denom == 0.0 {
        return 0.0;
    } else {
        x = x / denom;
    }
    x
}
"#;
        let instrumented = inject_ast_probes(code, Lang::Rust, "calculate_ratio").unwrap();
        assert!(instrumented.contains("[SCOUT_TRACE]"));
        assert!(instrumented.contains("\\\"kind\\\": \\\"entry\\\""));
    }

    #[test]
    fn test_polyglot_probe_statements() {
        let py_entry = format_entry_probe(Lang::Python, 10);
        assert!(py_entry.contains("sys.stderr.write"));

        let py_loop = format_loop_probe(Lang::Python, 20);
        assert!(py_loop.contains("sys.stderr.write"));
        assert!(py_loop.contains("__scout_iter_20 < 5 or (__scout_iter_20 % 50 == 0)"));

        let ts_entry = format_entry_probe(Lang::TypeScript, 10);
        assert!(ts_entry.contains("console.error"));

        let ts_loop = format_loop_probe(Lang::TypeScript, 20);
        assert!(ts_loop.contains("console.error"));
        assert!(ts_loop.contains("__scout_iter_20 < 5 || (__scout_iter_20 % 50 === 0)"));

        let go_entry = format_entry_probe(Lang::Go, 10);
        assert!(go_entry.contains("fmt.Fprintf(os.Stderr"));

        let go_loop = format_loop_probe(Lang::Go, 20);
        assert!(go_loop.contains("fmt.Fprintf(os.Stderr"));
        assert!(go_loop.contains("__scout_iter_20 < 5 || (__scout_iter_20 % 50 == 0)"));

        let rust_loop = format_loop_probe(Lang::Rust, 30);
        assert!(rust_loop.contains("__scout_iter_30 < 5 || (__scout_iter_30 % 50 == 0)"));
    }

    #[test]
    fn test_parse_probe_events_and_capping() {
        let mut stderr = String::new();
        for i in 1..=300 {
            stderr.push_str(&format!(
                "[SCOUT_TRACE] {{\"line\": {}, \"kind\": \"loop\", \"variable\": null, \"value\": null, \"iteration\": {}}}\n",
                10, i
            ));
        }

        let raw = parse_probe_events(&stderr, "");
        assert_eq!(raw.len(), 300);

        let mut timeline = TraceTimeline::new("test_loop", "run_loop");
        timeline.total_events = raw.len();
        if raw.len() > MAX_TRACE_EVENTS {
            timeline.truncated = true;
            timeline.events = raw.into_iter().take(MAX_TRACE_EVENTS).collect();
        }

        assert_eq!(timeline.events.len(), 250);
        assert!(timeline.truncated);
    }

    #[test]
    fn test_detect_sudden_zeroing_anomaly() {
        let mut timeline = TraceTimeline::new("test_zero", "compute");
        timeline.events.push(TraceEvent::mutation(10, "val", "50.0"));
        timeline.events.push(TraceEvent::mutation(12, "val", "0.0"));

        detect_anomalies(&mut timeline);
        assert_eq!(timeline.anomalies.len(), 1);
        assert_eq!(timeline.anomalies[0].kind, AnomalyKind::SuddenZeroing);
        assert_eq!(timeline.anomalies[0].variable.as_deref(), Some("val"));
    }

    #[test]
    fn test_detect_nan_and_inf_anomalies() {
        let mut timeline = TraceTimeline::new("test_nan", "compute");
        timeline.events.push(TraceEvent::mutation(15, "res", "NaN"));
        timeline.events.push(TraceEvent::mutation(20, "inf_res", "Infinity"));
        // Innocent words containing "nan" or "inf" substrings must NOT trigger anomalies
        timeline.events.push(TraceEvent::mutation(25, "fruit", "\"banana\""));
        timeline.events.push(TraceEvent::mutation(26, "topic", "\"finance\""));
        timeline.events.push(TraceEvent::mutation(27, "msg", "\"informational\""));

        detect_anomalies(&mut timeline);
        assert_eq!(timeline.anomalies.len(), 2);
        assert_eq!(timeline.anomalies[0].kind, AnomalyKind::NanTransition);
        assert_eq!(timeline.anomalies[0].line, 15);
        assert_eq!(timeline.anomalies[1].kind, AnomalyKind::InfTransition);
        assert_eq!(timeline.anomalies[1].line, 20);
    }

    #[test]
    fn test_detect_loop_saturation_anomaly() {
        // 1. A loop with few iterations on a truncated timeline should NOT be flagged as LoopSaturation
        let mut timeline_short = TraceTimeline::new("test_short", "loop_fn");
        timeline_short.truncated = true;
        timeline_short.events.push(TraceEvent::loop_iter(42, 1));
        detect_anomalies(&mut timeline_short);
        assert!(!timeline_short
            .anomalies
            .iter()
            .any(|a| a.kind == AnomalyKind::LoopSaturation && a.line == 42));

        // 2. A loop with >= MAX_TRACE_EVENTS (250) iterations SHOULD be flagged as LoopSaturation
        let mut timeline_sat = TraceTimeline::new("test_sat", "loop_fn");
        for _ in 0..MAX_TRACE_EVENTS {
            timeline_sat.events.push(TraceEvent::loop_iter(42, 1));
        }
        detect_anomalies(&mut timeline_sat);
        assert!(timeline_sat
            .anomalies
            .iter()
            .any(|a| a.kind == AnomalyKind::LoopSaturation && a.line == 42));
    }
}
