//! Transactional execution types for the Scout patch-heal-test pipeline.
//!
//! Defined in `scout-core::tx` to allow atomic transaction requests and receipts
//! to cross between `scout-shell`, `scout-code`, `scout-mcp`, and `scout-cli`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Position specifier for parameter insertion in `MorphOp::AddParam`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ParamPosition {
    /// Append as the final argument in the parameter list.
    #[default]
    Last,
    /// Prepend as the first argument in the parameter list.
    First,
    /// Insert at a specific 0-based index.
    Index(usize),
}

/// Semantic AST codemod operations executed prior to patching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MorphOp {
    /// Cross-workspace parameter addition across signature declaration and all call sites.
    AddParam {
        /// Target function/method symbol (e.g. "RouterService::route_request").
        symbol: String,
        /// Parameter declaration (e.g. "timeout_ms: u64").
        decl: String,
        /// Default argument literal at call sites (e.g. "5000").
        call_arg: String,
        /// Parameter positioning.
        #[serde(default)]
        pos: ParamPosition,
    },
    /// Cross-workspace parameter removal across declaration and all call sites.
    RmParam {
        /// Target function/method symbol.
        symbol: String,
        /// Parameter name to remove.
        param_name: String,
    },
    /// Automated function extraction from a line range with live-variable analysis.
    ExtractFn {
        /// File containing the block to extract.
        path: PathBuf,
        /// 1-based start line of the block.
        start_line: usize,
        /// 1-based end line of the block (inclusive).
        end_line: usize,
        /// Identifier for the newly extracted function.
        name: String,
    },
    /// Exemplar-driven pattern cloning with AST hollowing.
    Mimic {
        /// Source pattern name (e.g. "Order").
        from: String,
        /// Target pattern name (e.g. "Invoice").
        to: String,
        /// Optional directory scope filter.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<PathBuf>,
    },
    /// Arbitrary or raw CLI morph command for forward extensibility.
    Custom {
        command: String,
    },
}

/// Concrete patch operations to apply to workspace files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PatchOp {
    /// Unified diff (standard `diff -u` or git hunk) targeted to a file.
    UnifiedDiff {
        path: PathBuf,
        diff: String,
        #[serde(default)]
        force: bool,
    },
    /// Exact byte-span replacement in a target file.
    SpanReplace {
        path: PathBuf,
        start_byte: usize,
        end_byte: usize,
        replacement: String,
    },
    /// Direct file overwrite or creation.
    FileWrite {
        path: PathBuf,
        content: String,
    },
    /// File deletion.
    FileDelete {
        path: PathBuf,
    },
}

impl PatchOp {
    /// Returns the primary file path affected by this patch operation.
    pub fn path(&self) -> &Path {
        match self {
            PatchOp::UnifiedDiff { path, .. } => path.as_path(),
            PatchOp::SpanReplace { path, .. } => path.as_path(),
            PatchOp::FileWrite { path, .. } => path.as_path(),
            PatchOp::FileDelete { path, .. } => path.as_path(),
        }
    }

    /// Helper constructor for a unified diff patch.
    pub fn unified_diff(path: impl Into<PathBuf>, diff: impl Into<String>) -> Self {
        Self::UnifiedDiff {
            path: path.into(),
            diff: diff.into(),
            force: false,
        }
    }

    /// Helper constructor for a span replacement patch.
    pub fn span_replace(
        path: impl Into<PathBuf>,
        start_byte: usize,
        end_byte: usize,
        replacement: impl Into<String>,
    ) -> Self {
        Self::SpanReplace {
            path: path.into(),
            start_byte,
            end_byte,
            replacement: replacement.into(),
        }
    }

    /// Helper constructor for a complete file write.
    pub fn file_write(path: impl Into<PathBuf>, content: impl Into<String>) -> Self {
        Self::FileWrite {
            path: path.into(),
            content: content.into(),
        }
    }
}

/// Type alias for compatibility with early prototypes referencing `PatchSpec`.
pub type PatchSpec = PatchOp;

/// Configuration for affected unit test discovery and minimization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImpactTestConfig {
    /// Maximum BFS traversal depth in the call graph (default: 4).
    #[serde(default = "default_max_depth")]
    pub max_depth: usize,
    /// Minimum confidence threshold for upstream references (default: 0.05).
    #[serde(default = "default_min_confidence")]
    pub min_confidence: f64,
    /// Explicit test command template override (e.g. "cargo test --package foo").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_command: Option<String>,
    /// Upper bound on the number of impacted test functions to execute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tests: Option<usize>,
    /// Per-test execution timeout in seconds (default: 30s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Whether to stop test suite execution upon the first failing test.
    #[serde(default)]
    pub fail_fast: bool,
}

fn default_max_depth() -> usize {
    4
}

fn default_min_confidence() -> f64 {
    0.05
}

impl Default for ImpactTestConfig {
    fn default() -> Self {
        Self {
            max_depth: default_max_depth(),
            min_confidence: default_min_confidence(),
            base_command: None,
            max_tests: None,
            timeout_secs: Some(30),
            fail_fast: false,
        }
    }
}

/// Transaction execution request specifying all changes and pipeline policies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxRequest {
    /// Semantic codemods to execute prior to applying patches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub morph_ops: Vec<MorphOp>,
    /// Unified diffs, span replacements, or file writes to apply atomically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<PatchOp>,
    /// Whether to run deterministic language formatters after patching (default: true).
    #[serde(default = "default_true")]
    pub auto_format: bool,
    /// Whether to run `scout heal` automatically if compilation fails (default: true).
    #[serde(default = "default_true")]
    pub auto_heal: bool,
    /// Whether to discover and execute impacted unit tests (default: true).
    #[serde(default = "default_true")]
    pub run_impacted_tests: bool,
    /// Impacted test minimization parameters.
    #[serde(default)]
    pub impact_config: ImpactTestConfig,
    /// Whether to run ephemeral runtime tracing automatically if a test fails (default: true).
    #[serde(default = "default_true")]
    pub auto_trace_on_test_failure: bool,
    /// Token budget for the returned TxReceipt brief (default: 4000).
    #[serde(default = "default_budget")]
    pub budget: usize,
    /// Session identifier for delta tracking and anti-thrashing circuit breaking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_budget() -> usize {
    4000
}

impl Default for TxRequest {
    fn default() -> Self {
        Self {
            morph_ops: Vec::new(),
            patches: Vec::new(),
            auto_format: true,
            auto_heal: true,
            run_impacted_tests: true,
            impact_config: ImpactTestConfig::default(),
            auto_trace_on_test_failure: true,
            budget: default_budget(),
            session_id: None,
        }
    }
}

/// Structured outcome of a transactional execution pipeline run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TxOutcome {
    /// All morphs and patches applied, build verified clean, impacted tests passed.
    Success,
    /// Syntax or AST scope verification failed before build; files restored byte-for-byte.
    RejectedInvalidSyntax {
        file: PathBuf,
        line: usize,
        message: String,
    },
    /// Patch application failed on disk prior to syntax checks.
    PatchFailed {
        file: PathBuf,
        message: String,
    },
    /// Typecheck or build failed even after closed-loop auto-healing.
    BuildFailedAfterHeal {
        healed_count: usize,
        remaining_errors: usize,
    },
    /// Build succeeded, but one or more impacted unit tests failed.
    TestsFailedWithTrace {
        failed_tests: Vec<String>,
        trace_attached: bool,
    },
}

impl TxOutcome {
    /// Returns true if the transaction succeeded and changes were committed.
    pub fn is_success(&self) -> bool {
        matches!(self, TxOutcome::Success)
    }

    /// Returns true if the transaction triggered a workspace rollback.
    pub fn rolled_back(&self) -> bool {
        !self.is_success()
    }
}

/// Final execution receipt emitted by `scout tx`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxReceipt {
    pub outcome: TxOutcome,
    pub applied_morphs: usize,
    pub applied_patches: usize,
    pub healed_diagnostics: usize,
    pub elapsed_ms: u64,
    pub rolled_back: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tx_request_defaults_and_json_roundtrip() {
        let req = TxRequest::default();
        assert!(req.auto_format);
        assert!(req.auto_heal);
        assert_eq!(req.impact_config.max_depth, 4);

        let json = serde_json::to_string(&req).unwrap();
        let deserialized: TxRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.budget, req.budget);
        assert!(deserialized.patches.is_empty());
    }

    #[test]
    fn test_patch_op_constructors_and_path() {
        let p1 = PatchOp::unified_diff("src/main.rs", "@@ -1 +1 @@\n-a\n+b");
        assert_eq!(p1.path(), Path::new("src/main.rs"));

        let p2 = PatchOp::span_replace("src/lib.rs", 10, 20, "replacement");
        assert_eq!(p2.path(), Path::new("src/lib.rs"));

        let p3 = PatchOp::file_write("src/new.rs", "pub fn foo() {}");
        assert_eq!(p3.path(), Path::new("src/new.rs"));
    }

    #[test]
    fn test_morph_op_serialization() {
        let morph = MorphOp::AddParam {
            symbol: "Service::call".into(),
            decl: "timeout: u64".into(),
            call_arg: "1000".into(),
            pos: ParamPosition::Last,
        };
        let json = serde_json::to_string(&morph).unwrap();
        assert!(json.contains("\"kind\":\"add_param\""));
        assert!(json.contains("\"pos\":\"last\""));
    }

    #[test]
    fn test_tx_outcome_status() {
        let succ = TxOutcome::Success;
        assert!(succ.is_success());
        assert!(!succ.rolled_back());

        let err = TxOutcome::RejectedInvalidSyntax {
            file: PathBuf::from("foo.rs"),
            line: 42,
            message: "Missing semicolon".into(),
        };
        assert!(!err.is_success());
        assert!(err.rolled_back());
    }
}
