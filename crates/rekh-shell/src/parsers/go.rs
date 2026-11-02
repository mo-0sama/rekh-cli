use super::{count_summary, invokes, next_text, Parsed};
use scout_core::{Diagnostic, FailingTest, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    invokes(command, "go") || output.contains("--- FAIL: ")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let fail = re!(r"^\s*--- FAIL: (\S+) \(");
    let diag = re!(r"^(?:\./)?(\S+\.go):(\d+):(?:(\d+):)? (.+)$");
    let pkg = re!(r"^(FAIL|ok)\s+(\S+)(?:\s+.*)?$");
    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();
    let (mut ok, mut failed) = (0, 0);
    for (i, line) in lines.iter().enumerate() {
        if let Some(c) = fail.captures(line) {
            p.failing_tests.push(FailingTest {
                name: c[1].to_string(),
                detail: next_text(&lines, i, 2),
            });
        } else if let Some(c) = diag.captures(line.trim()) {
            // Indented `file_test.go:12: msg` lines are t.Errorf output, attached above.
            if line.starts_with(char::is_whitespace) {
                continue;
            }
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: None,
                file: Some(c[1].to_string()),
                line: c[2].parse().ok(),
                col: c.get(3).and_then(|m| m.as_str().parse().ok()),
                message: c[4].to_string(),
            });
        } else if let Some(c) = pkg.captures(line) {
            if &c[1] == "ok" {
                ok += 1
            } else {
                failed += 1
            }
        }
    }
    p.summary = if ok + failed > 0 {
        Some(format!("{ok} packages ok, {failed} failed"))
    } else {
        count_summary(&p.diagnostics)
    };
    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    #[test]
    fn parses_go_test() {
        let out = "--- FAIL: TestAdd (0.00s)\n    math_test.go:9: got 3, want 4\nFAIL\nFAIL\texample.com/math\t0.002s\nok  \texample.com/util\t0.001s\n";
        let p = parse("go test ./...", out);
        assert_eq!(p.tool, "go");
        assert_eq!(p.failing_tests[0].name, "TestAdd");
        assert_eq!(
            p.failing_tests[0].detail.as_deref(),
            Some("math_test.go:9: got 3, want 4")
        );
        assert!(p.diagnostics.is_empty());
        assert_eq!(p.summary.as_deref(), Some("1 packages ok, 1 failed"));
    }
}
