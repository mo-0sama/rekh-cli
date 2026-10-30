//! Tool-aware output parsers. Each one turns a tool's text into diagnostics, failing
//! tests, facts and a one-line summary; anything unrecognized falls back to a generic
//! `file:line: error:` scan.

use scout_core::{Diagnostic, FailingTest, Severity};

macro_rules! re {
    ($pat:literal) => {{
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex::Regex::new($pat).unwrap())
    }};
}

mod cargo;
pub mod cascade;
mod clang;
mod docker;
mod dotnet;
mod git;
mod go;
mod jvm;
mod node;
mod orm;
mod pytest;
mod terraform;

#[derive(Debug, Default)]
pub struct Parsed {
    pub tool: &'static str,
    pub summary: Option<String>,
    pub diagnostics: Vec<Diagnostic>,
    pub failing_tests: Vec<FailingTest>,
    pub facts: Vec<String>,
}

struct Entry {
    name: &'static str,
    detect: fn(&str, &str) -> bool,
    parse: fn(&str, &str) -> Parsed,
}

/// Order matters: specific signatures before broad ones.
const PARSERS: &[Entry] = &[
    Entry {
        name: "git-status",
        detect: git::detect,
        parse: git::parse,
    },
    Entry {
        name: "cargo",
        detect: cargo::detect,
        parse: cargo::parse,
    },
    Entry {
        name: "orm",
        detect: orm::detect,
        parse: orm::parse,
    },
    Entry {
        name: "dotnet",
        detect: dotnet::detect,
        parse: dotnet::parse,
    },
    Entry {
        name: "docker",
        detect: docker::detect,
        parse: docker::parse,
    },
    Entry {
        name: "terraform",
        detect: terraform::detect,
        parse: terraform::parse,
    },
    Entry {
        name: "jvm",
        detect: jvm::detect,
        parse: jvm::parse,
    },
    Entry {
        name: "clang",
        detect: clang::detect,
        parse: clang::parse,
    },
    Entry {
        name: "tsc",
        detect: node::detect_tsc,
        parse: node::parse_tsc,
    },
    Entry {
        name: "eslint",
        detect: node::detect_eslint,
        parse: node::parse_eslint,
    },
    Entry {
        name: "jest",
        detect: node::detect_jest,
        parse: node::parse_jest,
    },
    Entry {
        name: "pytest",
        detect: pytest::detect,
        parse: pytest::parse,
    },
    Entry {
        name: "go",
        detect: go::detect,
        parse: go::parse,
    },
];

pub fn parse(command: &str, output: &str) -> Parsed {
    let mut parsed = PARSERS
        .iter()
        .find(|e| (e.detect)(command, output))
        .map(|e| Parsed {
            tool: e.name,
            ..(e.parse)(command, output)
        })
        .unwrap_or_else(|| Parsed {
            tool: "generic",
            ..generic(output)
        });
    dedup(&mut parsed.diagnostics);
    let (kept_diags, cascade_summaries) = cascade::filter_cascaded_diagnostics(&parsed.diagnostics);
    parsed.diagnostics = kept_diags;
    for summary in cascade_summaries {
        parsed.facts.push(summary);
    }
    let mut seen = std::collections::HashSet::new();
    parsed.failing_tests.retain(|t| seen.insert(t.name.clone()));
    parsed
}

/// True when the first word of `command` (ignoring `npx`, `pnpm`, env assignments...) is `tool`.
pub(crate) fn invokes(command: &str, tool: &str) -> bool {
    command
        .split_whitespace()
        .find(|w| {
            !w.contains('=')
                && !matches!(
                    *w,
                    "npx" | "pnpm" | "yarn" | "bunx" | "exec" | "sudo" | "time"
                )
        })
        .is_some_and(|w| w == tool || w.ends_with(&format!("/{tool}")))
}

fn generic(output: &str) -> Parsed {
    let diag =
        re!(r"^([^\s:]+\.[A-Za-z0-9]+):(\d+):(?:(\d+):)?\s*(fatal error|error|warning):?\s*(.+)$");
    let diagnostics = output
        .lines()
        .filter_map(|l| diag.captures(l.trim()))
        .map(|c| Diagnostic {
            severity: if &c[4] == "warning" {
                Severity::Warning
            } else {
                Severity::Error
            },
            code: None,
            file: Some(c[1].to_string()),
            line: c[2].parse().ok(),
            col: c.get(3).and_then(|m| m.as_str().parse().ok()),
            message: c[5].trim().to_string(),
        })
        .collect();
    Parsed {
        diagnostics,
        ..Default::default()
    }
}

fn dedup(diags: &mut Vec<Diagnostic>) {
    let mut seen = std::collections::HashSet::new();
    diags.retain(|d| {
        seen.insert((
            d.file.clone(),
            d.line,
            d.col,
            d.code.clone(),
            d.message.clone(),
        ))
    });
}

pub(crate) fn count_summary(diags: &[Diagnostic]) -> Option<String> {
    let errors = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warnings = diags.len() - errors;
    (errors + warnings > 0).then(|| format!("{errors} errors, {warnings} warnings"))
}

/// The first non-blank line after `index`, trimmed; used to grab assertion messages.
pub(crate) fn next_text(lines: &[&str], index: usize, within: usize) -> Option<String> {
    lines
        .iter()
        .skip(index + 1)
        .take(within)
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_finds_gcc_style_errors() {
        let p = parse("make", "main.c:3:5: error: expected ';'\nok\n");
        assert_eq!(p.tool, "generic");
        assert_eq!(p.diagnostics.len(), 1);
        assert_eq!(
            p.diagnostics[0].to_string(),
            "error main.c:3:5 expected ';'"
        );
    }

    #[test]
    fn invokes_skips_wrappers() {
        assert!(invokes("npx tsc --noEmit", "tsc"));
        assert!(invokes("RUST_LOG=1 cargo test", "cargo"));
        assert!(!invokes("echo cargo", "cargo"));
    }
}
