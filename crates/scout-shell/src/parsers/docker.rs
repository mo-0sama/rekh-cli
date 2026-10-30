use super::{invokes, Parsed};
use scout_core::{Diagnostic, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    let is_docker_cmd = (invokes(command, "docker") || invokes(command, "podman"))
        && command.split_whitespace().any(|w| w == "build" || w == "buildx");
    is_docker_cmd
        || output.contains("ERROR: failed to solve:")
        || output.contains("failed to solve with frontend")
        || output.contains("executor failed running [")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let err_solve_re = re!(r"^(?:ERROR:\s+)?failed to solve: (.*)$");
    let loc_re = re!(r"^([^\s:]*Dockerfile[^\s:]*):(\d+)(?::(\d+))?");
    let step_fail_re = re!(r"^executor failed running \[(.*)\]: exit code: (\d+)");
    let step_re = re!(r"^#\d+\s+\[(\d+/\d+)\]\s+(.*)$");

    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();
    let mut file_loc: Option<(String, Option<u32>)> = None;

    for line in &lines {
        let trimmed = line.trim();
        if let Some(c) = loc_re.captures(trimmed) {
            file_loc = Some((c[1].to_string(), c[2].parse::<u32>().ok()));
        } else if let Some(c) = step_re.captures(trimmed) {
            p.facts.push(format!("Step [{}]: {}", &c[1], c[2].trim()));
        } else if let Some(c) = err_solve_re.captures(trimmed) {
            let (file, line_no) = file_loc.clone().unwrap_or((
                "Dockerfile".to_string(),
                None,
            ));
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some("DockerBuild".to_string()),
                file: Some(file),
                line: line_no,
                col: None,
                message: c[1].trim().to_string(),
            });
        } else if let Some(c) = step_fail_re.captures(trimmed) {
            let (file, line_no) = file_loc.clone().unwrap_or((
                "Dockerfile".to_string(),
                None,
            ));
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some(format!("exit:{}", &c[2])),
                file: Some(file),
                line: line_no,
                col: None,
                message: format!("Command failed: {}", &c[1]),
            });
        }
    }

    super::dedup(&mut p.diagnostics);
    p.summary = p.diagnostics.first().map(|d| d.message.clone());
    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    const DOCKER_BUILD_FAIL: &str = r#"
#1 [internal] load build definition from Dockerfile
#1 transferring dockerfile: 354B done
#2 [internal] load .dockerignore
#3 [1/3] FROM docker.io/library/rust:1.80-alpine
#4 [2/3] WORKDIR /app
#5 [3/3] RUN cargo build --release
#5 1.234 error: could not find `Cargo.toml` in `/app`
#5 ERROR: process "/bin/sh -c cargo build --release" did not complete successfully: exit code: 101
------
 > [3/3] RUN cargo build --release:
1.234 error: could not find `Cargo.toml` in `/app`
------
Dockerfile:6
--------------------
   4 |     WORKDIR /app
   5 |     COPY . .
   6 | >>> RUN cargo build --release
   7 |     CMD ["./target/release/server"]
--------------------
ERROR: failed to solve: process "/bin/sh -c cargo build --release" did not complete successfully: exit code: 101
"#;

    #[test]
    fn parses_docker_build_failure() {
        let p = parse("docker build -t app .", DOCKER_BUILD_FAIL);
        assert_eq!(p.tool, "docker");
        assert_eq!(p.diagnostics.len(), 1);
        assert_eq!(p.diagnostics[0].file.as_deref(), Some("Dockerfile"));
        assert_eq!(p.diagnostics[0].line, Some(6));
        assert_eq!(p.diagnostics[0].code.as_deref(), Some("DockerBuild"));
        assert!(p.diagnostics[0].message.contains("did not complete successfully"));
        assert!(p.summary.as_deref().unwrap().contains("exit code: 101"));
    }
}
