//! Domain models for ephemeral AST runtime tracing and value anomaly detection.
//!
//! Shared between `scout-code::trace_instrument`, `scout-shell::trace_runner`,
//! `scout-shell::tx`, `scout-mcp`, and `scout-cli`.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Injection point categorization for ephemeral AST probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceEventKind {
    /// Entry point of function: captures input parameters and initial arguments.
    FunctionEntry,
    /// Variable assignment or mutation: captures modified variable and new value.
    VariableMutation,
    /// Branch decision: captures taken path (`if`, `match`, `switch`).
    BranchCondition,
    /// Loop iteration header: captures loop index and sampled counter.
    LoopIteration,
    /// User or custom probe emission.
    Custom,
}

impl TraceEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            TraceEventKind::FunctionEntry => "entry",
            TraceEventKind::VariableMutation => "mutation",
            TraceEventKind::BranchCondition => "branch",
            TraceEventKind::LoopIteration => "loop",
            TraceEventKind::Custom => "custom",
        }
    }
}

/// A single runtime value event recorded by an ephemeral AST probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceEvent {
    /// 1-based source line where the probe was injected.
    pub line: u32,
    /// Injection classification for this event.
    pub kind: TraceEventKind,
    /// Identifier of the variable being inspected (if applicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable: Option<String>,
    /// Serialized runtime string representation of the variable's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Optional loop iteration counter for loop header probes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration: Option<u32>,
    /// Full raw payload text emitted by the probe.
    pub payload: String,
}

impl TraceEvent {
    /// Constructor for a function entry probe event.
    pub fn entry(line: u32, vars_summary: impl Into<String>) -> Self {
        let payload = vars_summary.into();
        Self {
            line,
            kind: TraceEventKind::FunctionEntry,
            variable: None,
            value: Some(payload.clone()),
            iteration: None,
            payload,
        }
    }

    /// Constructor for a variable mutation probe event.
    pub fn mutation(
        line: u32,
        var: impl Into<String>,
        val: impl Into<String>,
    ) -> Self {
        let var_str = var.into();
        let val_str = val.into();
        let payload = format!("{var_str} = {val_str}");
        Self {
            line,
            kind: TraceEventKind::VariableMutation,
            variable: Some(var_str),
            value: Some(val_str),
            iteration: None,
            payload,
        }
    }

    /// Constructor for a branch decision probe event.
    pub fn branch(line: u32, condition_summary: impl Into<String>) -> Self {
        let payload = condition_summary.into();
        Self {
            line,
            kind: TraceEventKind::BranchCondition,
            variable: None,
            value: Some(payload.clone()),
            iteration: None,
            payload,
        }
    }

    /// Constructor for a loop iteration probe event.
    pub fn loop_iter(line: u32, iter: u32) -> Self {
        Self {
            line,
            kind: TraceEventKind::LoopIteration,
            variable: None,
            value: Some(format!("iter #{iter}")),
            iteration: Some(iter),
            payload: format!("Loop line {line} iteration {iter}"),
        }
    }
}

/// Category of runtime anomalies detected from trace event patterns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind {
    /// A numeric accumulator was non-zero and abruptly dropped to zero.
    SuddenZeroing,
    /// A variable transitioned to NaN (Not a Number).
    NanTransition,
    /// A variable transitioned to positive or negative infinity.
    InfTransition,
    /// A variable unexpectedly became null, None, or nil.
    NullTransition,
    /// A result or expression produced an unhandled Err or exception.
    ErrTransition,
    /// A loop executed 0 times on non-empty input.
    LoopStarvation,
    /// A loop reached the iteration safety ceiling (e.g. >= 250), indicating runaway looping.
    LoopSaturation,
}

impl AnomalyKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AnomalyKind::SuddenZeroing => "sudden_zeroing",
            AnomalyKind::NanTransition => "nan_transition",
            AnomalyKind::InfTransition => "inf_transition",
            AnomalyKind::NullTransition => "null_transition",
            AnomalyKind::ErrTransition => "err_transition",
            AnomalyKind::LoopStarvation => "loop_starvation",
            AnomalyKind::LoopSaturation => "loop_saturation",
        }
    }
}

/// A flagged runtime anomaly discovered during trace event analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnomalyFlag {
    /// Category of the anomaly.
    pub kind: AnomalyKind,
    /// 1-based line number where the anomaly materialized.
    pub line: u32,
    /// Target variable involved in the anomaly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable: Option<String>,
    /// Before/after detail or state context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Human-readable explanation.
    pub message: String,
}

impl fmt::Display for AnomalyFlag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "⚠️ ANOMALY [Line {}]: {}", self.line, self.message)
    }
}

/// Complete runtime value timeline captured during ephemeral test execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceTimeline {
    /// Name of the test that was executed under tracing.
    pub test_name: String,
    /// Target function or symbol instrumented with probes.
    pub target_function: String,
    /// Ordered sequence of captured runtime events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<TraceEvent>,
    /// Flagged runtime anomalies detected across events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anomalies: Vec<AnomalyFlag>,
    /// Total events emitted before safety truncation (capped at 250).
    pub total_events: usize,
    /// True if event collection was capped by safety limit.
    pub truncated: bool,
}

impl TraceTimeline {
    /// Creates a new empty timeline.
    pub fn new(test_name: impl Into<String>, target_function: impl Into<String>) -> Self {
        Self {
            test_name: test_name.into(),
            target_function: target_function.into(),
            events: Vec::new(),
            anomalies: Vec::new(),
            total_events: 0,
            truncated: false,
        }
    }

    /// True if one or more anomalies were flagged.
    pub fn has_anomalies(&self) -> bool {
        !self.anomalies.is_empty()
    }

    /// Formats the timeline into a compact Markdown table with anomaly highlights.
    pub fn to_markdown_table(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "### Runtime Value Timeline: `{}` (via test `{}`)\n\n",
            self.target_function, self.test_name
        ));

        if self.has_anomalies() {
            out.push_str("#### Flagged Anomalies:\n");
            for a in &self.anomalies {
                out.push_str(&format!("- {a}\n"));
            }
            out.push('\n');
        }

        out.push_str("| Line | Event | Variable | Value | Anomaly |\n");
        out.push_str("| :--- | :--- | :--- | :--- | :--- |\n");

        for ev in &self.events {
            let var_str = ev.variable.as_deref().unwrap_or("-");
            let val_str = ev.value.as_deref().unwrap_or("-");
            let matching_anomaly = self.anomalies.iter().find(|a| a.line == ev.line);
            let anomaly_col = match matching_anomaly {
                Some(a) => format!("⚠️ {}", a.kind.as_str()),
                None => "-".to_string(),
            };

            out.push_str(&format!(
                "| {} | {} | `{}` | `{}` | {} |\n",
                ev.line,
                ev.kind.as_str(),
                var_str,
                val_str,
                anomaly_col
            ));
        }

        if self.truncated {
            out.push_str("\n> *Note: Trace output reached 250-event limit and was safely truncated.*\n");
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trace_timeline_markdown_table_and_anomalies() {
        let mut timeline = TraceTimeline::new("test_calc", "calculate_ratio");
        timeline.events.push(TraceEvent::entry(10, "denom: 5"));
        timeline.events.push(TraceEvent::mutation(12, "denom", "0"));

        timeline.anomalies.push(AnomalyFlag {
            kind: AnomalyKind::SuddenZeroing,
            line: 12,
            variable: Some("denom".into()),
            detail: Some("5 -> 0".into()),
            message: "Variable 'denom' dropped to 0".into(),
        });

        assert!(timeline.has_anomalies());
        let md = timeline.to_markdown_table();
        assert!(md.contains("⚠️ ANOMALY [Line 12]"));
        assert!(md.contains("calculate_ratio"));
        assert!(md.contains("| 12 | mutation | `denom` | `0` | ⚠️ sudden_zeroing |"));
    }
}
