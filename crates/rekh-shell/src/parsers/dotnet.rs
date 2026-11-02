use super::{count_summary, invokes, next_text, Parsed};
use scout_core::{Diagnostic, FailingTest, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    invokes(command, "dotnet") || invokes(command, "msbuild") || output.contains("): error CS")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let diag = re!(
        r"^\s*(?:\d+>)?(.+?)\((\d+),(\d+)(?:,\d+,\d+)?\): (error|warning) ([A-Za-z]+\d+): (.+?)(?: \[[^\]]+\])?$"
    );
    let failed = re!(r"^\s*(?:Failed|failed) ([^\s\[(]+)\s*[\[(]\s*[\d.<]+\s*m?s\s*[\])]");
    let summary = re!(
        r"(?i)^\s*((?:Passed|Failed)!\s+-.+|Test summary:.+|Test Run (?:Successful|Failed)\.?|Build succeeded\.?|Build FAILED\.?)\s*$"
    );

    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();
    let mut summaries: Vec<String> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        if let Some(c) = diag.captures(line) {
            p.diagnostics.push(Diagnostic {
                severity: if &c[4] == "error" {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                code: Some(c[5].to_string()),
                file: Some(c[1].trim().to_string()),
                line: c[2].parse().ok(),
                col: c[3].parse().ok(),
                message: c[6].trim().to_string(),
            });
        } else if let Some(c) = failed.captures(line) {
            p.failing_tests.push(FailingTest {
                name: c[1].to_string(),
                detail: error_message(&lines, i),
            });
        } else if let Some(c) = summary.captures(line) {
            let s = c[1].split_whitespace().collect::<Vec<_>>().join(" ");
            if !summaries.contains(&s) {
                summaries.push(s);
            }
        }
    }

    // MSBuild repeats every diagnostic in its closing recap.
    super::dedup(&mut p.diagnostics);
    let counts = count_summary(&p.diagnostics);
    p.summary = match (summaries.is_empty(), counts) {
        (true, counts) => counts,
        (false, Some(counts)) => Some(format!("{} ({counts})", summaries.join("; "))),
        (false, None) => Some(summaries.join("; ")),
    };
    p
}

/// VSTest prints `Error Message:` then the message; newer runners put it on the next line.
fn error_message(lines: &[&str], index: usize) -> Option<String> {
    let window = &lines[index + 1..lines.len().min(index + 8)];
    if let Some(at) = window.iter().position(|l| l.trim() == "Error Message:") {
        return next_text(lines, index + 1 + at, 3);
    }
    next_text(lines, index, 2)
        .filter(|t| !t.starts_with("Stack Trace") && !t.starts_with("Failed "))
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    const BUILD: &str = r#"  Determining projects to restore...
/src/Api/Program.cs(12,5): error CS1002: ; expected [/src/Api/Api.csproj]
/src/Api/Program.cs(12,5): error CS1002: ; expected [/src/Api/Api.csproj]
/src/Api/Startup.cs(3,1): warning CS8618: Non-nullable property 'X' must contain a non-null value [/src/Api/Api.csproj]

Build FAILED.
"#;

    const TEST: &str = r#"  Failed AgentForge.Tests.RouterTests.PicksCheapest [12 ms]
  Error Message:
   Assert.Equal() Failure: Values differ
  Stack Trace:
     at AgentForge.Tests.RouterTests.PicksCheapest() in /t/RouterTests.cs:line 40

Failed!  - Failed:     1, Passed:    41, Skipped:     0, Total:    42, Duration: 2 s - AgentForge.Tests.dll (net8.0)
"#;

    #[test]
    fn parses_msbuild_and_dedups() {
        let p = parse("dotnet build", BUILD);
        assert_eq!(p.tool, "dotnet");
        assert_eq!(p.diagnostics.len(), 2);
        assert_eq!(
            p.diagnostics[0].to_string(),
            "error[CS1002] /src/Api/Program.cs:12:5 ; expected"
        );
        assert_eq!(
            p.summary.as_deref(),
            Some("Build FAILED. (1 errors, 1 warnings)")
        );
    }

    #[test]
    fn parses_vstest_failures() {
        let p = parse("dotnet test", TEST);
        assert_eq!(p.failing_tests.len(), 1);
        assert_eq!(
            p.failing_tests[0].name,
            "AgentForge.Tests.RouterTests.PicksCheapest"
        );
        assert_eq!(
            p.failing_tests[0].detail.as_deref(),
            Some("Assert.Equal() Failure: Values differ")
        );
        assert!(p
            .summary
            .unwrap()
            .starts_with("Failed! - Failed: 1, Passed: 41"));
    }
}
