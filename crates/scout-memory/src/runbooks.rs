use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Runbook {
    pub id: i64,
    pub error_template: String,
    pub error_code: String,
    pub resolution_diff: String,
    pub files_changed: String,
    pub created_at: i64,
    pub success_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticSignature {
    pub error_code: String,
    pub error_template: String,
}

/// Extract diagnostic signatures (Drain template + error code) from raw diagnostic lines or Diagnostic objects.
pub fn extract_diagnostic_signatures(text_lines: &[String]) -> Vec<DiagnosticSignature> {
    let mut signatures = Vec::new();
    let mut drain = scout_pack::drain::Drain::new(0.5);

    for line in text_lines {
        let trimmed = line.trim();
        if !trimmed.contains("error")
            && !trimmed.contains("FAILED")
            && !trimmed.contains("CS")
            && !trimmed.contains("TS")
        {
            continue;
        }

        let code = if let Some(start) = trimmed.find("error[") {
            trimmed[start..]
                .split(']')
                .next()
                .map(|c| c.trim_start_matches("error["))
                .unwrap_or("")
        } else if let Some(idx) = trimmed.find("CS") {
            trimmed[idx..]
                .split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or("")
        } else if let Some(idx) = trimmed.find("TS") {
            trimmed[idx..]
                .split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or("")
        } else {
            ""
        };

        let cluster_id = drain.add(signatures.len(), trimmed);
        let template = if let Some(cluster) = drain.clusters().get(cluster_id) {
            cluster.template_text()
        } else {
            trimmed.to_string()
        };

        // Avoid exact duplicates in the same turn
        if !signatures
            .iter()
            .any(|s: &DiagnosticSignature| s.error_code == code && s.error_template == template)
        {
            signatures.push(DiagnosticSignature {
                error_code: code.to_string(),
                error_template: template,
            });
        }
    }

    signatures
}

/// Matches Drain template with `<*>` wildcards against a concrete diagnostic message.
pub fn template_matches(template: &str, message: &str) -> bool {
    if template.is_empty() {
        return false;
    }
    if !template.contains("<*>") {
        return message.contains(template);
    }
    let parts: Vec<&str> = template
        .split("<*>")
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return true;
    }
    let mut rest = message;
    for part in parts {
        if let Some(idx) = rest.find(part) {
            rest = &rest[idx + part.len()..];
        } else {
            return false;
        }
    }
    true
}

/// Mirror a harvested runbook into the store's canonical `fix_runbooks` table, which the
/// circuit breaker queries via `find_fix_runbooks`. Best effort: the table may not exist
/// on bare connections (unit tests).
fn mirror_to_fix_runbooks(
    conn: &Connection,
    error_template: &str,
    error_code: &str,
    resolution_diff: &str,
    files: &str,
    now_s: i64,
) {
    let language = if error_code.starts_with("CS") {
        "csharp"
    } else if error_code.starts_with("TS") {
        "typescript"
    } else {
        "rust"
    };
    let rec = scout_store::FixRunbookRecord {
        id: format!(
            "{language}:{error_code}:{:016x}",
            xxhash_rust::xxh3::xxh3_64(error_template.as_bytes())
        ),
        language: language.to_string(),
        error_code: error_code.to_string(),
        error_pattern_template: error_template.to_string(),
        fix_description: format!("changed {files}"),
        minimal_ast_diff: resolution_diff.chars().take(2000).collect(),
        success_count: 1,
        last_verified_ms: now_s * 1000,
    };
    let _ = scout_store::migrations::save_fix_runbook(conn, &rec);
}

/// Record an auto-harvested episodic solution runbook when a failing error turns green.
pub fn record_verified_runbook(
    conn: &Connection,
    error_template: &str,
    error_code: &str,
    resolution_diff: &str,
    files_changed: &[String],
) -> Result<i64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let files_str = files_changed.join(", ");

    // Check if an existing runbook for this error code & template exists
    let existing_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM runbooks WHERE error_code = ?1 AND error_template = ?2 LIMIT 1",
            params![error_code, error_template],
            |r| r.get(0),
        )
        .optional()?;

    mirror_to_fix_runbooks(
        conn,
        error_template,
        error_code,
        resolution_diff,
        &files_str,
        now,
    );

    if let Some(id) = existing_id {
        conn.execute(
            "UPDATE runbooks SET success_count = success_count + 1, resolution_diff = ?1 WHERE id = ?2",
            params![resolution_diff, id],
        )?;
        Ok(id)
    } else {
        conn.execute(
            "INSERT INTO runbooks (error_template, error_code, resolution_diff, files_changed, created_at, success_count)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params![error_template, error_code, resolution_diff, files_str, now],
        )?;
        Ok(conn.last_insert_rowid())
    }
}

/// Extract changed files and hunks via git diff
pub fn get_resolution_diff(root: &Path) -> (String, Vec<String>) {
    // 1. Try git diff HEAD
    let diff_out = Command::new("git")
        .args(["diff", "HEAD", "--unified=3"])
        .current_dir(root)
        .stderr(Stdio::null())
        .output();

    if let Ok(out) = diff_out {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            let names_out = Command::new("git")
                .args(["diff", "--name-only", "HEAD"])
                .current_dir(root)
                .stderr(Stdio::null())
                .output();
            let files: Vec<String> = if let Ok(nout) = names_out {
                String::from_utf8_lossy(&nout.stdout)
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            } else {
                Vec::new()
            };
            if !text.trim().is_empty() {
                return (text, files);
            }
        }
    }

    // 2. Try git diff HEAD~1..HEAD (if user committed the fix)
    let commit_diff = Command::new("git")
        .args(["diff", "HEAD~1", "HEAD", "--unified=3"])
        .current_dir(root)
        .stderr(Stdio::null())
        .output();

    if let Ok(out) = commit_diff {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            let names_out = Command::new("git")
                .args(["diff", "--name-only", "HEAD~1", "HEAD"])
                .current_dir(root)
                .stderr(Stdio::null())
                .output();
            let files: Vec<String> = if let Ok(nout) = names_out {
                String::from_utf8_lossy(&nout.stdout)
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            } else {
                Vec::new()
            };
            if !text.trim().is_empty() {
                return (text, files);
            }
        }
    }

    (String::new(), Vec::new())
}

/// Auto-harvests verified runbooks when previously failing diagnostic signatures in this session
/// are resolved (gone) and current turn has exit_code == 0.
pub fn auto_harvest_runbook(
    conn: &Connection,
    root: &Path,
    session_id: &str,
    current_exit_code: i32,
    current_signatures: &[DiagnosticSignature],
) -> Result<Vec<i64>> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let last_turn: usize = conn
        .query_row(
            "SELECT COALESCE(MAX(turn), 0) FROM session_diagnostics WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let current_turn = last_turn + 1;

    // Record current turn's signatures
    {
        let mut insert_stmt = conn.prepare(
            "INSERT INTO session_diagnostics (session_id, turn, error_code, error_template, exit_code, resolved, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
        )?;

        if current_signatures.is_empty() && current_exit_code != 0 {
            insert_stmt.execute(params![
                session_id,
                current_turn as i64,
                "",
                "command failed with non-zero exit code",
                current_exit_code as i64,
                now,
            ])?;
        } else {
            for sig in current_signatures {
                insert_stmt.execute(params![
                    session_id,
                    current_turn as i64,
                    sig.error_code,
                    sig.error_template,
                    current_exit_code as i64,
                    now,
                ])?;
            }
        }
    }

    let mut harvested_ids = Vec::new();

    // If current turn passed with exit_code == 0, check for previously unresolved failures
    if current_exit_code == 0 {
        let mut query_stmt = conn.prepare(
            "SELECT id, error_code, error_template
             FROM session_diagnostics
             WHERE session_id = ?1 AND turn < ?2 AND resolved = 0 AND exit_code != 0",
        )?;

        let unresolved: Vec<(i64, String, String)> = query_stmt
            .query_map(params![session_id, current_turn as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .flatten()
            .collect();

        if !unresolved.is_empty() {
            let (diff_text, files_changed) = get_resolution_diff(root);
            let effective_diff = if diff_text.trim().is_empty() {
                "Verified fix: error signature resolved with exit code 0".to_string()
            } else {
                diff_text
            };
            let effective_files = if files_changed.is_empty() {
                vec!["workspace".to_string()]
            } else {
                files_changed
            };

            for (row_id, err_code, err_template) in unresolved {
                // Check if this signature is gone in current turn
                let still_present = current_signatures.iter().any(|s| {
                    (!err_code.is_empty() && s.error_code == err_code)
                        || s.error_template == err_template
                });

                if !still_present {
                    let rb_id = record_verified_runbook(
                        conn,
                        &err_template,
                        &err_code,
                        &effective_diff,
                        &effective_files,
                    )?;
                    harvested_ids.push(rb_id);
                    conn.execute(
                        "UPDATE session_diagnostics SET resolved = 1 WHERE id = ?1",
                        params![row_id],
                    )?;
                }
            }
        }
    }

    Ok(harvested_ids)
}

/// Query matching runbooks when an error occurs during build or test runs.
pub fn find_matching_runbook(
    conn: &Connection,
    error_code: &str,
    error_message: &str,
) -> Result<Option<Runbook>> {
    let mut stmt = conn.prepare(
        "SELECT id, error_template, error_code, resolution_diff, files_changed, created_at, success_count
         FROM runbooks
         WHERE error_code = ?1 OR ?1 = ''
         ORDER BY success_count DESC, created_at DESC
         LIMIT 5",
    )?;

    let rows = stmt.query_map(params![error_code], |r| {
        Ok(Runbook {
            id: r.get(0)?,
            error_template: r.get(1)?,
            error_code: r.get(2)?,
            resolution_diff: r.get(3)?,
            files_changed: r.get(4)?,
            created_at: r.get(5)?,
            success_count: r.get(6)?,
        })
    })?;

    for r in rows.flatten() {
        let code_match = !error_code.is_empty() && r.error_code == error_code;
        let template_match = !error_message.is_empty()
            && (error_message.contains(&r.error_template)
                || template_matches(&r.error_template, error_message));
        if code_match || template_match {
            return Ok(Some(r));
        }
    }

    Ok(None)
}

/// Format a concise markdown suggestion for brief injection.
pub fn format_runbook_hint(runbook: &Runbook) -> String {
    let mut out = format!(
        "💡 **Historical Fix in This Repo:** Previously resolved `{}` in `{}`:\n",
        runbook.error_code, runbook.files_changed
    );
    let diff_preview = if runbook.resolution_diff.len() > 600 {
        let first_lines: Vec<&str> = runbook.resolution_diff.lines().take(10).collect();
        format!("{}\n... (remaining diff truncated)", first_lines.join("\n"))
    } else {
        runbook.resolution_diff.clone()
    };
    out.push_str("```diff\n");
    out.push_str(&diff_preview);
    out.push_str("\n```\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_record_and_find_runbook() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE runbooks (
                 id              INTEGER PRIMARY KEY AUTOINCREMENT,
                 error_template  TEXT NOT NULL,
                 error_code      TEXT NOT NULL,
                 resolution_diff TEXT NOT NULL,
                 files_changed   TEXT NOT NULL,
                 created_at      INTEGER NOT NULL,
                 success_count   INTEGER NOT NULL DEFAULT 1
             );",
        )
        .unwrap();

        let id = record_verified_runbook(
            &conn,
            "cannot find type `IRouterService`",
            "CS0246",
            "+ using AgentForge.Application.Routing;",
            &["src/Dispatcher.cs".to_string()],
        )
        .unwrap();

        assert!(id > 0);

        let found =
            find_matching_runbook(&conn, "CS0246", "cannot find type `IRouterService`").unwrap();
        assert!(found.is_some());
        let rb = found.unwrap();
        assert_eq!(rb.error_code, "CS0246");
        assert!(rb.files_changed.contains("src/Dispatcher.cs"));
    }

    #[test]
    fn test_template_matches_and_drain_extraction() {
        assert!(template_matches(
            "cannot find value <*> in this scope",
            "error[E0425]: cannot find value `foo` in this scope"
        ));
        assert!(template_matches(
            "GET <*> <*> in <*>",
            "GET /api/v1/orders 200 in 15ms"
        ));
        assert!(!template_matches("mismatched types", "cannot find value"));

        let lines = vec![
            "error[E0425]: cannot find value `bar` in this scope".to_string(),
            "CS0246: The type or namespace name 'Foo' could not be found".to_string(),
        ];
        let sigs = extract_diagnostic_signatures(&lines);
        assert_eq!(sigs.len(), 2);
        assert_eq!(sigs[0].error_code, "E0425");
        assert_eq!(sigs[1].error_code, "CS0246");
    }

    #[test]
    fn test_auto_harvest_runbook_turn_transition() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE runbooks (
                 id              INTEGER PRIMARY KEY AUTOINCREMENT,
                 error_template  TEXT NOT NULL,
                 error_code      TEXT NOT NULL,
                 resolution_diff TEXT NOT NULL,
                 files_changed   TEXT NOT NULL,
                 created_at      INTEGER NOT NULL,
                 success_count   INTEGER NOT NULL DEFAULT 1
             );
             CREATE TABLE session_diagnostics (
                 id              INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id      TEXT NOT NULL,
                 turn            INTEGER NOT NULL,
                 error_code      TEXT NOT NULL,
                 error_template  TEXT NOT NULL,
                 exit_code       INTEGER NOT NULL,
                 resolved        INTEGER NOT NULL DEFAULT 0,
                 created_at      INTEGER NOT NULL
             );",
        )
        .unwrap();

        let dir = tempdir().unwrap();
        let sid = "sess_harvest_test";

        // Turn 1: Failure with E0425
        let sigs_t1 = vec![DiagnosticSignature {
            error_code: "E0425".to_string(),
            error_template: "cannot find value <*> in this scope".to_string(),
        }];
        let harvested_t1 = auto_harvest_runbook(&conn, dir.path(), sid, 101, &sigs_t1).unwrap();
        assert!(
            harvested_t1.is_empty(),
            "Turn 1 failure should not harvest runbooks yet"
        );

        // Turn 2: Success with exit_code == 0, error is gone
        let sigs_t2 = Vec::new();
        let harvested_t2 = auto_harvest_runbook(&conn, dir.path(), sid, 0, &sigs_t2).unwrap();
        assert_eq!(
            harvested_t2.len(),
            1,
            "Turn 2 green should harvest 1 runbook"
        );

        // Turn 3: Query matching runbook for E0425
        let matched =
            find_matching_runbook(&conn, "E0425", "cannot find value `x` in this scope").unwrap();
        assert!(matched.is_some());
        let rb = matched.unwrap();
        assert_eq!(rb.error_code, "E0425");
        assert!(rb.error_template.contains("cannot find value"));
    }
}
