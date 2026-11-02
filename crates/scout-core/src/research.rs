//! Shared domain types for the research-intelligence features (confidence call graph,
//! differential mutation verification, pre-finish work audit).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 6-Tier Call Graph Edge Confidence Classification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeConfidenceTier {
    /// Tier 0 (w = 1.00): Verified via active Language Server (LSP)
    LspVerified = 0,
    /// Tier 1 (w = 0.95): Target matches explicit symbol imported in file AST header
    ExplicitImportResolved = 1,
    /// Tier 2 (w = 0.90): Target defined in the exact same file or module/namespace
    IntraModule = 2,
    /// Tier 3 (w = 0.85): Target matches qualified module path suffix (e.g. `pack::celf::pack`)
    PathSuffixMatch = 3,
    /// Tier 4 (w = 0.75): Unqualified call, but symbol name has exactly 1 definition in workspace
    WorkspaceUnique = 4,
    /// Tier 5 (w = 0.15 / ln(1 + N)): Ambiguous name (`new`, `run`, `execute`) with N > 1 defs
    AmbiguousGlobal = 5,
}

/// Numerator of the Tier-5 weight `0.15 / ln(1 + N)`. The spec prose says 0.15 while its sample
/// code said 0.30; 0.15 is canonical.
pub const AMBIGUOUS_BASE_WEIGHT: f64 = 0.15;

impl EdgeConfidenceTier {
    pub fn weight(self, global_def_count: usize) -> f64 {
        match self {
            Self::LspVerified => 1.00,
            Self::ExplicitImportResolved => 0.95,
            Self::IntraModule => 0.90,
            Self::PathSuffixMatch => 0.85,
            Self::WorkspaceUnique => 0.75,
            Self::AmbiguousGlobal => {
                let n = global_def_count.max(2) as f64;
                (AMBIGUOUS_BASE_WEIGHT / (1.0 + n).ln()).clamp(0.05, AMBIGUOUS_BASE_WEIGHT)
            }
        }
    }
}

/// AST Mutation Operator Kind for `rekh mutate --diff`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MutationOperator {
    /// `<` <-> `<=` or `>` <-> `>=` (Catches off-by-one boundary blindness)
    RelationalBoundary { original: String, mutated: String },
    /// `==` <-> `!=`
    EqualityInversion { original: String, mutated: String },
    /// `&&` <-> `||`
    LogicalConnector { original: String, mutated: String },
    /// `+` <-> `-` on numeric expressions
    ArithmeticSign { original: String, mutated: String },
    /// Replaces condition of a newly added `if` guard with `false`
    GuardConditionBypass,
    /// Replaces `true` <-> `false` return literal
    BooleanReturnFlip { original: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MutantStatus {
    Killed,
    Survived,
    TimedOut,
    Uncompilable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutantCandidate {
    pub id: usize,
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub original_text: String,
    pub replacement_text: String,
    pub operator: MutationOperator,
    pub enclosing_symbol: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutationReport {
    pub total_evaluated: usize,
    pub killed: usize,
    pub survived: usize,
    pub timed_out: usize,
    pub mutation_score_pct: f64,
    pub survived_mutants: Vec<MutantCandidate>,
    pub elapsed_ms: u64,
}

/// Pre-Finish Anti-Cheat & Claim Audit Violation
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuditViolationKind {
    TestAssertionDeleted {
        test_file: PathBuf,
        before_count: usize,
        after_count: usize,
    },
    TestSkippedOrIgnored {
        test_file: PathBuf,
        line: usize,
        directive: String,
    },
    LinterOrTypeSuppressionAdded {
        file: PathBuf,
        line: usize,
        directive: String,
    },
    UnfinishedPlaceholderStub {
        file: PathBuf,
        line: usize,
        stub_text: String,
    },
    /// A new assertion is tautological (`assert!(true)`, `assert_eq!(x, x)`): it can never fail.
    WeakenedAssertion {
        test_file: PathBuf,
        line: usize,
        detail: String,
    },
    /// Production code branches on a literal that a new test asserts on and returns another
    /// test literal, i.e. the implementation special-cases the test's expected value.
    HardcodedExpectedValue {
        file: PathBuf,
        line: usize,
        literal: String,
    },
    StaleTestVerification {
        modified_file: PathBuf,
        file_mtime_ms: u64,
        last_test_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkAuditReport {
    pub passed: bool,
    pub violations: Vec<AuditViolationKind>,
    pub checked_files: usize,
    pub elapsed_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_weights_follow_spec() {
        assert_eq!(EdgeConfidenceTier::LspVerified.weight(1), 1.00);
        assert_eq!(EdgeConfidenceTier::WorkspaceUnique.weight(1), 0.75);
        let w2 = EdgeConfidenceTier::AmbiguousGlobal.weight(2);
        let w50 = EdgeConfidenceTier::AmbiguousGlobal.weight(50);
        assert!(w2 > w50 && (0.05..=0.15).contains(&w50));
        assert!((w2 - 0.15 / 3f64.ln()).abs() < 1e-12);
        assert!((EdgeConfidenceTier::AmbiguousGlobal.weight(10_000) - 0.05).abs() < 1e-12);
        assert_eq!(EdgeConfidenceTier::AmbiguousGlobal as i32, 5);
    }

    #[test]
    fn report_types_roundtrip_json() {
        let v = AuditViolationKind::TestSkippedOrIgnored {
            test_file: PathBuf::from("t.rs"),
            line: 3,
            directive: "#[ignore]".into(),
        };
        let r = WorkAuditReport {
            passed: false,
            violations: vec![v.clone()],
            checked_files: 1,
            elapsed_ms: 2,
        };
        let back: WorkAuditReport =
            serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back.violations, vec![v]);
        let op = MutationOperator::BooleanReturnFlip { original: true };
        let s = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<MutationOperator>(&s).unwrap(), op);
    }
}
