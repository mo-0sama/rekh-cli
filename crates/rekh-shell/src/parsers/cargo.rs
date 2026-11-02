use super::{count_summary, invokes, Parsed};
use scout_core::{Diagnostic, FailingTest, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    invokes(command, "cargo") || (output.contains("\ntest result: ") && output.contains("running "))
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let head = re!(r"^(error|warning)(?:\[(E\d{4})\])?: (.+)$");
    let loc = re!(r"^\s*--> (.+?):(\d+):(\d+)$");
    let failed = re!(r"^test (\S+) \.\.\. FAILED$");
    let result = re!(r"^test result: (.+)$");
    let finished = re!(r"^\s*Finished .+$");

    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();
    let mut results = Vec::new();
    let mut fatal = None;
    let mut done = None;

    for (i, line) in lines.iter().enumerate() {
        if let Some(c) = head.captures(line) {
            let msg = c[3].trim().to_string();
            let is_error = &c[1] == "error";
            let rollup = msg.starts_with("could not compile")
                || msg.starts_with("aborting due to")
                || msg.starts_with("build failed")
                || msg.starts_with("test failed")
                || (msg.contains(" generated ") && msg.contains("warning"));
            if rollup {
                if is_error && fatal.is_none() {
                    fatal = Some(format!("error: {msg}"));
                }
                continue;
            }
            let (file, line_no, col) = lines[i + 1..]
                .iter()
                .take(4)
                .find_map(|l| loc.captures(l))
                .map(|m| (Some(m[1].to_string()), m[2].parse().ok(), m[3].parse().ok()))
                .unwrap_or((None, None, None));
            p.diagnostics.push(Diagnostic {
                severity: if is_error {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                code: c.get(2).map(|m| m.as_str().to_string()),
                file,
                line: line_no,
                col,
                message: msg,
            });
        } else if let Some(c) = failed.captures(line) {
            p.failing_tests.push(FailingTest {
                name: c[1].to_string(),
                detail: panic_detail(&lines, &c[1]),
            });
        } else if let Some(c) = result.captures(line) {
            results.push(c[1].trim().to_string());
        } else if finished.is_match(line) {
            done = Some(line.trim().to_string());
        }
    }

    p.summary = if !results.is_empty() {
        // One line per test binary; keep the failing ones, or the first if all passed.
        let failing: Vec<_> = results
            .iter()
            .filter(|r| r.starts_with("FAILED"))
            .cloned()
            .collect();
        let passed_total: usize = results.iter().filter_map(|r| count_of(r, "passed")).sum();
        let failed_total: usize = results.iter().filter_map(|r| count_of(r, "failed")).sum();
        Some(if failing.is_empty() {
            format!(
                "ok: {passed_total} passed across {} test binaries",
                results.len()
            )
        } else {
            format!("FAILED: {failed_total} failed, {passed_total} passed")
        })
    } else {
        fatal.or_else(|| count_summary(&p.diagnostics)).or(done)
    };
    p
}

fn count_of(result: &str, what: &str) -> Option<usize> {
    let re = re!(r"(\d+) (passed|failed)");
    re.captures_iter(result)
        .find(|c| &c[2] == what)
        .and_then(|c| c[1].parse().ok())
}

/// The panic location and message from the test's captured stdout block.
fn panic_detail(lines: &[&str], name: &str) -> Option<String> {
    let marker = format!("---- {name} stdout ----");
    let start = lines.iter().position(|l| l.trim() == marker)?;
    let block: Vec<&str> = lines[start + 1..]
        .iter()
        .take_while(|l| !l.starts_with("---- ") && !l.starts_with("failures:"))
        .copied()
        .collect();
    let at = block.iter().position(|l| l.contains("panicked at"))?;
    let message: Vec<&str> = block[at + 1..]
        .iter()
        .take_while(|l| !l.trim().is_empty() && !l.starts_with("note:"))
        .copied()
        .collect();
    let location = block[at]
        .split("panicked at")
        .nth(1)
        .unwrap_or("")
        .trim()
        .trim_end_matches(':');
    Some(if message.is_empty() {
        location.to_string()
    } else {
        format!("{} @ {location}", message.join(" ").trim())
    })
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    const BUILD: &str = r#"   Compiling demo v0.1.0 (/tmp/demo)
error[E0308]: mismatched types
 --> src/main.rs:2:18
  |
2 |     let x: u32 = "a";
  |            ---   ^^^ expected `u32`, found `&str`

warning: unused variable: `y`
 --> src/lib.rs:5:9

error: could not compile `demo` (bin "demo") due to 1 previous error; 1 warning emitted
"#;

    const TEST: &str = r#"running 2 tests
test tests::ok ... ok
test tests::bad ... FAILED

failures:

---- tests::bad stdout ----

thread 'tests::bad' panicked at src/lib.rs:10:9:
assertion `left == right` failed
  left: 1
 right: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

failures:
    tests::bad

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"#;

    #[test]
    fn parses_build_errors() {
        let p = parse("cargo build", BUILD);
        assert_eq!(p.tool, "cargo");
        assert_eq!(p.diagnostics.len(), 2);
        assert_eq!(
            p.diagnostics[0].to_string(),
            "error[E0308] src/main.rs:2:18 mismatched types"
        );
        assert!(p.summary.unwrap().starts_with("error: could not compile"));
    }

    #[test]
    fn parses_failing_tests() {
        let p = parse("cargo test", TEST);
        assert_eq!(p.failing_tests.len(), 1);
        let t = &p.failing_tests[0];
        assert_eq!(t.name, "tests::bad");
        let detail = t.detail.as_deref().unwrap();
        assert!(
            detail.contains("assertion `left == right` failed"),
            "{detail}"
        );
        assert!(detail.contains("src/lib.rs:10:9"), "{detail}");
        assert_eq!(p.summary.as_deref(), Some("FAILED: 1 failed, 1 passed"));
    }
}
