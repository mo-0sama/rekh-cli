use super::{count_summary, invokes, Parsed};
use scout_core::{Diagnostic, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    invokes(command, "terraform")
        || invokes(command, "tofu")
        || output.contains("╷\n│ Error: ")
        || (output.contains("Error: ") && output.contains("  on ") && output.contains(" line "))
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let header_re = re!(r"^(?:│\s*)?(Error|Warning):\s*(.+)$");
    let loc_re = re!(r"^(?:│\s*)?on\s+(\S+)\s+line\s+(\d+)(?:,\s*in\s+(.+))?:?");

    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();

    let mut current_sev: Option<Severity> = None;
    let mut current_title: Option<String> = None;
    let mut current_file: Option<String> = None;
    let mut current_line: Option<u32> = None;
    let mut current_scope: Option<String> = None;
    let mut detail_lines: Vec<String> = Vec::new();

    let flush_diag = |p: &mut Parsed,
                      sev: Option<Severity>,
                      title: Option<String>,
                      file: Option<String>,
                      line: Option<u32>,
                      scope: Option<String>,
                      details: &mut Vec<String>| {
        if let (Some(s), Some(t)) = (sev, title) {
            let detail = details.join(" ");
            let message = if detail.is_empty() {
                t
            } else {
                format!("{t}: {detail}")
            };
            p.diagnostics.push(Diagnostic {
                severity: s,
                code: scope,
                file,
                line,
                col: None,
                message,
            });
            details.clear();
        }
    };

    for line in &lines {
        let trimmed = line.trim();
        let stripped = trimmed.trim_start_matches(['╷', '│', '╵', ' ']);

        if let Some(c) = header_re.captures(trimmed) {
            flush_diag(
                &mut p,
                current_sev.take(),
                current_title.take(),
                current_file.take(),
                current_line.take(),
                current_scope.take(),
                &mut detail_lines,
            );
            current_sev = Some(if &c[1] == "Warning" {
                Severity::Warning
            } else {
                Severity::Error
            });
            current_title = Some(c[2].trim().to_string());
        } else if let Some(c) = loc_re.captures(stripped) {
            current_file = Some(c[1].to_string());
            current_line = c[2].parse::<u32>().ok();
            current_scope = c
                .get(3)
                .map(|m| m.as_str().trim_matches([':', ' ']).to_string());
        } else if stripped.starts_with(|ch: char| ch.is_ascii_digit()) && stripped.contains(':') {
            // Source line echo: skip (e.g. "15: resource ...")
            continue;
        } else if current_title.is_some() && !stripped.is_empty() {
            detail_lines.push(stripped.to_string());
        }
    }

    flush_diag(
        &mut p,
        current_sev,
        current_title,
        current_file,
        current_line,
        current_scope,
        &mut detail_lines,
    );

    super::dedup(&mut p.diagnostics);
    p.summary = count_summary(&p.diagnostics);
    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    const TERRAFORM_VALIDATE_OUTPUT: &str = r#"
╷
│ Error: Missing required argument
│ 
│   on main.tf line 15, in resource "aws_s3_bucket" "assets":
│   15: resource "aws_s3_bucket" "assets" {
│ 
│ The argument "bucket" is required, but was not set.
╵
╷
│ Warning: Argument is deprecated
│ 
│   on variables.tf line 3:
│    3: default = "t2.micro"
│ 
│ Use t3.micro for better performance.
╵
"#;

    #[test]
    fn parses_terraform_validation_errors() {
        let p = parse("terraform validate", TERRAFORM_VALIDATE_OUTPUT);
        assert_eq!(p.tool, "terraform");
        assert_eq!(p.diagnostics.len(), 2);
        assert_eq!(p.diagnostics[0].file.as_deref(), Some("main.tf"));
        assert_eq!(p.diagnostics[0].line, Some(15));
        assert_eq!(
            p.diagnostics[0].code.as_deref(),
            Some("resource \"aws_s3_bucket\" \"assets\"")
        );
        assert!(p.diagnostics[0]
            .message
            .contains("Missing required argument"));
        assert!(p.diagnostics[0]
            .message
            .contains("The argument \"bucket\" is required"));

        assert_eq!(p.diagnostics[1].severity, scout_core::Severity::Warning);
        assert_eq!(p.diagnostics[1].file.as_deref(), Some("variables.tf"));
        assert_eq!(p.diagnostics[1].line, Some(3));
        assert!(p.diagnostics[1].message.contains("Use t3.micro"));
        assert_eq!(p.summary.as_deref(), Some("1 errors, 1 warnings"));
    }
}
