use super::{count_summary, invokes, Parsed};
use scout_core::{Diagnostic, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    invokes(command, "clang")
        || invokes(command, "clang++")
        || invokes(command, "gcc")
        || invokes(command, "g++")
        || invokes(command, "cmake")
        || output.contains("CMake Error at")
        || output.contains("clang: error:")
        || output.contains("gcc: error:")
        || output.contains("fatal error: ")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let diag_re = re!(
        r"^([^\s:]+\.[A-Za-z0-9_+-]+):(\d+):(?:(\d+):)?\s*(fatal error|error|warning|note):\s*(.+?)(?:\s+\[(-W[\w-]+)\])?$"
    );
    let cmake_re = re!(r"^CMake Error at (.+?):(\d+)(?: \((.+?)\))?:\s*(.*)$");
    let ld_err_re = re!(r"^(?:.*?ld: error: |undefined reference to `)(.+)'?$");

    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(c) = diag_re.captures(trimmed) {
            let sev_str = &c[4];
            let sev = match sev_str {
                "warning" => Severity::Warning,
                _ => Severity::Error,
            };
            let code = c.get(6).map(|m| m.as_str().to_string());
            p.diagnostics.push(Diagnostic {
                severity: sev,
                code,
                file: Some(c[1].to_string()),
                line: c[2].parse().ok(),
                col: c.get(3).and_then(|m| m.as_str().parse().ok()),
                message: c[5].trim().to_string(),
            });
        } else if let Some(c) = cmake_re.captures(trimmed) {
            let mut msg = c.get(4).map(|m| m.as_str().to_string()).unwrap_or_default();
            if msg.is_empty() && i + 1 < lines.len() {
                msg = lines[i + 1].trim().to_string();
            }
            if let Some(target) = c.get(3) {
                if !target.as_str().is_empty() && !msg.contains(target.as_str()) {
                    msg = format!("{}: {}", target.as_str(), msg);
                }
            }
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some("CMake".to_string()),
                file: Some(c[1].to_string()),
                line: c[2].parse().ok(),
                col: None,
                message: msg,
            });
        } else if let Some(c) = ld_err_re.captures(trimmed) {
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some("linker".to_string()),
                file: None,
                line: None,
                col: None,
                message: format!("undefined reference to '{}'", &c[1]),
            });
        }
    }

    super::dedup(&mut p.diagnostics);
    p.summary = count_summary(&p.diagnostics);
    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    const CLANG_OUTPUT: &str = r#"
src/server.cpp:12:5: error: use of undeclared identifier 'initialize_socket'
    initialize_socket();
    ^
src/server.cpp:25:10: fatal error: 'openssl/ssl.h' file not found
#include <openssl/ssl.h>
         ^~~~~~~~~~~~~~~
src/server.cpp:45:9: warning: unused variable 'timeout' [-Wunused-variable]
    int timeout = 5000;
        ^
2 errors and 1 warning generated.
"#;

    const CMAKE_OUTPUT: &str = r#"
-- Configuring incomplete, errors occurred!
CMake Error at CMakeLists.txt:14 (add_subdirectory):
  The source directory /workspace/external/dep does not contain a CMakeLists.txt file.
"#;

    #[test]
    fn parses_clang_and_gcc_errors() {
        let p = parse("clang++ -c src/server.cpp", CLANG_OUTPUT);
        assert_eq!(p.tool, "clang");
        assert_eq!(p.diagnostics.len(), 3);
        assert_eq!(p.diagnostics[0].file.as_deref(), Some("src/server.cpp"));
        assert_eq!(p.diagnostics[0].line, Some(12));
        assert_eq!(
            p.diagnostics[0].message,
            "use of undeclared identifier 'initialize_socket'"
        );
        assert_eq!(p.diagnostics[1].message, "'openssl/ssl.h' file not found");
        assert_eq!(p.diagnostics[2].code.as_deref(), Some("-Wunused-variable"));
        assert_eq!(p.summary.as_deref(), Some("2 errors, 1 warnings"));
    }

    #[test]
    fn parses_cmake_errors() {
        let p = parse("cmake -B build", CMAKE_OUTPUT);
        assert_eq!(p.tool, "clang");
        assert_eq!(p.diagnostics.len(), 1);
        assert_eq!(p.diagnostics[0].file.as_deref(), Some("CMakeLists.txt"));
        assert_eq!(p.diagnostics[0].line, Some(14));
        assert_eq!(p.diagnostics[0].code.as_deref(), Some("CMake"));
        assert!(p.diagnostics[0].message.contains("The source directory"));
    }
}
