use scout_core::{Diagnostic, Severity};
use std::collections::HashMap;

/// Classifies diagnostics into root cause diagnostics vs cascaded secondary diagnostics.
/// Downstream type-inference, trait-bound, and missing-method errors that occur in the same file
/// as an unresolved import or missing type are suppressed into a high-signal summary line.
pub fn filter_cascaded_diagnostics(diags: &[Diagnostic]) -> (Vec<Diagnostic>, Vec<String>) {
    if diags.len() <= 3 {
        return (diags.to_vec(), Vec::new());
    }

    // 1. Group diagnostics by file
    let mut by_file: HashMap<String, Vec<&Diagnostic>> = HashMap::new();
    let mut no_file: Vec<&Diagnostic> = Vec::new();

    for d in diags {
        if let Some(f) = &d.file {
            by_file.entry(f.clone()).or_default().push(d);
        } else {
            no_file.push(d);
        }
    }

    let mut kept = Vec::new();
    let mut cascade_summaries = Vec::new();

    for (file, file_diags) in by_file {
        // Look for root errors in this file
        let primary_root = file_diags
            .iter()
            .find(|d| d.severity == Severity::Error && is_root_diagnostic(d));

        if let Some(root_diag) = primary_root {
            let primary_label =
                root_diag
                    .code
                    .as_deref()
                    .unwrap_or(if root_diag.message.len() > 30 {
                        &root_diag.message[..30]
                    } else {
                        &root_diag.message
                    });

            // Find secondary diagnostics that can be cascaded
            let mut file_kept = Vec::new();
            let mut suppressed_count = 0usize;

            for d in file_diags {
                if is_root_diagnostic(d) || !is_secondary_diagnostic(d) {
                    file_kept.push((*d).clone());
                } else {
                    suppressed_count += 1;
                }
            }

            if suppressed_count > 0 {
                cascade_summaries.push(format!(
                    "(+ {suppressed_count} downstream type errors in `{file}` suppressed; likely caused by `{primary_label}`)"
                ));
            }

            kept.extend(file_kept);
        } else {
            // No root error detected; keep all diagnostics
            for d in file_diags {
                kept.push((*d).clone());
            }
        }
    }

    for d in no_file {
        kept.push((*d).clone());
    }

    (kept, cascade_summaries)
}

fn is_root_diagnostic(d: &Diagnostic) -> bool {
    let msg = d.message.to_ascii_lowercase();
    let code = d.code.as_deref().unwrap_or("").to_ascii_uppercase();

    // Error codes for missing types, unresolved symbols, unresolved imports
    code == "E0412"
        || code == "E0425"
        || code == "E0432"
        || code == "E0433"
        || code == "E0405"
        || code == "CS0246"
        || code == "CS0103"
        || code == "CS1002"
        || code == "CS1513"
        || code == "TS2304"
        || code == "TS2307"
        || code == "CMAKE"
        || code == "DOCKERBUILD"
        || code == "P1001"
        || code == "P2002"
        || code == "PRISMASCHEMA"
        || code == "EFCORE"
        || msg.contains("cannot find type")
        || msg.contains("cannot find value")
        || msg.contains("unresolved import")
        || msg.contains("the type or namespace name")
        || msg.contains("cannot find module")
        || msg.contains("syntax error")
        || msg.contains("file not found")
        || msg.contains("undeclared identifier")
        || msg.contains("was not declared in this scope")
        || msg.contains("undefined reference to")
        || msg.contains("cannot find symbol")
        || msg.contains("package does not exist")
        || msg.contains("missing required argument")
        || msg.contains("failed to solve")
        || msg.contains("can't reach database server")
}

fn is_secondary_diagnostic(d: &Diagnostic) -> bool {
    let msg = d.message.to_ascii_lowercase();
    let code = d.code.as_deref().unwrap_or("").to_ascii_uppercase();

    // Cascaded secondary error codes: trait bounds, type mismatch, method not found on unknown type
    code == "E0277"
        || code == "E0599"
        || code == "E0308"
        || code == "E0282"
        || code == "CS1061"
        || code == "CS0266"
        || code == "CS1503"
        || code == "TS2339"
        || code == "TS2345"
        || msg.contains("the trait bound")
        || msg.contains("no method named")
        || msg.contains("mismatched types")
        || msg.contains("type annotations needed")
        || msg.contains("does not contain a definition for")
        || msg.contains("property does not exist on type")
        || msg.contains("candidate function not viable")
        || msg.contains("no member named")
        || msg.contains("invalid operands to binary expression")
        || msg.contains("incompatible types")
        || msg.contains("cannot be applied to given types")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cascade_filtering_suppresses_secondary_errors() {
        let root = Diagnostic {
            severity: Severity::Error,
            code: Some("E0412".to_string()),
            file: Some("src/main.rs".to_string()),
            line: Some(10),
            col: Some(5),
            message: "cannot find type `Foo` in this scope".to_string(),
        };

        let mut diags = vec![root.clone()];
        for i in 1..=10 {
            diags.push(Diagnostic {
                severity: Severity::Error,
                code: Some("E0599".to_string()),
                file: Some("src/main.rs".to_string()),
                line: Some(20 + i),
                col: Some(5),
                message: format!("no method named `bar_{i}` found for type `_`"),
            });
        }

        let (kept, summaries) = filter_cascaded_diagnostics(&diags);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].code.as_deref(), Some("E0412"));
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].contains("10 downstream type errors"));
    }

    #[test]
    fn test_cascade_filtering_suppresses_clang_and_jvm_secondary_errors() {
        // Clang cascade: undeclared identifier suppresses candidate function not viable
        let clang_root = Diagnostic {
            severity: Severity::Error,
            code: None,
            file: Some("src/main.cpp".to_string()),
            line: Some(10),
            col: Some(5),
            message: "use of undeclared identifier 'UserSession'".to_string(),
        };
        let mut clang_diags = vec![clang_root.clone()];
        for i in 1..=5 {
            clang_diags.push(Diagnostic {
                severity: Severity::Error,
                code: None,
                file: Some("src/main.cpp".to_string()),
                line: Some(15 + i),
                col: Some(5),
                message: format!("no member named 'get_token_{i}' in 'UserSession'"),
            });
        }
        let (kept, summaries) = filter_cascaded_diagnostics(&clang_diags);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].message.contains("undeclared identifier"));
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].contains("5 downstream type errors"));

        // JVM cascade: cannot find symbol suppresses incompatible types
        let jvm_root = Diagnostic {
            severity: Severity::Error,
            code: None,
            file: Some("src/App.java".to_string()),
            line: Some(8),
            col: None,
            message: "cannot find symbol symbol: class Token location: class App".to_string(),
        };
        let mut jvm_diags = vec![jvm_root.clone()];
        for i in 1..=4 {
            jvm_diags.push(Diagnostic {
                severity: Severity::Error,
                code: None,
                file: Some("src/App.java".to_string()),
                line: Some(12 + i),
                col: None,
                message: format!(
                    "incompatible types: Token cannot be converted to String in step {i}"
                ),
            });
        }
        let (kept_jvm, summaries_jvm) = filter_cascaded_diagnostics(&jvm_diags);
        assert_eq!(kept_jvm.len(), 1);
        assert!(kept_jvm[0].message.contains("cannot find symbol"));
        assert_eq!(summaries_jvm.len(), 1);
        assert!(summaries_jvm[0].contains("4 downstream type errors"));
    }
}
