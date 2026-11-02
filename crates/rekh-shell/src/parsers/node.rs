//! TypeScript compiler, ESLint (stylish formatter) and Jest/Vitest.

use super::{count_summary, invokes, next_text, Parsed};
use scout_core::{Diagnostic, FailingTest, Severity};

pub(super) fn detect_tsc(command: &str, output: &str) -> bool {
    invokes(command, "tsc") || output.contains(": error TS") || output.contains(" - error TS")
}

pub(super) fn parse_tsc(_command: &str, output: &str) -> Parsed {
    let diag = re!(r"^(.+?)(?:\((\d+),(\d+)\)|:(\d+):(\d+)) ?[:-] (error|warning) (TS\d+): (.+)$");
    let found = re!(r"^Found (\d+) errors?.*$");
    let mut p = Parsed::default();
    for line in output.lines() {
        if let Some(c) = diag.captures(line.trim()) {
            let num =
                |a: usize, b: usize| c.get(a).or(c.get(b)).and_then(|m| m.as_str().parse().ok());
            p.diagnostics.push(Diagnostic {
                severity: if &c[6] == "error" {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                code: Some(c[7].to_string()),
                file: Some(c[1].to_string()),
                line: num(2, 4),
                col: num(3, 5),
                message: c[8].trim().to_string(),
            });
        } else if found.is_match(line.trim()) {
            p.summary = Some(line.trim().to_string());
        }
    }
    p.summary = p.summary.or_else(|| count_summary(&p.diagnostics));
    p
}

pub(super) fn detect_eslint(command: &str, output: &str) -> bool {
    invokes(command, "eslint") || (output.contains("✖ ") && output.contains(" problem"))
}

pub(super) fn parse_eslint(_command: &str, output: &str) -> Parsed {
    let file = re!(r"^(/|\./|[A-Za-z]:\\|[\w@.-]+/).*\.(js|jsx|ts|tsx|mjs|cjs|vue|svelte)$");
    let problem = re!(r"^\s+(\d+):(\d+)\s+(error|warning)\s+(.+?)\s{2,}(\S+)$");
    let total = re!(r"^✖ \d+ problems?.*$");
    let mut p = Parsed::default();
    let mut current: Option<String> = None;
    for line in output.lines() {
        if file.is_match(line) {
            current = Some(line.trim().to_string());
        } else if let Some(c) = problem.captures(line) {
            p.diagnostics.push(Diagnostic {
                severity: if &c[3] == "error" {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                code: Some(c[5].to_string()),
                file: current.clone(),
                line: c[1].parse().ok(),
                col: c[2].parse().ok(),
                message: c[4].trim().to_string(),
            });
        } else if total.is_match(line.trim()) {
            p.summary = Some(line.trim().to_string());
        }
    }
    p.summary = p.summary.or_else(|| count_summary(&p.diagnostics));
    p
}

pub(super) fn detect_jest(command: &str, output: &str) -> bool {
    invokes(command, "jest")
        || invokes(command, "vitest")
        || output.contains("Test Suites:")
        || output.contains(" Test Files ")
}

pub(super) fn parse_jest(_command: &str, output: &str) -> Parsed {
    let bullet = re!(r"^\s*● (.+)$");
    let vitest_fail = re!(r"^\s*FAIL\s+(.+ > .+?)\s*$");
    let summary = re!(r"^\s*(Tests:|Test Suites:|Test Files\s{2,}|Tests\s{2,}).+$");
    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();
    let mut summaries = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let name = bullet
            .captures(line)
            .or_else(|| vitest_fail.captures(line))
            .map(|c| c[1].trim().to_string())
            .filter(|n| !n.starts_with("Console"));
        if let Some(name) = name {
            p.failing_tests.push(FailingTest {
                name,
                detail: next_text(&lines, i, 4),
            });
        } else if summary.is_match(line) {
            summaries.push(line.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    p.summary = (!summaries.is_empty()).then(|| summaries.join("; "));
    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    #[test]
    fn parses_tsc_both_formats() {
        let out = "src/a.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.\n\
                   src/b.ts:7:1 - error TS2304: Cannot find name 'foo'.\n\nFound 2 errors in 2 files.";
        let p = parse("npx tsc --noEmit", out);
        assert_eq!(p.tool, "tsc");
        assert_eq!(p.diagnostics.len(), 2);
        assert_eq!(
            p.diagnostics[1].to_string(),
            "error[TS2304] src/b.ts:7:1 Cannot find name 'foo'."
        );
        assert_eq!(p.summary.as_deref(), Some("Found 2 errors in 2 files."));
    }

    #[test]
    fn parses_eslint_stylish() {
        let out = "/repo/src/app.tsx\n  4:10  error  'x' is defined but never used  no-unused-vars\n  9:1   warning  Unexpected console statement  no-console\n\n✖ 2 problems (1 error, 1 warning)\n";
        let p = parse("eslint .", out);
        assert_eq!(p.tool, "eslint");
        assert_eq!(p.diagnostics.len(), 2);
        assert_eq!(p.diagnostics[0].file.as_deref(), Some("/repo/src/app.tsx"));
        assert_eq!(p.diagnostics[0].code.as_deref(), Some("no-unused-vars"));
    }

    #[test]
    fn parses_jest_failures() {
        let out = "FAIL src/sum.test.js\n  ● math › adds numbers\n\n    expect(received).toBe(expected) // Object.is equality\n\nTests:       1 failed, 3 passed, 4 total\nTest Suites: 1 failed, 1 total\n";
        let p = parse("npm test", out);
        assert_eq!(p.tool, "jest");
        assert_eq!(p.failing_tests.len(), 1);
        assert_eq!(p.failing_tests[0].name, "math › adds numbers");
        assert!(p.failing_tests[0]
            .detail
            .as_deref()
            .unwrap()
            .starts_with("expect(received)"));
        assert!(p.summary.unwrap().contains("1 failed, 3 passed"));
    }
}
