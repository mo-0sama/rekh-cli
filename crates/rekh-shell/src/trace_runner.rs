//! Ephemeral AST runtime tracer with Tree-sitter probe injection, process execution,
//! 250-event capped timeline collection, anomaly detection, and RAII rollback.

use anyhow::{bail, Context, Result};
use scout_core::trace::{AnomalyFlag, AnomalyKind, TraceEvent, TraceEventKind, TraceTimeline};
use scout_core::Lang;
use scout_store::snapshot::WorkspaceRollbackGuard;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Maximum number of trace events collected per execution to protect token budgets.
pub const MAX_TRACE_EVENTS: usize = scout_code::trace_instrument::DEFAULT_TRACE_CAP;

/// Re-exported so existing callers keep using `trace_runner::inject_ast_probes`.
pub use scout_code::trace_instrument::inject_ast_probes;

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

        // 4. Execute test command using runner. Probes append JSONL to REKH_TRACE_FILE and stop
        //    themselves at REKH_TRACE_CAP events, so the cap holds inside the traced process.
        let trace_file = std::env::temp_dir().join(format!(
            "rekh-trace-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_file(&trace_file);
        let wrapped = wrap_command_env(test_command, &trace_file, options.max_events);
        let run_res = crate::runner::run(&wrapped, &options.cwd, options.timeout);

        // Guard automatically restores original file on drop, but we drop explicitly here
        drop(guard);

        let run_output = run_res?;

        // 5. Parse timeline events from captured output
        let mut timeline = TraceTimeline::new(test_command, target_spec);
        let file_text = fs::read_to_string(&trace_file).unwrap_or_default();
        let _ = fs::remove_file(&trace_file);
        let mut raw_events = parse_jsonl_events(&file_text);
        if raw_events.is_empty() {
            raw_events = parse_probe_events(&run_output.stderr, &run_output.stdout);
        }

        timeline.total_events = raw_events.len();
        // The in-process cap stops emission at exactly `max_events`, so hitting it means truncation.
        if raw_events.len() >= options.max_events {
            timeline.truncated = true;
        }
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

fn event_from_json(json_slice: &str) -> Option<TraceEvent> {
    let raw = serde_json::from_str::<RawProbePayload>(json_slice).ok()?;
    let kind = match raw.kind.as_str() {
        "entry" => TraceEventKind::FunctionEntry,
        "mutation" => TraceEventKind::VariableMutation,
        "branch" => TraceEventKind::BranchCondition,
        "loop" => TraceEventKind::LoopIteration,
        _ => TraceEventKind::Custom,
    };
    Some(TraceEvent {
        line: raw.line,
        kind,
        variable: raw.variable,
        value: raw.value,
        iteration: raw.iteration,
        payload: json_slice.to_string(),
    })
}

/// Parses the JSONL file transport (`REKH_TRACE_FILE`): one probe object per line.
pub fn parse_jsonl_events(text: &str) -> Vec<TraceEvent> {
    text.lines()
        .filter_map(|l| event_from_json(l.trim()))
        .collect()
}

/// Prefixes `command` with the tracing environment (POSIX shells). On Windows the file
/// transport is skipped and probes fall back to stderr.
pub(crate) fn wrap_command_env(command: &str, trace_file: &Path, cap: usize) -> String {
    if cfg!(windows) {
        return command.to_string();
    }
    let quoted = trace_file.to_string_lossy().replace('\'', "'\\''");
    format!("REKH_TRACE_FILE='{quoted}' REKH_TRACE_CAP={cap} {command}")
}

/// Parses stderr and stdout for `[REKH_TRACE] {json}` (or legacy `[SCOUT_TRACE]`) entries.
pub fn parse_probe_events(stderr: &str, stdout: &str) -> Vec<TraceEvent> {
    let mut events = Vec::new();
    for stream in [stderr, stdout] {
        for line in stream.lines() {
            let marker = ["[REKH_TRACE]", "[SCOUT_TRACE]"]
                .iter()
                .find_map(|m| line.find(m).map(|p| p + m.len()));
            if let Some(start) = marker {
                if let Some(ev) = event_from_json(line[start..].trim()) {
                    events.push(ev);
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
                                message: format!(
                                    "Variable '{}' dropped to zero from {}",
                                    var, prev_val
                                ),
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
        assert!(instrumented.contains("fn __rekh_trace("));
        assert!(instrumented.contains("\"entry\""));
        assert!(instrumented.contains("\"branch\""));
        // The assignment probe must land after the `;`, not inside the statement.
        assert!(instrumented.contains("x = x / denom;\n    __rekh_trace("));
    }

    #[test]
    fn test_probe_injection_other_languages() {
        let py = "def f(a):\n    t = 0\n    for i in range(a):\n        t = t + i\n    return t\n";
        let out = inject_ast_probes(py, Lang::Python, "f").unwrap();
        assert!(out.contains("def __rekh_trace("));
        assert!(out.contains("__rekh_iter_"));

        let cs = "class C {\n  int F(int a) {\n    int t = 0;\n    foreach (var x in new[]{1,2}) { t += x; }\n    if (a > 0) { t = 1; } else { t = 2; }\n    return t;\n  }\n}\n";
        let out = inject_ast_probes(cs, Lang::CSharp, "F").unwrap();
        assert!(out.contains("__RekhTrace.Emit("));
        assert!(out.contains("internal static class __RekhTrace"));
        assert!(out.contains("\"branch\""));

        let ts = "function g(n: number) {\n  let s = 0;\n  for (let i = 0; i < n; i++) { s = s + i; }\n  return s;\n}\n";
        let out = inject_ast_probes(ts, Lang::TypeScript, "g").unwrap();
        assert!(out.contains("function __rekh_trace("));
        assert!(out.contains("\"loop\""));

        let go = "package main\n\nfunc h(n int) int {\n\tt := 0\n\tfor i := 0; i < n; i++ {\n\t\tt = t + i\n\t}\n\treturn t\n}\n";
        let out = inject_ast_probes(go, Lang::Go, "h").unwrap();
        assert!(out.contains("__rekh_atomic"));
        assert!(out.contains("func __rekh_trace("));
    }

    #[test]
    fn test_jsonl_transport_roundtrip() {
        let text = "{\"line\": 3, \"kind\": \"entry\", \"variable\": null, \"value\": null, \"iteration\": null}\nnot json\n{\"line\": 4, \"kind\": \"mutation\", \"variable\": \"x\", \"value\": \"5\", \"iteration\": null}\n";
        let evs = parse_jsonl_events(text);
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[1].variable.as_deref(), Some("x"));
        let wrapped = wrap_command_env("cargo test", Path::new("/tmp/a b.jsonl"), 250);
        if !cfg!(windows) {
            assert!(wrapped.starts_with("REKH_TRACE_FILE='/tmp/a b.jsonl' REKH_TRACE_CAP=250 "));
        }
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
        timeline
            .events
            .push(TraceEvent::mutation(10, "val", "50.0"));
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
        timeline
            .events
            .push(TraceEvent::mutation(20, "inf_res", "Infinity"));
        // Innocent words containing "nan" or "inf" substrings must NOT trigger anomalies
        timeline
            .events
            .push(TraceEvent::mutation(25, "fruit", "\"banana\""));
        timeline
            .events
            .push(TraceEvent::mutation(26, "topic", "\"finance\""));
        timeline
            .events
            .push(TraceEvent::mutation(27, "msg", "\"informational\""));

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
