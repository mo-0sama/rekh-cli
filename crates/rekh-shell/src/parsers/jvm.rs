use super::{count_summary, invokes, Parsed};
use scout_core::{Diagnostic, FailingTest, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    invokes(command, "gradle")
        || invokes(command, "gradlew")
        || invokes(command, "mvn")
        || invokes(command, "mvnw")
        || invokes(command, "javac")
        || output.contains("BUILD FAILED")
        || output.contains("BUILD FAILURE")
        || output.contains("[ERROR] COMPILATION ERROR :")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    // Maven style: [ERROR] /path/to/File.java:[15,20] error: cannot find symbol
    let mvn_diag = re!(r"^\[(ERROR|WARNING)\]\s+(.+?):\[(\d+),(\d+)\]\s*(error|warning)?:\s*(.+)$");
    // Standard javac / Gradle style: /path/to/File.java:15: error: cannot find symbol
    let javac_diag = re!(r"^([^\s:]+\.java):(\d+):\s*(error|warning):\s*(.+)$");
    // Gradle test failure: TestClass > testMethod() FAILED
    let gradle_test = re!(r"^(\S+)\s*>\s*(\S+\(\))\s+FAILED$");
    // Maven test failure: [ERROR]   TestClass.testMethod:42 ...
    let mvn_test = re!(r"^\[ERROR\]\s+([A-Za-z0-9_]+)\.([A-Za-z0-9_]+):(\d+)\s*(.*)$");

    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(c) = mvn_diag.captures(trimmed) {
            let is_warn = &c[1] == "WARNING" || c.get(5).is_some_and(|m| m.as_str() == "warning");
            p.diagnostics.push(Diagnostic {
                severity: if is_warn {
                    Severity::Warning
                } else {
                    Severity::Error
                },
                code: None,
                file: Some(c[2].to_string()),
                line: c[3].parse().ok(),
                col: c[4].parse().ok(),
                message: c[6].trim().to_string(),
            });
        } else if let Some(c) = javac_diag.captures(trimmed) {
            let is_warn = &c[3] == "warning";
            let mut msg = c[4].trim().to_string();
            // Check if next lines contain "symbol: ..." or "location: ..."
            for next_line in lines.iter().skip(i + 1).take(3) {
                let n_trim = next_line.trim();
                if n_trim.starts_with("symbol:") || n_trim.starts_with("location:") {
                    let norm = n_trim.split_whitespace().collect::<Vec<_>>().join(" ");
                    msg.push(' ');
                    msg.push_str(&norm);
                }
            }
            p.diagnostics.push(Diagnostic {
                severity: if is_warn {
                    Severity::Warning
                } else {
                    Severity::Error
                },
                code: None,
                file: Some(c[1].to_string()),
                line: c[2].parse().ok(),
                col: None,
                message: msg,
            });
        } else if let Some(c) = gradle_test.captures(trimmed) {
            let name = format!("{} > {}", &c[1], &c[2]);
            let detail = lines
                .iter()
                .skip(i + 1)
                .take(3)
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string());
            p.failing_tests.push(FailingTest { name, detail });
        } else if let Some(c) = mvn_test.captures(trimmed) {
            let name = format!("{}.{}", &c[1], &c[2]);
            let detail = Some(format!("Line {}: {}", &c[3], c[4].trim()));
            p.failing_tests.push(FailingTest { name, detail });
        }
    }

    super::dedup(&mut p.diagnostics);
    let mut seen = std::collections::HashSet::new();
    p.failing_tests.retain(|t| seen.insert(t.name.clone()));

    let diag_summary = count_summary(&p.diagnostics);
    let test_summary =
        (!p.failing_tests.is_empty()).then(|| format!("{} test failures", p.failing_tests.len()));

    p.summary = match (diag_summary, test_summary) {
        (Some(d), Some(t)) => Some(format!("{d}, {t}")),
        (Some(d), None) => Some(d),
        (None, Some(t)) => Some(t),
        (None, None) => {
            if output.contains("BUILD SUCCESS") {
                Some("BUILD SUCCESSFUL".to_string())
            } else if output.contains("BUILD FAILED") || output.contains("BUILD FAILURE") {
                Some("BUILD FAILED".to_string())
            } else {
                None
            }
        }
    };

    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    const GRADLE_BUILD_FAIL: &str = r#"
> Task :compileJava FAILED
/workspace/src/main/java/com/example/App.java:18: error: cannot find symbol
        OrderService service = new OrderService();
        ^
  symbol:   class OrderService
  location: class App
/workspace/src/main/java/com/example/App.java:25: error: cannot find symbol
        service.processOrder();
               ^
  symbol:   method processOrder()
  location: variable service of type OrderService

FAILURE: Build failed with an exception.
* What went wrong:
Execution failed for task ':compileJava'.
> Compilation failed; see the compiler error output for details.
"#;

    const MAVEN_TEST_FAIL: &str = r#"
[INFO] -------------------------------------------------------
[INFO]  T E S T S
[INFO] -------------------------------------------------------
[INFO] Running com.example.CalculatorTest
[ERROR] Failures: 
[ERROR]   CalculatorTest.testDivideByZero:45 expected: <Infinity> but was: <0.0>
[INFO] 
[ERROR] Tests run: 4, Failures: 1, Errors: 0, Skipped: 0
[INFO] ------------------------------------------------------------------------
[INFO] BUILD FAILURE
[INFO] ------------------------------------------------------------------------
"#;

    #[test]
    fn parses_gradle_compilation_errors() {
        let p = parse("./gradlew build", GRADLE_BUILD_FAIL);
        assert_eq!(p.tool, "jvm");
        assert_eq!(p.diagnostics.len(), 2);
        assert_eq!(
            p.diagnostics[0].file.as_deref(),
            Some("/workspace/src/main/java/com/example/App.java")
        );
        assert_eq!(p.diagnostics[0].line, Some(18));
        assert!(p.diagnostics[0].message.contains("cannot find symbol"));
        assert!(p.diagnostics[0]
            .message
            .contains("symbol: class OrderService"));
        assert_eq!(p.summary.as_deref(), Some("2 errors, 0 warnings"));
    }

    #[test]
    fn parses_maven_test_failures() {
        let p = parse("mvn test", MAVEN_TEST_FAIL);
        assert_eq!(p.tool, "jvm");
        assert_eq!(p.failing_tests.len(), 1);
        assert_eq!(p.failing_tests[0].name, "CalculatorTest.testDivideByZero");
        assert!(p.failing_tests[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("Line 45"));
        assert_eq!(p.summary.as_deref(), Some("1 test failures"));
    }
}
