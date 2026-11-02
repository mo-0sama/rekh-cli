//! Execution reports and deltas for shell commands and tools.

use crate::{Diagnostic, FailingTest};
use serde::{Deserialize, Serialize};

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_run_report_succeeded() {
        let mut report = RunReport {
            command: "cargo test".into(),
            exit_code: Some(0),
            timed_out: false,
            elapsed_ms: 100,
            cached: false,
            tool: "cargo".into(),
            summary: None,
            diagnostics: Vec::new(),
            failing_tests: Vec::new(),
            facts: Vec::new(),
            excerpt: None,
            raw_handle: None,
            raw_tokens: 50,
            delta: None,
            drain_delta: None,
        };
        assert!(report.succeeded());

        report.exit_code = Some(1);
        assert!(!report.succeeded());

        report.exit_code = None;
        assert!(!report.succeeded());
    }

    #[test]
    fn test_drain_delta_has_content() {
        let empty = DrainDelta {
            new_templates: Vec::new(),
            gone_templates: Vec::new(),
            unchanged_count: 0,
        };
        assert!(!empty.has_content());

        let with_new = DrainDelta {
            new_templates: vec![("template".into(), 1)],
            gone_templates: Vec::new(),
            unchanged_count: 0,
        };
        assert!(with_new.has_content());

        let with_unchanged = DrainDelta {
            new_templates: Vec::new(),
            gone_templates: Vec::new(),
            unchanged_count: 3,
        };
        assert!(with_unchanged.has_content());
    }
}
