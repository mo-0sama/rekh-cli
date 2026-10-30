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

pub use regression::{correlate_regression, format_regression_markdown, RegressionReport, SuspectHunk};

use anyhow::Result;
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
            let key = format!("run\0{command}\0{}\0{fp:016x}\0{}", opts.cwd.display(), opts.excerpt_budget);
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

    let unexplained = parsed.diagnostics.is_empty() && parsed.failing_tests.is_empty() && parsed.facts.is_empty();
    let needs_excerpt = out.timed_out || (unexplained && (out.exit_code != Some(0) || parsed.summary.is_none()));
    let compressed = scout_pack::compress::compress(&combined, opts.excerpt_budget);
    let excerpt = (needs_excerpt && !compressed.text.trim().is_empty()).then(|| compressed.text.clone());

    let raw_handle = match store {
        Some(store) => {
            let raw = format!("$ {command}\n--- stdout ---\n{}\n--- stderr ---\n{}", out.stdout, out.stderr);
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
    };

    if let (Some(store), Some(key)) = (store, &cache_key) {
        if !report.timed_out {
            store.cache_put(key, &serde_json::to_string(&report)?)?;
        }
    }
    Ok(report)
}
