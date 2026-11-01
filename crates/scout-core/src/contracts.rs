//! Symbolic contract, guard clause, and side-effect models.
//!
//! Synthesized by AST analysis in `scout-code::contracts` and embedded into
//! folded code views in `scout-code::folding`, `scout-brief`, and `scout-mcp`.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Early-termination classification for a guard clause consequence block.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GuardKind {
    /// Returns an error value (e.g. `return Err(...)`, `bail!(...)`).
    #[default]
    EarlyReturnErr,
    /// Returns None or empty sentinel (e.g. `return None`, `return false`).
    EarlyReturnNone,
    /// Throws an exception (e.g. `throw new ArgumentException(...)`).
    ThrowException,
    /// Panics directly on invalid precondition (e.g. `panic!(...)`).
    Panic,
    /// Precondition checked via runtime assertion (e.g. `assert!`, `debug_assert!`).
    Assert,
    /// Custom guard termination.
    Custom(String),
}

/// An inverted precondition guard clause extracted from a function's entry statements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardClause {
    /// Inverted condition text representing the required invariant (e.g. "budget != 0").
    pub condition: String,
    /// 1-based source line where the guard check appears.
    pub line: usize,
    /// Early-termination mechanism when the precondition fails.
    #[serde(default)]
    pub kind: GuardKind,
}

impl GuardClause {
    /// Creates a new guard clause with default `EarlyReturnErr` kind.
    pub fn new(condition: impl Into<String>, line: usize) -> Self {
        Self {
            condition: condition.into(),
            line,
            kind: GuardKind::EarlyReturnErr,
        }
    }

    /// Creates a new guard clause with specific kind.
    pub fn with_kind(condition: impl Into<String>, line: usize, kind: GuardKind) -> Self {
        Self {
            condition: condition.into(),
            line,
            kind,
        }
    }
}

impl fmt::Display for GuardClause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.condition)
    }
}

/// Classification of potential panic sources in a function's AST.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PanicKind {
    /// Direct `.unwrap()` invocation on Result or Option.
    Unwrap,
    /// `.expect("...")` invocation with descriptive message.
    Expect {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Explicit `panic!(...)` macro or equivalent call.
    ExplicitPanic {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// `unreachable!(...)` assertion.
    Unreachable,
    /// `todo!(...)` placeholder.
    Todo,
    /// Language exception throw statement.
    Throw {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exception_type: Option<String>,
    },
    /// Array or slice indexing `arr[i]` lacking apparent bounds check.
    UnboundedIndex,
}

impl PanicKind {
    /// Short label used in contract annotations.
    pub fn as_str(&self) -> &'static str {
        match self {
            PanicKind::Unwrap => "unwrap",
            PanicKind::Expect { .. } => "expect",
            PanicKind::ExplicitPanic { .. } => "panic!",
            PanicKind::Unreachable => "unreachable!",
            PanicKind::Todo => "todo!",
            PanicKind::Throw { .. } => "throw",
            PanicKind::UnboundedIndex => "unbounded_index",
        }
    }
}

/// A potential panic or unhandled exception point identified in an AST.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanicCondition {
    /// Classification of the panic trigger.
    pub kind: PanicKind,
    /// 1-based source line where the potential panic site occurs.
    pub line: usize,
    /// Code snippet or expression at the panic site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
}

impl PanicCondition {
    pub fn new(kind: PanicKind, line: usize) -> Self {
        Self {
            kind,
            line,
            expression: None,
        }
    }
}

impl fmt::Display for PanicCondition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.as_str())
    }
}

/// Deterministic side-effect classification for a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideEffect {
    /// Pure computation with no side effects or mutations.
    Pure,
    /// Mutates `&mut self` or instance variables without external I/O.
    MutatesSelf,
    /// Filesystem I/O (`std::fs`, `tokio::fs`, `File::`).
    FsIo,
    /// Network I/O (`reqwest`, `HttpClient`, `fetch`).
    NetIo,
    /// Database queries or transactions (`rusqlite`, `sqlx`).
    DbIo,
    /// Spawns external processes (`Command::new`, `exec`).
    SpawnsProcess,
    /// Concurrency synchronization or lock acquisition (`Mutex::lock`, `RwLock::write`).
    Locks,
}

impl SideEffect {
    /// Canonical string identifier for brief annotation.
    pub fn as_str(&self) -> &'static str {
        match self {
            SideEffect::Pure => "pure",
            SideEffect::MutatesSelf => "mutates_self",
            SideEffect::FsIo => "fs_io",
            SideEffect::NetIo => "net_io",
            SideEffect::DbIo => "db_io",
            SideEffect::SpawnsProcess => "spawns_process",
            SideEffect::Locks => "locks",
        }
    }

    /// True if this side effect involves external disk or network I/O.
    pub fn is_external_io(&self) -> bool {
        matches!(
            self,
            SideEffect::FsIo | SideEffect::NetIo | SideEffect::DbIo | SideEffect::SpawnsProcess
        )
    }
}

impl fmt::Display for SideEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Synthesized symbolic contract capturing preconditions, panic risks, and effects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolicContract {
    /// Name of the inspected function or method.
    pub function_name: String,
    /// Signature declaration header.
    pub signature: String,
    /// 1-based starting line of the function in source.
    pub line_start: usize,
    /// 1-based ending line of the function in source.
    pub line_end: usize,
    /// Extracted precondition guard clauses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guards: Vec<GuardClause>,
    /// Extracted potential panic conditions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panics: Vec<PanicCondition>,
    /// Set of side effects triggered by this function.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<SideEffect>,
}

impl SymbolicContract {
    /// Determines the highest-priority primary side effect.
    pub fn primary_effect(&self) -> SideEffect {
        if self.effects.is_empty() {
            SideEffect::Pure
        } else {
            // Sort priority: SpawnsProcess > DbIo > NetIo > FsIo > Locks > MutatesSelf > Pure
            let priority_order = [
                SideEffect::SpawnsProcess,
                SideEffect::DbIo,
                SideEffect::NetIo,
                SideEffect::FsIo,
                SideEffect::Locks,
                SideEffect::MutatesSelf,
                SideEffect::Pure,
            ];
            for p in priority_order {
                if self.effects.contains(&p) {
                    return p;
                }
            }
            SideEffect::Pure
        }
    }

    /// Synthesizes the exact 1-line deterministic contract annotation comment.
    ///
    /// Example output:
    /// `// @guards: budget != 0, !name.is_empty() | @panics: unwrap, expect | @effects: fs_io`
    pub fn format_annotation(&self) -> String {
        let guards_str = if self.guards.is_empty() {
            "none".to_string()
        } else {
            self.guards
                .iter()
                .map(|g| g.condition.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };

        let panics_str = if self.panics.is_empty() {
            "never".to_string()
        } else {
            let mut unique_panics: Vec<&str> = self
                .panics
                .iter()
                .map(|p| p.kind.as_str())
                .collect();
            unique_panics.dedup();
            unique_panics.join(", ")
        };

        let effects_str = if self.effects.is_empty() {
            "pure".to_string()
        } else {
            self.effects
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };

        format!(
            "// @guards: {} | @panics: {} | @effects: {}",
            guards_str, panics_str, effects_str
        )
    }
}

impl fmt::Display for SymbolicContract {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.format_annotation())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_symbolic_contract_format_annotation() {
        let contract = SymbolicContract {
            function_name: "save_record".into(),
            signature: "pub fn save_record(id: u64, buf: &[u8]) -> Result<()>".into(),
            line_start: 10,
            line_end: 25,
            guards: vec![GuardClause::new("id != 0", 11)],
            panics: vec![PanicCondition::new(PanicKind::Unwrap, 15)],
            effects: vec![SideEffect::FsIo, SideEffect::Locks],
        };

        assert_eq!(contract.primary_effect(), SideEffect::FsIo);
        let ann = contract.format_annotation();
        assert_eq!(
            ann,
            "// @guards: id != 0 | @panics: unwrap | @effects: fs_io, locks"
        );
    }
}
