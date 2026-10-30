use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuspectHunk {
    pub file: String,
    pub symbol: Option<String>,
    pub diff_hunk: String,
    pub graph_distance: usize,
    pub failure_site: String,
    pub confidence: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegressionReport {
    pub failure_sites: Vec<String>,
    pub modified_files: Vec<String>,
    pub suspect_hunks: Vec<SuspectHunk>,
    pub top_suspect_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DiffFileChange {
    pub file: String,
    pub hunks: Vec<String>,
    pub modified_lines: Vec<u32>,
}

/// Correlate failure locations against pre-parsed git diff changes.
pub fn correlate_regression_with_diff(
    diff_changes: &[DiffFileChange],
    conn: Option<&Connection>,
    failure_locations: &[(String, Option<u32>)],
) -> RegressionReport {
    let modified_files: Vec<String> = diff_changes.iter().map(|d| d.file.clone()).collect();

    let failure_sites: Vec<String> = failure_locations
        .iter()
        .map(|(f, l)| match l {
            Some(line) => format!("{f}:{line}"),
            None => f.clone(),
        })
        .collect();

    if failure_locations.is_empty() || diff_changes.is_empty() {
        return RegressionReport {
            failure_sites,
            modified_files,
            suspect_hunks: Vec::new(),
            top_suspect_summary: None,
        };
    }

    let mut suspects = Vec::new();

    for (fail_file, fail_line) in failure_locations {
        let fail_label = match fail_line {
            Some(l) => format!("{fail_file}:{l}"),
            None => fail_file.clone(),
        };

        // Check if fail_file is directly in modified files (distance = 0)
        if let Some(change) = diff_changes
            .iter()
            .find(|d| &d.file == fail_file || fail_file.ends_with(&d.file))
        {
            let hunk = change
                .hunks
                .first()
                .cloned()
                .unwrap_or_else(|| "modified file".to_string());
            suspects.push(SuspectHunk {
                file: change.file.clone(),
                symbol: None,
                diff_hunk: hunk,
                graph_distance: 0,
                failure_site: fail_label.clone(),
                confidence: 0.95,
            });
            continue;
        }

        // Search in call/reference graph if connection is available
        if let Some(conn) = conn {
            if let Some(suspect) = find_graph_suspect(conn, fail_file, diff_changes, &fail_label) {
                suspects.push(suspect);
            }
        }
    }

    // Sort suspects by shortest graph distance, then highest confidence
    suspects.sort_by(|a, b| {
        a.graph_distance
            .cmp(&b.graph_distance)
            .then(b.confidence.total_cmp(&a.confidence))
    });

    let top_suspect_summary = suspects.first().map(|s| {
        format!(
            "Suspect root cause: recent edits in `{}` (distance {}) linked to failure at `{}`",
            s.file, s.graph_distance, s.failure_site
        )
    });

    RegressionReport {
        failure_sites,
        modified_files,
        suspect_hunks: suspects,
        top_suspect_summary,
    }
}

/// Correlate failure locations with recent uncommitted or branch git changes to isolate the root cause.
pub fn correlate_regression(
    root: &Path,
    conn: Option<&Connection>,
    failure_locations: &[(String, Option<u32>)], // (file, line)
) -> Result<RegressionReport> {
    let diff_changes = parse_git_diff_hunks(root)?;
    Ok(correlate_regression_with_diff(
        &diff_changes,
        conn,
        failure_locations,
    ))
}

fn find_graph_suspect(
    conn: &Connection,
    fail_file: &str,
    diff_changes: &[DiffFileChange],
    fail_label: &str,
) -> Option<SuspectHunk> {
    // 1. Find symbols referenced in fail_file
    let mut ref_stmt = conn
        .prepare("SELECT DISTINCT name FROM refs WHERE path = ?1")
        .ok()?;
    let ref_rows = ref_stmt
        .query_map([fail_file], |r| r.get::<_, String>(0))
        .ok()?;
    let mut direct_refs = HashSet::new();
    for r in ref_rows.flatten() {
        direct_refs.insert(r);
    }

    // 2. Check which modified files define any of these referenced symbols (distance = 1)
    for change in diff_changes {
        let mut sym_stmt = conn
            .prepare("SELECT name FROM symbols WHERE path = ?1")
            .ok()?;
        let sym_rows = sym_stmt
            .query_map([&change.file], |r| r.get::<_, String>(0))
            .ok()?;
        for sym in sym_rows.flatten() {
            if direct_refs.contains(&sym) {
                let hunk = change.hunks.first().cloned().unwrap_or_default();
                return Some(SuspectHunk {
                    file: change.file.clone(),
                    symbol: Some(sym),
                    diff_hunk: hunk,
                    graph_distance: 1,
                    failure_site: fail_label.to_string(),
                    confidence: 0.85,
                });
            }
        }
    }

    None
}

/// Parse unified git diff text into structured file changes and hunks.
pub fn parse_git_diff_text(text: &str) -> Vec<DiffFileChange> {
    let mut changes = Vec::new();

    let mut current_file: Option<String> = None;
    let mut current_hunks = Vec::new();
    let mut current_lines = Vec::new();
    let mut current_hunk_buf = String::new();

    for line in text.lines() {
        if line.starts_with("diff --git ") {
            if let Some(f) = current_file.take() {
                if !current_hunk_buf.is_empty() {
                    current_hunks.push(current_hunk_buf.clone());
                }
                changes.push(DiffFileChange {
                    file: f,
                    hunks: current_hunks,
                    modified_lines: current_lines,
                });
                current_hunks = Vec::new();
                current_lines = Vec::new();
                current_hunk_buf = String::new();
            }
            // Parse filename from diff --git a/file b/file
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 {
                current_file = Some(parts[3].trim_start_matches("b/").to_string());
            }
        } else if line.starts_with("@@") {
            if !current_hunk_buf.is_empty() {
                current_hunks.push(current_hunk_buf.clone());
                current_hunk_buf.clear();
            }
            current_hunk_buf.push_str(line);
            current_hunk_buf.push('\n');

            // parse @@ -start,len +start,len @@
            if let Some(plus) = line.split('+').nth(1) {
                if let Some(start_str) = plus.split([',', ' ']).next() {
                    if let Ok(l) = start_str.parse::<u32>() {
                        current_lines.push(l);
                    }
                }
            }
        } else if !current_hunk_buf.is_empty() && current_hunk_buf.len() < 1000 {
            current_hunk_buf.push_str(line);
            current_hunk_buf.push('\n');
        }
    }

    if let Some(f) = current_file {
        if !current_hunk_buf.is_empty() {
            current_hunks.push(current_hunk_buf);
        }
        changes.push(DiffFileChange {
            file: f,
            hunks: current_hunks,
            modified_lines: current_lines,
        });
    }

    changes
}

pub fn parse_git_diff_hunks(root: &Path) -> Result<Vec<DiffFileChange>> {
    let out = Command::new("git")
        .args(["diff", "HEAD", "--unified=3"])
        .current_dir(root)
        .stderr(Stdio::null())
        .output()?;

    if !out.status.success() {
        return Ok(Vec::new());
    }

    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_git_diff_text(&text))
}

pub fn format_regression_markdown(report: &RegressionReport) -> String {
    let mut out = String::from("# Regression Blame Analysis\n\n");
    if let Some(summary) = &report.top_suspect_summary {
        out.push_str(&format!("> **Root Cause Highlight:** {summary}\n\n"));
    }

    if report.suspect_hunks.is_empty() {
        out.push_str(
            "No direct correlation between current uncommitted diffs and the failure sites.\n",
        );
    } else {
        out.push_str("### Suspect Modified Hunks\n");
        for s in &report.suspect_hunks {
            let sym_label = s
                .symbol
                .as_deref()
                .map(|sym| format!(" (symbol `{sym}`) "))
                .unwrap_or_default();
            out.push_str(&format!(
                "- **`{}`**{}— distance {} to failure `{}` (confidence {:.0}%):\n",
                s.file,
                sym_label,
                s.graph_distance,
                s.failure_site,
                s.confidence * 100.0
            ));
            out.push_str("```diff\n");
            out.push_str(&s.diff_hunk);
            out.push_str("```\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_git_diff_text_uncommitted_hunks() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,4 +10,5 @@ fn process() {
-    let x = 1;
+    let x = 2;
+    let y = 3;
 }
diff --git a/src/util.rs b/src/util.rs
index 3333333..4444444 100644
--- a/src/util.rs
+++ b/src/util.rs
@@ -5,2 +5,2 @@
-pub const TIMEOUT: u64 = 100;
+pub const TIMEOUT: u64 = 500;
"#;

        let changes = parse_git_diff_text(diff);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].file, "src/lib.rs");
        assert_eq!(changes[0].hunks.len(), 1);
        assert!(changes[0].hunks[0].contains("+    let y = 3;"));
        assert_eq!(changes[0].modified_lines, vec![10]);

        assert_eq!(changes[1].file, "src/util.rs");
        assert_eq!(changes[1].hunks.len(), 1);
        assert!(changes[1].hunks[0].contains("TIMEOUT: u64 = 500"));
    }

    #[test]
    fn test_regression_distance_ranking_direct_vs_graph() {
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

        // Modified files:
        // 1. src/direct_fail.rs (failure happened directly here -> Distance 0)
        // 2. src/models.rs (defines SharedState, referenced by tests/test_runner.rs -> Distance 1)
        let diff_changes = vec![
            DiffFileChange {
                file: "src/models.rs".to_string(),
                hunks: vec!["@@ -5,3 +5,4 @@\n+pub struct SharedState;".to_string()],
                modified_lines: vec![5],
            },
            DiffFileChange {
                file: "src/direct_fail.rs".to_string(),
                hunks: vec!["@@ -12,2 +12,2 @@\n-assert!(true);\n+assert!(false);".to_string()],
                modified_lines: vec![12],
            },
        ];

        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/models.rs', 'SharedState', 'struct', 5, 8, 'pub struct SharedState')",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO refs (path, name, line) VALUES ('tests/test_runner.rs', 'SharedState', 20)",
            [],
        )
        .unwrap();

        // Failures observed at tests/test_runner.rs:20 and src/direct_fail.rs:12
        let failure_locations = vec![
            ("tests/test_runner.rs".to_string(), Some(20)),
            ("src/direct_fail.rs".to_string(), Some(12)),
        ];

        let report = correlate_regression_with_diff(&diff_changes, Some(&conn), &failure_locations);
        assert_eq!(report.suspect_hunks.len(), 2);

        // Distance 0 suspect (src/direct_fail.rs) must sort FIRST ahead of Distance 1 (src/models.rs)
        assert_eq!(report.suspect_hunks[0].file, "src/direct_fail.rs");
        assert_eq!(report.suspect_hunks[0].graph_distance, 0);
        assert!((report.suspect_hunks[0].confidence - 0.95).abs() < 1e-4);

        assert_eq!(report.suspect_hunks[1].file, "src/models.rs");
        assert_eq!(report.suspect_hunks[1].graph_distance, 1);
        assert!((report.suspect_hunks[1].confidence - 0.85).abs() < 1e-4);
        assert_eq!(
            report.suspect_hunks[1].symbol,
            Some("SharedState".to_string())
        );

        let summary = report.top_suspect_summary.unwrap();
        assert!(summary.contains("src/direct_fail.rs"));
        assert!(summary.contains("distance 0"));
    }
}
