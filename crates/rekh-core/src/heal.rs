//! Domain types for deterministic closed-loop compiler and linter healing.
//!
//! Provides the core data structures shared between `rekh-shell::heal`,
//! `rekh-shell::tx`, `rekh-daemon`, `rekh-mcp`, and `rekh-cli`.

use crate::Diagnostic;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Categorical fix harvesting channels in the closed-loop auto-healer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticChannel {
    /// Channel A: Exact machine-applicable compiler or linter suggestions.
    CompilerSuggestion,
    /// Channel B: Missing import resolution via index symbol tables.
    MissingImport,
    /// Channel C: Scoped receiver member typo repair with Damerau-Levenshtein distance <= 2.
    MemberTypo,
    /// Code formatter normalization pass.
    Formatter,
}

impl DiagnosticChannel {
    /// Standard single-character identifier for the channel.
    pub fn channel_code(&self) -> char {
        match self {
            DiagnosticChannel::CompilerSuggestion => 'A',
            DiagnosticChannel::MissingImport => 'B',
            DiagnosticChannel::MemberTypo => 'C',
            DiagnosticChannel::Formatter => 'F',
        }
    }

    /// Descriptive name for the diagnostic channel.
    pub fn as_str(&self) -> &'static str {
        match self {
            DiagnosticChannel::CompilerSuggestion => "compiler_suggestion",
            DiagnosticChannel::MissingImport => "missing_import",
            DiagnosticChannel::MemberTypo => "member_typo",
            DiagnosticChannel::Formatter => "formatter",
        }
    }
}

/// Detailed strategy and payload used to synthesize a heal fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HealStrategy {
    /// Compiler emitted an exact machine-applicable span replacement (rustc, eslint, roslyn).
    CompilerMachineApplicable,
    /// Unresolved symbol injected via public export lookup.
    AutoImportInjection { symbol: String, import_stmt: String },
    /// Field or method typo corrected on known receiver type.
    ScopedMemberTypo {
        wrong_name: String,
        fixed_name: String,
        distance: u8,
    },
    /// Formatter pass normalization.
    FormatterPass,
}

impl HealStrategy {
    /// Returns the corresponding diagnostic channel.
    pub fn channel(&self) -> DiagnosticChannel {
        match self {
            HealStrategy::CompilerMachineApplicable => DiagnosticChannel::CompilerSuggestion,
            HealStrategy::AutoImportInjection { .. } => DiagnosticChannel::MissingImport,
            HealStrategy::ScopedMemberTypo { .. } => DiagnosticChannel::MemberTypo,
            HealStrategy::FormatterPass => DiagnosticChannel::Formatter,
        }
    }
}

/// An applied source modification resolving a compiler or linter diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedFix {
    /// Source file path being edited.
    pub file: PathBuf,
    /// 0-based start byte offset in the source buffer.
    pub start_byte: usize,
    /// 0-based end byte offset in the source buffer (exclusive).
    pub end_byte: usize,
    /// Replacement text to splice into `start_byte..end_byte`.
    pub replacement: String,
    /// Synthesis strategy used for this fix.
    pub strategy: HealStrategy,
    /// Optional compiler error code (e.g. "E0425", "CS0246", "TS2304").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic_code: Option<String>,
    /// Optional human-readable description of the fix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl AppliedFix {
    /// The diagnostic channel through which this fix was harvested.
    pub fn channel(&self) -> DiagnosticChannel {
        self.strategy.channel()
    }

    /// Sorts edits descending by start byte then end byte for safe reverse-offset application.
    pub fn sort_reverse_offset(edits: &mut [Self]) {
        edits.sort_by(|a, b| {
            b.start_byte
                .cmp(&a.start_byte)
                .then_with(|| b.end_byte.cmp(&a.end_byte))
        });
    }
}

/// Type alias for compatibility with early prototypes referencing `SpanEdit`.
pub type SpanEdit = AppliedFix;

/// Configuration request for running the closed-loop auto-healer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealRequest {
    /// Target files or directories to heal (empty means all dirty workspace files).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<PathBuf>,
    /// Channels enabled for fix harvesting (defaults to all channels).
    #[serde(default = "default_channels")]
    pub enabled_channels: Vec<DiagnosticChannel>,
    /// Maximum verification loop iterations (default: 2).
    #[serde(default = "default_max_iterations")]
    pub max_iterations: usize,
    /// Dry run mode: synthesize and report fixes without modifying disk.
    #[serde(default)]
    pub dry_run: bool,
    /// Optional compiler check command override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_command: Option<String>,
    /// Session identifier for runbook recording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

fn default_channels() -> Vec<DiagnosticChannel> {
    vec![
        DiagnosticChannel::CompilerSuggestion,
        DiagnosticChannel::MissingImport,
        DiagnosticChannel::MemberTypo,
        DiagnosticChannel::Formatter,
    ]
}

fn default_max_iterations() -> usize {
    2
}

impl Default for HealRequest {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            enabled_channels: default_channels(),
            max_iterations: default_max_iterations(),
            dry_run: false,
            check_command: None,
            session_id: None,
        }
    }
}

/// Verification report produced by the closed-loop auto-healer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealReport {
    /// Initial error count before applying any fixes.
    pub initial_error_count: usize,
    /// Final error count after monotonic verification loop.
    pub final_error_count: usize,
    /// Edits applied during successful healing passes.
    #[serde(alias = "applied_edits")]
    pub applied_fixes: Vec<AppliedFix>,
    /// Whether changes were rolled back due to error non-decrease.
    pub rolled_back: bool,
    /// Execution duration in milliseconds.
    pub elapsed_ms: u64,
    /// Unresolved compiler diagnostics remaining after the heal pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remaining_diagnostics: Vec<Diagnostic>,
}

impl HealReport {
    /// Number of diagnostics resolved by this pass.
    pub fn errors_resolved(&self) -> usize {
        if self.rolled_back {
            0
        } else {
            self.initial_error_count
                .saturating_sub(self.final_error_count)
        }
    }

    /// Returns true if errors were strictly reduced and no rollback occurred,
    /// or if there were zero errors initially and zero final errors.
    pub fn is_success(&self) -> bool {
        !self.rolled_back
            && (self.final_error_count < self.initial_error_count
                || (self.initial_error_count == 0 && self.final_error_count == 0))
    }

    /// Accessor for applied edits (compatible with `applied_edits` field).
    pub fn applied_edits(&self) -> &[AppliedFix] {
        &self.applied_fixes
    }

    /// Standard formatted Markdown summary.
    pub fn summary(&self) -> String {
        format!(
            "### Auto-Heal Report\n- Initial errors: {}\n- Final errors: {}\n- Applied fixes: {}\n- Rolled back: {}\n- Elapsed: {}ms",
            self.initial_error_count,
            self.final_error_count,
            self.applied_fixes.len(),
            self.rolled_back,
            self.elapsed_ms
        )
    }

    /// Stringified list of applied fixes for CLI and JSON output.
    pub fn applied_fixes_strings(&self) -> Vec<String> {
        self.applied_fixes
            .iter()
            .map(|f| {
                f.description.clone().unwrap_or_else(|| {
                    format!(
                        "{}: [{}] {}",
                        f.file.display(),
                        f.strategy.channel().as_str(),
                        f.replacement.trim()
                    )
                })
            })
            .collect()
    }
}

/// Serialized JSON contract matching the Control Plane Rekh CLI specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealCliReport {
    pub success: bool,
    pub initial_error_count: usize,
    pub final_error_count: usize,
    pub applied_fixes_count: usize,
    pub rolled_back: bool,
    pub elapsed_ms: u64,
    pub summary: String,
    pub applied_fixes: Vec<String>,
}

impl From<&HealReport> for HealCliReport {
    fn from(rep: &HealReport) -> Self {
        Self {
            success: rep.is_success(),
            initial_error_count: rep.initial_error_count,
            final_error_count: rep.final_error_count,
            applied_fixes_count: rep.applied_fixes.len(),
            rolled_back: rep.rolled_back,
            elapsed_ms: rep.elapsed_ms,
            summary: rep.summary(),
            applied_fixes: rep.applied_fixes_strings(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_diagnostic_channel_mapping() {
        let s1 = HealStrategy::CompilerMachineApplicable;
        assert_eq!(s1.channel(), DiagnosticChannel::CompilerSuggestion);
        assert_eq!(s1.channel().channel_code(), 'A');

        let s2 = HealStrategy::AutoImportInjection {
            symbol: "HashMap".into(),
            import_stmt: "use std::collections::HashMap;\n".into(),
        };
        assert_eq!(s2.channel(), DiagnosticChannel::MissingImport);
        assert_eq!(s2.channel().channel_code(), 'B');
    }

    #[test]
    fn test_reverse_offset_sorting() {
        let mut edits = vec![
            AppliedFix {
                file: PathBuf::from("src/a.rs"),
                start_byte: 10,
                end_byte: 20,
                replacement: "x".into(),
                strategy: HealStrategy::CompilerMachineApplicable,
                diagnostic_code: None,
                description: None,
            },
            AppliedFix {
                file: PathBuf::from("src/a.rs"),
                start_byte: 50,
                end_byte: 60,
                replacement: "y".into(),
                strategy: HealStrategy::CompilerMachineApplicable,
                diagnostic_code: None,
                description: None,
            },
        ];
        AppliedFix::sort_reverse_offset(&mut edits);
        assert_eq!(edits[0].start_byte, 50);
        assert_eq!(edits[1].start_byte, 10);
    }

    #[test]
    fn test_heal_report_metrics() {
        let report = HealReport {
            initial_error_count: 5,
            final_error_count: 2,
            applied_fixes: Vec::new(),
            rolled_back: false,
            elapsed_ms: 120,
            remaining_diagnostics: Vec::new(),
        };
        assert!(report.is_success());
        assert_eq!(report.errors_resolved(), 3);

        // Clean run (0 initial errors, 0 final errors)
        let clean_report = HealReport {
            initial_error_count: 0,
            final_error_count: 0,
            applied_fixes: Vec::new(),
            rolled_back: false,
            elapsed_ms: 10,
            remaining_diagnostics: Vec::new(),
        };
        assert!(clean_report.is_success());

        // Rolled back report
        let rolled_back_report = HealReport {
            initial_error_count: 3,
            final_error_count: 2,
            applied_fixes: Vec::new(),
            rolled_back: true,
            elapsed_ms: 50,
            remaining_diagnostics: Vec::new(),
        };
        assert!(!rolled_back_report.is_success());
    }

    #[test]
    fn test_heal_cli_report_serialization() {
        let report = HealReport {
            initial_error_count: 2,
            final_error_count: 0,
            applied_fixes: vec![AppliedFix {
                file: PathBuf::from("src/main.rs"),
                start_byte: 10,
                end_byte: 20,
                replacement: "HashMap".into(),
                strategy: HealStrategy::AutoImportInjection {
                    symbol: "HashMap".into(),
                    import_stmt: "use std::collections::HashMap;\n".into(),
                },
                diagnostic_code: Some("E0433".into()),
                description: Some(
                    "src/main.rs: Auto-imported from std::collections::HashMap".into(),
                ),
            }],
            rolled_back: false,
            elapsed_ms: 42,
            remaining_diagnostics: Vec::new(),
        };

        let cli_report = HealCliReport::from(&report);
        assert!(cli_report.success);
        assert_eq!(cli_report.initial_error_count, 2);
        assert_eq!(cli_report.final_error_count, 0);
        assert_eq!(cli_report.applied_fixes_count, 1);
        assert!(!cli_report.rolled_back);
        assert_eq!(cli_report.elapsed_ms, 42);
        assert!(cli_report.summary.contains("Auto-Heal Report"));
        assert_eq!(
            cli_report.applied_fixes,
            vec!["src/main.rs: Auto-imported from std::collections::HashMap".to_string()]
        );

        let json_str = serde_json::to_string(&cli_report).expect("serialize");
        let parsed: HealCliReport = serde_json::from_str(&json_str).expect("deserialize");
        assert_eq!(parsed, cli_report);
    }
}
