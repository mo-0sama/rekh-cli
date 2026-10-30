use super::{invokes, Parsed};
use scout_core::{Diagnostic, FailingTest, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    invokes(command, "pytest")
        || command.contains("-m pytest")
        || output.contains("short test summary info")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let failed = re!(r"^(?:FAILED|ERROR) (\S+)(?: - (.+))?$");
    let location = re!(r"^(\S+\.py):(\d+): (\w+(?:Error|Exception|Failure)\b.*)$");
    let summary = re!(r"^=+ (.*\b(?:passed|failed|errors?|skipped)\b.*) =+$");
    let mut p = Parsed::default();
    for line in output.lines() {
        let line = line.trim_end();
        if let Some(c) = failed.captures(line) {
            p.failing_tests.push(FailingTest {
                name: c[1].to_string(),
                detail: c.get(2).map(|m| m.as_str().trim().to_string()),
            });
        } else if let Some(c) = location.captures(line) {
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: None,
                file: Some(c[1].to_string()),
                line: c[2].parse().ok(),
                col: None,
                message: c[3].to_string(),
            });
        } else if let Some(c) = summary.captures(line) {
            p.summary = Some(c[1].to_string());
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    #[test]
    fn parses_pytest_summary() {
        let out = "tests/test_api.py:14: AssertionError\n\
                   =========================== short test summary info ============================\n\
                   FAILED tests/test_api.py::test_login - assert 401 == 200\n\
                   ========================= 1 failed, 9 passed in 0.42s ==========================";
        let p = parse("pytest -q", out);
        assert_eq!(p.tool, "pytest");
        assert_eq!(p.failing_tests[0].name, "tests/test_api.py::test_login");
        assert_eq!(
            p.failing_tests[0].detail.as_deref(),
            Some("assert 401 == 200")
        );
        assert_eq!(p.diagnostics[0].line, Some(14));
        assert_eq!(p.summary.as_deref(), Some("1 failed, 9 passed in 0.42s"));
    }
}
