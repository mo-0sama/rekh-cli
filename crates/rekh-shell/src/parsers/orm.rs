use super::{count_summary, invokes, Parsed};
use scout_core::{Diagnostic, Severity};

pub(super) fn detect(command: &str, output: &str) -> bool {
    (invokes(command, "dotnet") && command.contains("ef"))
        || invokes(command, "prisma")
        || (invokes(command, "npx") && command.contains("prisma"))
        || (invokes(command, "pnpm") && command.contains("prisma"))
        || output.contains("PrismaClient")
        || output.contains("Microsoft.EntityFrameworkCore")
        || output.contains("No DbContext named")
        || output.contains("Unable to create a DbContext")
        || output.contains("Schema validation error")
        || output.contains("P1001")
        || output.contains("P2002")
}

pub(super) fn parse(_command: &str, output: &str) -> Parsed {
    let prisma_code_re = re!(r"^(?:Error:\s+)?(P\d{4}):\s*(.+)$");
    let prisma_schema_re = re!(r"^(?:Error in\s+)?([^\s:]+\.prisma):(\d+)(?::(\d+))?:\s*(.+)$");
    let prisma_val_re = re!(r"^Schema validation error.*line (\d+)(?:,\s*column (\d+))?:?\s*(.*)$");
    let ef_unable_re = re!(
        r"^Unable to create (?:an instance of |a )?DbContext.*?'([^']+)'.*?(?:The exception '(.+?)'|was thrown)"
    );
    let ef_no_ctx_re = re!(r"^No DbContext named '([^']+)' was found");

    let lines: Vec<&str> = output.lines().collect();
    let mut p = Parsed::default();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();

        if let Some(c) = prisma_code_re.captures(trimmed) {
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some(c[1].to_string()),
                file: Some("schema.prisma".to_string()),
                line: None,
                col: None,
                message: c[2].trim().to_string(),
            });
        } else if let Some(c) = prisma_schema_re.captures(trimmed) {
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some("PrismaSchema".to_string()),
                file: Some(c[1].to_string()),
                line: c[2].parse().ok(),
                col: c.get(3).and_then(|m| m.as_str().parse().ok()),
                message: c[4].trim().to_string(),
            });
        } else if let Some(c) = prisma_val_re.captures(trimmed) {
            let next_msg = lines
                .iter()
                .skip(i + 1)
                .take(2)
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string())
                .unwrap_or_default();
            let mut msg = c[3].trim().to_string();
            if !next_msg.is_empty() {
                if !msg.is_empty() {
                    msg.push(' ');
                }
                msg.push_str(&next_msg);
            }
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some("PrismaValidation".to_string()),
                file: Some("schema.prisma".to_string()),
                line: c[1].parse().ok(),
                col: c.get(2).and_then(|m| m.as_str().parse().ok()),
                message: msg,
            });
        } else if let Some(c) = ef_unable_re.captures(trimmed) {
            let ctx = &c[1];
            let exc = c.get(2).map(|m| m.as_str()).unwrap_or(trimmed);
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some("EFCore".to_string()),
                file: None,
                line: None,
                col: None,
                message: format!("DbContext '{ctx}': {exc}"),
            });
        } else if let Some(c) = ef_no_ctx_re.captures(trimmed) {
            p.diagnostics.push(Diagnostic {
                severity: Severity::Error,
                code: Some("EFCore".to_string()),
                file: None,
                line: None,
                col: None,
                message: format!("No DbContext named '{}' was found in assembly", &c[1]),
            });
        }
    }

    super::dedup(&mut p.diagnostics);
    p.summary =
        count_summary(&p.diagnostics).or_else(|| p.diagnostics.first().map(|d| d.message.clone()));
    p
}

#[cfg(test)]
mod tests {
    use super::super::parse;

    const PRISMA_OUTPUT: &str = r#"
Environment variables loaded from .env
Prisma schema loaded from prisma/schema.prisma
Datasource "db": PostgreSQL database "mydb", schema "public" at "localhost:5432"

Error: P1001: Can't reach database server at `localhost:5432`
Please make sure your database server is running at `localhost:5432`.
"#;

    const PRISMA_SCHEMA_FAIL: &str = r#"
Prisma schema loaded from prisma/schema.prisma
Error in schema.prisma:28:4: Type "MissingRelation" is neither a built-in type, nor refers to another model.
"#;

    const EF_OUTPUT: &str = r#"
Build started...
Build succeeded.
Unable to create a DbContext of type 'ApplicationDbContext'. The exception 'Unable to resolve service for type 'Microsoft.Extensions.Configuration.IConfiguration' while attempting to activate 'ApplicationDbContext'.' was thrown.
"#;

    #[test]
    fn parses_prisma_connection_error() {
        let p = parse("npx prisma migrate dev", PRISMA_OUTPUT);
        assert_eq!(p.tool, "orm");
        assert_eq!(p.diagnostics.len(), 1);
        assert_eq!(p.diagnostics[0].code.as_deref(), Some("P1001"));
        assert!(p.diagnostics[0]
            .message
            .contains("Can't reach database server"));
    }

    #[test]
    fn parses_prisma_schema_validation_error() {
        let p = parse("prisma validate", PRISMA_SCHEMA_FAIL);
        assert_eq!(p.tool, "orm");
        assert_eq!(p.diagnostics.len(), 1);
        assert_eq!(p.diagnostics[0].file.as_deref(), Some("schema.prisma"));
        assert_eq!(p.diagnostics[0].line, Some(28));
        assert_eq!(p.diagnostics[0].col, Some(4));
        assert!(p.diagnostics[0].message.contains("MissingRelation"));
    }

    #[test]
    fn parses_dotnet_ef_context_activation_error() {
        let p = parse("dotnet ef migrations add Init", EF_OUTPUT);
        assert_eq!(p.tool, "orm");
        assert_eq!(p.diagnostics.len(), 1);
        assert_eq!(p.diagnostics[0].code.as_deref(), Some("EFCore"));
        assert!(p.diagnostics[0].message.contains("ApplicationDbContext"));
        assert!(p.diagnostics[0]
            .message
            .contains("Unable to resolve service"));
    }
}
