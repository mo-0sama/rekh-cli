//! Shared types for Rekh.
//!
//! A [`Brief`] is the single artifact Rekh hands to an LLM: ordered [`Section`]s of
//! scored [`Item`]s, each traceable to where it came from via [`Provenance`]. Anything
//! cut to fit the token budget stays reachable through an expand handle.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

pub mod config;
pub mod contracts;
pub mod diff;
pub mod heal;
pub mod paths;
pub mod research;
pub mod run;
pub mod text;
pub mod trace;
pub mod tx;

pub use config::{resolve_budget, IndexConfig, RecipesConfig, RekhConfig};
pub use contracts::{
    GuardClause, GuardKind, PanicCondition, PanicKind, SideEffect, SymbolicContract,
};
pub use diff::{parse_git_diff_text, DiffFileChange};
pub use heal::{
    AppliedFix, DiagnosticChannel, HealCliReport, HealReport, HealRequest, HealStrategy, SpanEdit,
};
pub use research::{
    AuditViolationKind, EdgeConfidenceTier, MutantCandidate, MutantStatus, MutationOperator,
    MutationReport, WorkAuditReport,
};
pub use run::{DrainDelta, RunDelta, RunReport};
pub use trace::{AnomalyFlag, AnomalyKind, TraceEvent, TraceEventKind, TraceTimeline};
pub use tx::{
    ImpactTestConfig, MorphOp, ParamPosition, PatchOp, PatchSpec, TxOutcome, TxReceipt, TxRequest,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Provenance {
    File {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
    },
    Cmd {
        id: String,
    },
    Url {
        url: String,
    },
}

impl fmt::Display for Provenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Provenance::File {
                path,
                line: Some(l),
            } => write!(f, "{path}:{l}"),
            Provenance::File { path, line: None } => write!(f, "{path}"),
            Provenance::Cmd { id } => write!(f, "cmd#{id}"),
            Provenance::Url { url } => write!(f, "{url}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        })
    }
}

/// Programming language detected for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Rust,
    #[serde(rename = "csharp")]
    CSharp,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Java,
    C,
    Cpp,
    Kotlin,
    Ruby,
    Php,
    Other,
}

impl Lang {
    pub fn as_str(&self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::CSharp => "csharp",
            Lang::TypeScript => "typescript",
            Lang::Tsx => "tsx",
            Lang::JavaScript => "javascript",
            Lang::Python => "python",
            Lang::Go => "go",
            Lang::Java => "java",
            Lang::C => "c",
            Lang::Cpp => "cpp",
            Lang::Kotlin => "kotlin",
            Lang::Ruby => "ruby",
            Lang::Php => "php",
            Lang::Other => "other",
        }
    }

    pub fn from_extension(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Lang::Rust,
            "cs" => Lang::CSharp,
            "ts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "js" | "mjs" | "cjs" => Lang::JavaScript,
            "py" => Lang::Python,
            "go" => Lang::Go,
            "java" => Lang::Java,
            "c" | "h" => Lang::C,
            "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => Lang::Cpp,
            "kt" | "kts" => Lang::Kotlin,
            "rb" => Lang::Ruby,
            "php" => Lang::Php,
            _ => Lang::Other,
        }
    }

    pub fn from_path(path: &Path) -> Self {
        path.extension()
            .and_then(|s| s.to_str())
            .map(Self::from_extension)
            .unwrap_or(Lang::Other)
    }
}

impl fmt::Display for Lang {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Lang {
    type Err = std::convert::Infallible;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "rust" | "rs" => Lang::Rust,
            "csharp" | "cs" => Lang::CSharp,
            "typescript" | "ts" => Lang::TypeScript,
            "tsx" => Lang::Tsx,
            "javascript" | "js" => Lang::JavaScript,
            "python" | "py" => Lang::Python,
            "go" => Lang::Go,
            "java" => Lang::Java,
            _ => Lang::Other,
        })
    }
}

/// A compiler, linter or tool diagnostic extracted from command output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.severity)?;
        if let Some(code) = &self.code {
            write!(f, "[{code}]")?;
        }
        if let Some(file) = &self.file {
            write!(f, " {file}")?;
            if let Some(line) = self.line {
                write!(f, ":{line}")?;
                if let Some(col) = self.col {
                    write!(f, ":{col}")?;
                }
            }
        }
        write!(f, " {}", self.message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailingTest {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl fmt::Display for FailingTest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FAILED {}", self.name)?;
        if let Some(detail) = &self.detail {
            write!(f, " — {detail}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Provenance>,
    /// Relative value used by the packer; higher-density items survive budget cuts first.
    pub score: f32,
    /// Pinned items are kept before any unpinned item is considered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

impl Item {
    pub fn new(text: impl Into<String>, score: f32) -> Self {
        Self {
            text: text.into(),
            source: None,
            score,
            pinned: false,
        }
    }

    pub fn pinned(text: impl Into<String>) -> Self {
        Self {
            pinned: true,
            ..Self::new(text, f32::MAX)
        }
    }

    pub fn with_source(mut self, source: Provenance) -> Self {
        self.source = Some(source);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    /// Stable sections render first so provider prompt caches can hit across turns.
    pub stable: bool,
    pub items: Vec<Item>,
    /// Handle to the full, unreduced content behind this section.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub elided: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Section {
    pub fn new(title: impl Into<String>, stable: bool) -> Self {
        Self {
            title: title.into(),
            stable,
            items: Vec::new(),
            handle: None,
            elided: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    /// Tokens the LLM would have read without Rekh.
    pub raw_tokens: usize,
    /// Tokens in the rendered Brief.
    pub packed_tokens: usize,
    pub budget: usize,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Brief {
    pub task: String,
    pub sections: Vec<Section>,
    pub stats: Stats,
    #[serde(default)]
    pub evidence: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

/// The workspace root: the nearest ancestor holding `.git`, else `start` itself.
pub fn find_root(start: &Path) -> PathBuf {
    let start = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
    start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
        .unwrap_or(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_display_includes_location_and_code() {
        let d = Diagnostic {
            severity: Severity::Error,
            code: Some("E0308".into()),
            file: Some("src/lib.rs".into()),
            line: Some(12),
            col: Some(5),
            message: "mismatched types".into(),
        };
        assert_eq!(
            d.to_string(),
            "error[E0308] src/lib.rs:12:5 mismatched types"
        );
    }

    #[test]
    fn provenance_display() {
        assert_eq!(
            Provenance::File {
                path: "a.rs".into(),
                line: Some(3)
            }
            .to_string(),
            "a.rs:3"
        );
        assert_eq!(Provenance::Cmd { id: "abc".into() }.to_string(), "cmd#abc");
    }
}
