//! Shell execution that returns *understanding*, not text.
//!
//! [`execute`] runs a command (with timeout, process-group kill and a safety policy),
//! parses the output with a tool-aware parser, keeps the raw output behind an expand
//! handle, and caches results keyed by a fingerprint of the workspace state.

pub mod fingerprint;
pub mod parsers;
pub mod policy;
pub mod regression;
pub mod runner;

pub use regression::{
    correlate_regression, format_regression_markdown, RegressionReport, SuspectHunk,
};

use anyhow::Result;
use rusqlite::OptionalExtension;
use scout_core::{Diagnostic, FailingTest};
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;
use xxhash_rust::xxh3::xxh3_64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub command: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    pub cached: bool,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
    pub failing_tests: Vec<FailingTest>,
    pub facts: Vec<String>,
    /// Compressed raw output, present only when parsing alone does not explain the result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_handle: Option<String>,
    pub raw_tokens: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta: Option<RunDelta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drain_delta: Option<DrainDelta>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DrainDelta {
    pub new_templates: Vec<(String, usize)>,
    pub gone_templates: Vec<String>,
    pub unchanged_count: usize,
}

impl DrainDelta {
    pub fn has_content(&self) -> bool {
        !self.new_templates.is_empty()
            || !self.gone_templates.is_empty()
            || self.unchanged_count > 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunDelta {
    pub previous_turn: usize,
    pub new_diagnostics: Vec<Diagnostic>,
    pub fixed_diagnostics: Vec<Diagnostic>,
    pub still_failing_count: usize,
}

impl RunReport {
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0)
    }
}

#[derive(Debug, Clone)]
pub struct ExecOptions {
    pub cwd: PathBuf,
    pub timeout: Duration,
    pub use_cache: bool,
    pub allow_unsafe: bool,
    /// Token budget for the excerpt of raw output.
    pub excerpt_budget: usize,
}

pub fn execute(store: Option<&Store>, command: &str, opts: &ExecOptions) -> Result<RunReport> {
    if !opts.allow_unsafe {
        policy::check(command)?;
    }

    let cache_key = (opts.use_cache && store.is_some() && fingerprint::is_cacheable(command))
        .then(|| fingerprint::workspace(&opts.cwd))
        .flatten()
        .map(|fp| {
            let key = format!(
                "run\0{command}\0{}\0{fp:016x}\0{}",
                opts.cwd.display(),
                opts.excerpt_budget
            );
            format!("run:{:016x}", xxh3_64(key.as_bytes()))
        });

    if let (Some(store), Some(key)) = (store, &cache_key) {
        if let Some(hit) = store.cache_get(key)? {
            if let Ok(mut report) = serde_json::from_str::<RunReport>(&hit) {
                report.cached = true;
                return Ok(report);
            }
        }
    }

    let out = runner::run(command, &opts.cwd, opts.timeout)?;
    let combined = scout_pack::ansi::clean(&format!("{}\n{}", out.stdout, out.stderr));
    let parsed = parsers::parse(command, &combined);

    let unexplained =
        parsed.diagnostics.is_empty() && parsed.failing_tests.is_empty() && parsed.facts.is_empty();
    let needs_excerpt =
        out.timed_out || (unexplained && (out.exit_code != Some(0) || parsed.summary.is_none()));
    let compressed = scout_pack::compress::compress(&combined, opts.excerpt_budget);
    // JSON/NDJSON/CSV on stdout is encoded as data (TOON/CSV, sampled rows), not squeezed as log
    // lines, which would drop a minified blob entirely.
    let structured_excerpt = (needs_excerpt && unexplained)
        .then(|| {
            scout_data::process(
                &out.stdout,
                &scout_data::Options {
                    budget: opts.excerpt_budget,
                    redact: false,
                    ..Default::default()
                },
            )
            .ok()
        })
        .flatten()
        .map(|d| {
            let err = out.stderr.trim();
            if err.is_empty() {
                d.text
            } else {
                let e = scout_pack::compress::compress(err, (opts.excerpt_budget / 4).max(50));
                format!("{}\n--- stderr ---\n{}", d.text, e.text)
            }
        });
    let excerpt = structured_excerpt.or_else(|| {
        (needs_excerpt && !compressed.text.trim().is_empty()).then(|| compressed.text.clone())
    });

    let raw_handle = match store {
        Some(store) => {
            let raw = format!(
                "$ {command}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                out.stdout, out.stderr
            );
            Some(store.put("cmd", command, raw.as_bytes())?)
        }
        None => None,
    };

    let report = RunReport {
        command: command.to_string(),
        exit_code: out.exit_code,
        timed_out: out.timed_out,
        elapsed_ms: out.elapsed_ms,
        cached: false,
        tool: parsed.tool.to_string(),
        summary: parsed.summary,
        diagnostics: parsed.diagnostics,
        failing_tests: parsed.failing_tests,
        facts: parsed.facts,
        excerpt,
        raw_handle,
        raw_tokens: compressed.raw_tokens,
        delta: None,
        drain_delta: None,
    };

    if let (Some(store), Some(key)) = (store, &cache_key) {
        if !report.timed_out {
            store.cache_put(key, &serde_json::to_string(&report)?)?;
        }
    }
    Ok(report)
}

pub fn compute_and_record_run_delta(
    store: &Store,
    session_id: &str,
    command: &str,
    report: &mut RunReport,
) -> Result<()> {
    let current_turn = store.advance_session_turn(session_id)?;

    // 1. Find previous turn for this command
    let prev_turn: Option<i64> = store
        .conn()
        .query_row(
            "SELECT MAX(turn) FROM session_run_diagnostics WHERE session_id = ?1 AND command = ?2 AND turn < ?3",
            rusqlite::params![session_id, command, current_turn as i64],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    // 2. Stable keys for current diagnostics; failing tests are tracked the same way.
    let mut curr_diags: std::collections::HashMap<String, Diagnostic> =
        std::collections::HashMap::new();

    let test_diags = report.failing_tests.iter().map(|t| Diagnostic {
        severity: scout_core::Severity::Error,
        code: Some("test".to_string()),
        file: None,
        line: None,
        col: None,
        message: format!("FAILED {}", t.name),
    });
    for d in report.diagnostics.iter().cloned().chain(test_diags) {
        let key = make_diag_key(&d);
        curr_diags.entry(key).or_insert(d);
    }

    // 3. If previous turn exists, load previous diagnostics
    if let Some(prev_t) = prev_turn {
        let mut stmt = store.conn().prepare(
            "SELECT diag_key, severity, code, file, line, col, message
             FROM session_run_diagnostics
             WHERE session_id = ?1 AND command = ?2 AND turn = ?3 AND diag_key != ?4",
        )?;

        let mut prev_diags: std::collections::HashMap<String, Diagnostic> =
            std::collections::HashMap::new();
        let rows = stmt.query_map(
            rusqlite::params![session_id, command, prev_t, CLEAN_RUN_KEY],
            |r| {
                let key: String = r.get(0)?;
                let sev_str: String = r.get(1)?;
                let code: Option<String> = r.get(2)?;
                let file: Option<String> = r.get(3)?;
                let line: Option<u32> = r.get(4)?;
                let col: Option<u32> = r.get(5)?;
                let message: String = r.get(6)?;
                let severity = match sev_str.as_str() {
                    "warning" => scout_core::Severity::Warning,
                    _ => scout_core::Severity::Error,
                };
                Ok((
                    key,
                    Diagnostic {
                        severity,
                        code,
                        file,
                        line,
                        col,
                        message,
                    },
                ))
            },
        )?;

        for r in rows {
            let (k, d) = r?;
            prev_diags.insert(k, d);
        }

        let mut new_diagnostics = Vec::new();
        let mut still_failing_count = 0;

        for (k, d) in &curr_diags {
            if prev_diags.contains_key(k) {
                still_failing_count += 1;
            } else {
                new_diagnostics.push(d.clone());
            }
        }

        let mut fixed_diagnostics = Vec::new();
        for (k, d) in &prev_diags {
            if !curr_diags.contains_key(k) {
                fixed_diagnostics.push(d.clone());
            }
        }

        new_diagnostics.sort_by(|a, b| a.message.cmp(&b.message));
        fixed_diagnostics.sort_by(|a, b| a.message.cmp(&b.message));

        report.delta = Some(RunDelta {
            previous_turn: prev_t as usize,
            new_diagnostics,
            fixed_diagnostics,
            still_failing_count,
        });
    }

    // 4. Save current diagnostics to session_run_diagnostics
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    // A clean run leaves a marker row so the next run compares against it, not an older failure.
    if curr_diags.is_empty() {
        store.conn().execute(
            "INSERT INTO session_run_diagnostics (session_id, command, turn, diag_key, severity, code, file, line, col, message, created_at)
             VALUES (?1, ?2, ?3, ?4, 'error', NULL, NULL, NULL, NULL, '', ?5)",
            rusqlite::params![session_id, command, current_turn as i64, CLEAN_RUN_KEY, now],
        )?;
    }

    for (key, d) in &curr_diags {
        let sev_str = match d.severity {
            scout_core::Severity::Error => "error",
            scout_core::Severity::Warning => "warning",
        };
        store.conn().execute(
            "INSERT INTO session_run_diagnostics (session_id, command, turn, diag_key, severity, code, file, line, col, message, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            rusqlite::params![
                session_id,
                command,
                current_turn as i64,
                key,
                sev_str,
                d.code,
                d.file,
                d.line,
                d.col,
                d.message,
                now,
            ],
        )?;
    }

    Ok(())
}

pub fn extract_raw_output(raw: &str) -> String {
    let mut out = String::new();
    if let Some(pos) = raw.find("--- stdout ---\n") {
        let after = &raw[pos + "--- stdout ---\n".len()..];
        if let Some(err_pos) = after.find("\n--- stderr ---\n") {
            let stdout = &after[..err_pos];
            let stderr = &after[err_pos + "\n--- stderr ---\n".len()..];
            out.push_str(stdout);
            if !stderr.is_empty() {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(stderr);
            }
        } else {
            out.push_str(after);
        }
    } else {
        out.push_str(raw);
    }
    out
}

pub fn compute_and_record_drain_delta(
    store: &Store,
    session_id: &str,
    command: &str,
    combined_output: &str,
    turn: usize,
) -> Result<Option<DrainDelta>> {
    let mut drain = scout_pack::drain::Drain::new(0.5);
    for (i, line) in combined_output.lines().enumerate() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            drain.add(i, trimmed);
        }
    }

    let mut current_map: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for c in drain.clusters() {
        *current_map.entry(c.template_text()).or_default() += c.count;
    }

    let current_templates: Vec<(String, usize)> =
        current_map.iter().map(|(k, v)| (k.clone(), *v)).collect();

    let prev_turn: Option<i64> = store
        .conn()
        .query_row(
            "SELECT MAX(turn) FROM session_run_drain WHERE session_id = ?1 AND command = ?2 AND turn < ?3",
            rusqlite::params![session_id, command, turn as i64],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    let delta = if let Some(prev_t) = prev_turn {
        let prev_templates = store.load_drain_templates(session_id, command, prev_t as usize)?;
        let prev_map: std::collections::BTreeMap<String, usize> =
            prev_templates.into_iter().collect();

        let mut new_templates = Vec::new();
        let mut unchanged_count = 0;

        for (tmpl, cnt) in &current_map {
            if prev_map.contains_key(tmpl) {
                unchanged_count += 1;
            } else {
                new_templates.push((tmpl.clone(), *cnt));
            }
        }

        let mut gone_templates = Vec::new();
        for tmpl in prev_map.keys() {
            if !current_map.contains_key(tmpl) {
                gone_templates.push(tmpl.clone());
            }
        }

        Some(DrainDelta {
            new_templates,
            gone_templates,
            unchanged_count,
        })
    } else {
        None
    };

    store.save_drain_templates(session_id, command, turn, &current_templates)?;

    Ok(delta)
}

/// Marker row recorded for runs with no diagnostics (never a real key: it contains NUL).
const CLEAN_RUN_KEY: &str = "\u{0}clean";

/// Order-independent key: numbers, hex ids and quoted names are masked so the same
/// diagnostic keeps one key regardless of what else the run printed.
fn make_diag_key(d: &Diagnostic) -> String {
    let file = d.file.as_deref().unwrap_or("<unknown>");
    let code = d.code.as_deref().unwrap_or("");
    let mut template = String::with_capacity(d.message.len());
    let mut chars = d.message.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            while chars
                .peek()
                .is_some_and(|n| n.is_ascii_hexdigit() || *n == 'x')
            {
                chars.next();
            }
            template.push('#');
        } else {
            template.push(c);
        }
    }
    format!(
        "{file}::{code}::{}",
        template.split_whitespace().collect::<Vec<_>>().join(" ")
    )
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn diag_key_is_independent_of_other_messages_and_masks_numbers() {
        let mk = |m: &str| Diagnostic {
            severity: scout_core::Severity::Error,
            code: Some("E1".into()),
            file: Some("a.rs".into()),
            line: Some(1),
            col: None,
            message: m.into(),
        };
        assert_eq!(
            make_diag_key(&mk("expected 3 args, found 4")),
            make_diag_key(&mk("expected 5 args, found 9"))
        );
        assert_ne!(
            make_diag_key(&mk("mismatched types")),
            make_diag_key(&mk("unresolved import"))
        );
    }

    #[test]
    fn drain_delta_computation() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let session = "sess-drain";
        let cmd = "run_app";

        let out1 = "INFO starting worker 1\nINFO starting worker 2\nINFO starting worker 3";
        let delta1 = compute_and_record_drain_delta(&store, session, cmd, out1, 1).unwrap();
        assert!(delta1.is_none());

        let out2 = "INFO starting worker 1\nINFO starting worker 2\nERROR worker 2 died";
        let delta2 = compute_and_record_drain_delta(&store, session, cmd, out2, 2).unwrap();
        assert!(delta2.is_some());
        let d = delta2.unwrap();
        assert_eq!(d.unchanged_count, 1);
        assert_eq!(d.new_templates.len(), 1);
        assert_eq!(d.gone_templates.len(), 0);

        let out3 = "ERROR worker 2 died";
        let delta3 = compute_and_record_drain_delta(&store, session, cmd, out3, 3).unwrap();
        let d3 = delta3.unwrap();
        assert_eq!(d3.gone_templates.len(), 1);
        assert_eq!(d3.unchanged_count, 1);
        assert_eq!(d3.new_templates.len(), 0);
    }
}
