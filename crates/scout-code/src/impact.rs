use anyhow::{anyhow, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactTarget {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub line_start: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependentItem {
    pub path: String,
    pub symbol: Option<String>,
    pub line: u32,
    pub depth: usize,
    pub confidence: f64,
    pub is_test: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactReport {
    pub target: String,
    pub target_path: Option<String>,
    pub direct_callers_count: usize,
    pub transitive_callers_count: usize,
    pub affected_tests_count: usize,
    pub blast_radius_grade: String, // "Low", "Medium", "High", "Critical"
    pub upstream_dependents: Vec<DependentItem>,
    pub affected_tests: Vec<String>,
    pub summary: String,
}

/// Blast-radius grade for a weighted impact count.
pub(crate) fn blast_grade(total_impact: usize) -> &'static str {
    if total_impact > 20 {
        "Critical"
    } else if total_impact > 8 {
        "High"
    } else if total_impact > 2 {
        "Medium"
    } else {
        "Low"
    }
}

/// Like [`analyze_impact`], then (with the `lsp` feature and an installed language server)
/// replaces the name-matched direct callers with exact ones. Without the feature, or when the
/// server is missing, slow, or fails, this is exactly [`analyze_impact`].
#[allow(unused_variables)]
pub fn analyze_impact_precise(
    conn: &Connection,
    root: &std::path::Path,
    target: &str,
    max_depth: usize,
    min_confidence: f64,
) -> Result<ImpactReport> {
    #[cfg_attr(not(feature = "lsp"), allow(unused_mut))]
    let mut report = analyze_impact(conn, target, max_depth, min_confidence)?;
    #[cfg(feature = "lsp")]
    crate::lsp::refine_direct_callers(conn, root, &mut report);
    Ok(report)
}

/// Analyze transitive blast radius of modifying `target` (a symbol name or file path).
pub fn analyze_impact(
    conn: &Connection,
    target: &str,
    max_depth: usize,
    min_confidence: f64,
) -> Result<ImpactReport> {
    // 1. Resolve target: check if it's a file path or symbol name
    let mut target_symbols: Vec<ImpactTarget> = Vec::new();
    let mut is_file_target = false;

    if target.ends_with(".rs")
        || target.ends_with(".cs")
        || target.ends_with(".ts")
        || target.ends_with(".py")
        || target.ends_with(".go")
        || target.contains('/')
    {
        is_file_target = true;
        let mut stmt =
            conn.prepare("SELECT name, path, kind, line_start FROM symbols WHERE path = ?1")?;
        let rows = stmt.query_map([target], |r| {
            Ok(ImpactTarget {
                name: r.get(0)?,
                path: r.get(1)?,
                kind: r.get(2)?,
                line_start: r.get(3)?,
            })
        })?;
        for r in rows {
            target_symbols.push(r?);
        }
    }

    if target_symbols.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT name, path, kind, line_start FROM symbols WHERE name = ?1 ORDER BY (path NOT LIKE '%test%') DESC",
        )?;
        let rows = stmt.query_map([target], |r| {
            Ok(ImpactTarget {
                name: r.get(0)?,
                path: r.get(1)?,
                kind: r.get(2)?,
                line_start: r.get(3)?,
            })
        })?;
        for r in rows {
            target_symbols.push(r?);
        }
    }

    if target_symbols.is_empty() && !is_file_target {
        return Err(anyhow!("Target '{}' not found in symbols table", target));
    }

    let target_path = target_symbols.first().map(|s| s.path.clone());

    // 2. Transitive BFS traversal of callers/references
    let mut visited_locations: HashSet<(String, u32)> = HashSet::new();
    let mut queue: VecDeque<(String, usize, f64)> = VecDeque::new(); // (symbol_name, depth, cumulative_confidence)

    for s in &target_symbols {
        queue.push_back((s.name.clone(), 1, 1.0));
    }
    if is_file_target {
        queue.push_back((target.to_string(), 1, 1.0));
    }

    let mut upstream_dependents = Vec::new();
    let mut affected_tests_set = HashSet::new();

    let mut ref_stmt =
        conn.prepare("SELECT path, name, line FROM refs WHERE name = ?1 ORDER BY path, line")?;

    while let Some((sym_name, depth, conf)) = queue.pop_front() {
        if depth > max_depth {
            continue;
        }

        let rows = ref_stmt.query_map([&sym_name], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
            ))
        })?;

        for r in rows {
            let (ref_path, _name, ref_line) = r?;
            if let Some(tp) = &target_path {
                if &ref_path == tp {
                    continue; // Skip references within the same file for external blast radius
                }
            }

            if !visited_locations.insert((ref_path.clone(), ref_line)) {
                continue;
            }

            // Weight calculation: explicit vs unverified
            let edge_weight = if ref_path.contains("/tests/") || ref_path.contains("test") {
                0.9
            } else {
                0.8
            };
            let new_conf = conf * edge_weight;
            if new_conf < min_confidence {
                continue;
            }

            let is_test = ref_path.contains("/tests/")
                || ref_path.contains("test")
                || ref_path.ends_with("_test.go");
            if is_test {
                affected_tests_set.insert(ref_path.clone());
            }

            upstream_dependents.push(DependentItem {
                path: ref_path.clone(),
                symbol: Some(sym_name.clone()),
                line: ref_line,
                depth,
                confidence: new_conf,
                is_test,
            });

            // Enqueue definitions in this calling file for transitive search
            if depth < max_depth {
                let mut callers_stmt = conn.prepare(
                    "SELECT name FROM symbols WHERE path = ?1 AND line_start <= ?2 AND line_end >= ?2 LIMIT 1",
                )?;
                if let Ok(caller_sym) = callers_stmt
                    .query_row([&ref_path, &ref_line.to_string()], |r| {
                        r.get::<_, String>(0)
                    })
                {
                    queue.push_back((caller_sym, depth + 1, new_conf));
                }
            }
        }
    }

    let direct_callers_count = upstream_dependents
        .iter()
        .filter(|d| d.depth == 1 && !d.is_test)
        .count();
    let transitive_callers_count = upstream_dependents
        .iter()
        .filter(|d| d.depth > 1 && !d.is_test)
        .count();
    let affected_tests_count = affected_tests_set.len();

    let total_impact = direct_callers_count + transitive_callers_count * 2 + affected_tests_count;
    let blast_radius_grade = blast_grade(total_impact).to_string();

    let summary = format!(
        "Editing '{}' directly impacts {} callers, {} transitive dependents across {} test fixtures (Blast Radius: {})",
        target, direct_callers_count, transitive_callers_count, affected_tests_count, blast_radius_grade
    );

    let mut affected_tests: Vec<String> = affected_tests_set.into_iter().collect();
    affected_tests.sort();

    Ok(ImpactReport {
        target: target.to_string(),
        target_path,
        direct_callers_count,
        transitive_callers_count,
        affected_tests_count,
        blast_radius_grade,
        upstream_dependents,
        affected_tests,
        summary,
    })
}

/// Format the impact report into a concise markdown brief.
pub fn format_impact_markdown(report: &ImpactReport) -> String {
    let mut out = format!("# Impact Analysis: `{}`\n\n", report.target);
    out.push_str(&format!(
        "> **Blast Radius: {}** — {}\n\n",
        report.blast_radius_grade, report.summary
    ));

    out.push_str("### Direct & Transitive Callers\n");
    if report.upstream_dependents.is_empty() {
        out.push_str("- No external callers detected.\n");
    } else {
        for (count, d) in report.upstream_dependents.iter().enumerate() {
            if count >= 15 {
                out.push_str(&format!(
                    "- … and {} more dependents elided\n",
                    report.upstream_dependents.len() - count
                ));
                break;
            }
            let test_tag = if d.is_test { " [TEST]" } else { "" };
            out.push_str(&format!(
                "- `{}:{}` (depth {}, conf {:.0}%){}\n",
                d.path,
                d.line,
                d.depth,
                d.confidence * 100.0,
                test_tag
            ));
        }
    }

    if !report.affected_tests.is_empty() {
        out.push_str("\n### Affected Test Fixtures (Run with `scout run --impact`)\n");
        for t in &report.affected_tests {
            out.push_str(&format!("- `{}`\n", t));
        }
    }

    out
}

/// Builds an optimized test execution command targeting only the affected test fixtures.
/// Falls back to the full command when no affected tests are mapped.
pub fn build_impact_test_command(base_cmd: &str, affected_tests: &[String]) -> String {
    if affected_tests.is_empty() {
        return base_cmd.to_string();
    }

    let trimmed = base_cmd.trim();
    if trimmed.starts_with("cargo test") {
        let mut test_targets = Vec::new();
        let mut test_filters = Vec::new();
        for t in affected_tests {
            if let Some(rest) = t.strip_prefix("tests/") {
                let name = rest.trim_end_matches(".rs");
                if !name.contains('/') && !test_targets.contains(&name.to_string()) {
                    test_targets.push(name.to_string());
                }
            } else if t.ends_with(".rs") {
                let stem = std::path::Path::new(t)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if !test_filters.contains(&stem.to_string()) {
                    test_filters.push(stem.to_string());
                }
            }
        }
        if !test_targets.is_empty() {
            let mut cmd = trimmed.to_string();
            for target in test_targets {
                cmd.push_str(&format!(" --test {target}"));
            }
            return cmd;
        } else if !test_filters.is_empty() {
            return format!("{} -- {}", trimmed, test_filters.join(" "));
        }
    } else if trimmed.starts_with("dotnet test") {
        let filters: Vec<String> = affected_tests
            .iter()
            .map(|t| {
                let stem = std::path::Path::new(t)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(t);
                format!("FullyQualifiedName~{stem}")
            })
            .collect();
        return format!("{} --filter \"{}\"", trimmed, filters.join("|"));
    } else if trimmed.starts_with("pytest")
        || trimmed.starts_with("jest")
        || trimmed.starts_with("npx jest")
    {
        return format!("{} {}", trimmed, affected_tests.join(" "));
    } else if trimmed.starts_with("go test") {
        let names: Vec<&str> = affected_tests
            .iter()
            .map(|t| {
                std::path::Path::new(t)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(t)
            })
            .collect();
        return format!("{} -run {}", trimmed, names.join("|"));
    }

    format!("{} {}", trimmed, affected_tests.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_impact_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE symbols (
                 id INTEGER PRIMARY KEY,
                 path TEXT NOT NULL,
                 name TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 line_start INTEGER NOT NULL,
                 line_end INTEGER NOT NULL,
                 signature TEXT NOT NULL
             )",
            [],
        )
        .unwrap();

        conn.execute(
            "CREATE TABLE refs (
                 id INTEGER PRIMARY KEY,
                 path TEXT NOT NULL,
                 name TEXT NOT NULL,
                 line INTEGER NOT NULL
             )",
            [],
        )
        .unwrap();

        conn
    }

    #[test]
    fn test_impact_edge_weights_and_confidence() {
        let conn = setup_impact_db();

        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/processor.rs', 'Processor', 'struct', 1, 10, 'pub struct Processor')",
            [],
        )
        .unwrap();

        // Caller in regular code (edge weight 0.8)
        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('src/service.rs', 'Processor', 15)",
            [],
        )
        .unwrap();

        // Caller in test fixture (edge weight 0.9)
        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('tests/processor_test.rs', 'Processor', 25)",
            [],
        )
        .unwrap();

        let report = analyze_impact(&conn, "Processor", 1, 0.05).unwrap();
        assert_eq!(report.upstream_dependents.len(), 2);

        let service_dep = report
            .upstream_dependents
            .iter()
            .find(|d| d.path == "src/service.rs")
            .unwrap();
        assert!((service_dep.confidence - 0.8).abs() < 1e-4);
        assert!(!service_dep.is_test);

        let test_dep = report
            .upstream_dependents
            .iter()
            .find(|d| d.path == "tests/processor_test.rs")
            .unwrap();
        assert!((test_dep.confidence - 0.9).abs() < 1e-4);
        assert!(test_dep.is_test);
        assert_eq!(
            report.affected_tests,
            vec!["tests/processor_test.rs".to_string()]
        );
    }

    #[test]
    fn test_impact_transitive_depth() {
        let conn = setup_impact_db();

        // Base -> Mid -> Top -> Apex
        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/base.rs', 'Base', 'struct', 1, 10, 'pub struct Base')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/mid.rs', 'Mid', 'function', 1, 20, 'pub fn Mid()')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/top.rs', 'Top', 'function', 1, 20, 'pub fn Top()')",
            [],
        )
        .unwrap();

        // Mid calls Base (line 10 is inside Mid: 1..20)
        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('src/mid.rs', 'Base', 10)",
            [],
        )
        .unwrap();
        // Top calls Mid (line 10 is inside Top: 1..20)
        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('src/top.rs', 'Mid', 10)",
            [],
        )
        .unwrap();
        // Apex calls Top
        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('src/apex.rs', 'Top', 10)",
            [],
        )
        .unwrap();

        // Depth 1: should only include Mid
        let r1 = analyze_impact(&conn, "Base", 1, 0.01).unwrap();
        assert_eq!(r1.upstream_dependents.len(), 1);
        assert_eq!(r1.upstream_dependents[0].path, "src/mid.rs");

        // Depth 2: should include Mid and Top
        let r2 = analyze_impact(&conn, "Base", 2, 0.01).unwrap();
        assert_eq!(r2.upstream_dependents.len(), 2);
        assert!(r2
            .upstream_dependents
            .iter()
            .any(|d| d.path == "src/mid.rs"));
        assert!(r2
            .upstream_dependents
            .iter()
            .any(|d| d.path == "src/top.rs"));

        // Depth 3: should include Mid, Top, and Apex
        let r3 = analyze_impact(&conn, "Base", 3, 0.01).unwrap();
        assert_eq!(r3.upstream_dependents.len(), 3);
        assert!(r3
            .upstream_dependents
            .iter()
            .any(|d| d.path == "src/apex.rs"));
    }

    #[test]
    fn test_impact_confidence_pruning() {
        let conn = setup_impact_db();

        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/base.rs', 'Base', 'struct', 1, 10, 'pub struct Base')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/mid.rs', 'Mid', 'function', 1, 20, 'pub fn Mid()')",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('src/mid.rs', 'Base', 10)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('src/top.rs', 'Mid', 10)",
            [],
        )
        .unwrap();

        // Depth 1 conf = 0.80, Depth 2 conf = 0.64
        // Pruning with min_confidence = 0.70 should prune Depth 2 (0.64) and retain Depth 1 (0.80)
        let report = analyze_impact(&conn, "Base", 2, 0.70).unwrap();
        assert_eq!(report.upstream_dependents.len(), 1);
        assert_eq!(report.upstream_dependents[0].path, "src/mid.rs");
        assert_eq!(report.upstream_dependents[0].depth, 1);
    }
}

#[test]
fn test_build_impact_test_command_cargo() {
    let cmd = build_impact_test_command("cargo test", &["tests/unit_test.rs".to_string()]);
    assert_eq!(cmd, "cargo test --test unit_test");

    let cmd_multi = build_impact_test_command(
        "cargo test",
        &["tests/test_a.rs".to_string(), "tests/test_b.rs".to_string()],
    );
    assert_eq!(cmd_multi, "cargo test --test test_a --test test_b");
}

#[test]
fn test_build_impact_test_command_dotnet() {
    let cmd = build_impact_test_command("dotnet test", &["tests/ControllerTests.cs".to_string()]);
    assert_eq!(
        cmd,
        "dotnet test --filter \"FullyQualifiedName~ControllerTests\""
    );
}

#[test]
fn test_build_impact_test_command_pytest_and_jest() {
    let py_cmd = build_impact_test_command("pytest", &["tests/test_auth.py".to_string()]);
    assert_eq!(py_cmd, "pytest tests/test_auth.py");

    let jest_cmd = build_impact_test_command("npx jest", &["tests/auth.test.ts".to_string()]);
    assert_eq!(jest_cmd, "npx jest tests/auth.test.ts");
}

#[test]
fn test_build_impact_test_command_fallback_when_empty() {
    let cmd = build_impact_test_command("cargo test --all", &[]);
    assert_eq!(cmd, "cargo test --all");
}
