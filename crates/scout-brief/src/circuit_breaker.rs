use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
use xxhash_rust::xxh3::xxh3_64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopAlert {
    pub detected: bool,
    pub matching_turn: Option<usize>,
    pub current_turn: usize,
    pub repeating_diagnostic: Option<String>,
    pub suggested_pivot: Option<String>,
    pub warning_markdown: Option<String>,
    /// Verified fixes from `fix_runbooks` matching the repeating diagnostic code.
    #[serde(default)]
    pub known_fixes: Vec<String>,
    /// Multiplier for the Type-Shape/Slice budget: 1.5 (+50%) while a loop is active.
    #[serde(default = "default_boost")]
    pub budget_boost: f64,
}

fn default_boost() -> f64 {
    1.0
}

/// Budget multiplier applied to Type-Shape/Slice sections while the breaker is tripped.
pub const LOOP_BUDGET_BOOST: f64 = 1.5;

/// Pull `(language, code)` from the first diagnostic mentioning a rustc/C#/TS error code.
pub fn extract_error_code(diags: &[String]) -> Option<(&'static str, String)> {
    for d in diags {
        if let Some(i) = d.find("error[") {
            if let Some(code) = d[i + 6..].split(']').next() {
                return Some(("rust", code.to_string()));
            }
        }
        for (prefix, lang) in [("CS", "csharp"), ("TS", "typescript")] {
            for w in d.split(|c: char| !c.is_ascii_alphanumeric()) {
                if w.len() >= 5
                    && w.starts_with(prefix)
                    && w[2..].chars().all(|c| c.is_ascii_digit())
                {
                    return Some((lang, w.to_string()));
                }
            }
        }
    }
    None
}

/// Compute a deterministic Workspace State Fingerprint:
/// StateHash = hash(NormalizedGitDiff) ^ hash(SortedDiagnosticCodes)
pub fn compute_state_hash(root: &Path, diagnostic_codes: &[String]) -> (String, String) {
    let diff_text = get_normalized_git_diff(root);
    let mut sorted_codes = diagnostic_codes.to_vec();
    sorted_codes.sort();
    let codes_str = sorted_codes.join(",");

    let diff_hash = xxh3_64(diff_text.as_bytes());
    let codes_hash = xxh3_64(codes_str.as_bytes());
    let combined_hash = diff_hash ^ codes_hash;

    (format!("{combined_hash:016x}"), codes_str)
}

fn get_normalized_git_diff(root: &Path) -> String {
    let out = Command::new("git")
        .args(["diff", "HEAD", "--no-color", "--unified=1"])
        .current_dir(root)
        .stderr(Stdio::null())
        .output();

    let Ok(out) = out else { return String::new() };
    if !out.status.success() {
        return String::new();
    }

    let text = String::from_utf8_lossy(&out.stdout);
    // Normalize out line numbers in @@ hunks
    let mut normalized = String::new();
    for line in text.lines() {
        if line.starts_with("@@") {
            normalized.push_str("@@ HUNK @@\n");
        } else if !line.starts_with("index ") {
            normalized.push_str(line);
            normalized.push('\n');
        }
    }
    normalized
}

pub fn get_diff_summary(root: &Path) -> String {
    let out = Command::new("git")
        .args(["diff", "HEAD", "--stat", "--no-color"])
        .current_dir(root)
        .stderr(Stdio::null())
        .output();

    let Ok(out) = out else {
        return "no git diff".to_string();
    };
    if !out.status.success() {
        return "no git diff".to_string();
    }

    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return "clean (no changes)".to_string();
    }

    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();

    if lines.is_empty() {
        "clean (no changes)".to_string()
    } else if lines.len() == 1 {
        lines[0].to_string()
    } else {
        format!("{} ({})", lines[0], lines.last().unwrap_or(&""))
    }
}

fn is_valid_ident(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut chars = s.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_alphabetic() && first != '_' {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_common_keyword_or_diag_word(w: &str) -> bool {
    // Check if error code like E0308, CS0246, TS2304
    if (w.starts_with('E') && w.len() >= 4 && w[1..].chars().all(|c| c.is_ascii_digit()))
        || (w.starts_with("CS") && w.len() >= 5 && w[2..].chars().all(|c| c.is_ascii_digit()))
        || (w.starts_with("TS") && w.len() >= 5 && w[2..].chars().all(|c| c.is_ascii_digit()))
    {
        return true;
    }

    matches!(
        w,
        "mut"
            | "self"
            | "Self"
            | "crate"
            | "super"
            | "fn"
            | "let"
            | "if"
            | "else"
            | "for"
            | "while"
            | "loop"
            | "match"
            | "return"
            | "impl"
            | "trait"
            | "struct"
            | "enum"
            | "type"
            | "const"
            | "static"
            | "pub"
            | "use"
            | "mod"
            | "as"
            | "true"
            | "false"
            | "Error"
            | "Warning"
            | "Note"
            | "Help"
            | "Cargo"
            | "Rustc"
            | "TypeScript"
            | "Expected"
            | "Found"
            | "Type"
            | "Cannot"
            | "Could"
            | "Line"
            | "Check"
            | "Run"
            | "Build"
    )
}

/// Extract explicit backticked or quoted symbol from diagnostic
pub fn extract_quoted_symbol(diag: &str) -> Option<String> {
    // 1. Rust backticks: `MyStruct` or `foo_bar`
    let mut start_idx = 0;
    while let Some(open) = diag[start_idx..].find('`') {
        let actual_open = start_idx + open;
        if let Some(close) = diag[actual_open + 1..].find('`') {
            let actual_close = actual_open + 1 + close;
            let candidate = &diag[actual_open + 1..actual_close];
            let clean = candidate.trim_start_matches('&').trim_start_matches('*');
            let clean = clean.split('<').next().unwrap_or(clean);
            let sym = clean.rsplit("::").next().unwrap_or(clean).trim();
            if is_valid_ident(sym) && sym.len() > 1 && !is_common_keyword_or_diag_word(sym) {
                return Some(sym.to_string());
            }
            start_idx = actual_close + 1;
        } else {
            break;
        }
    }

    // 2. Single quotes: 'MyClass' or 'propertyName'
    start_idx = 0;
    while let Some(open) = diag[start_idx..].find('\'') {
        let actual_open = start_idx + open;
        if let Some(close) = diag[actual_open + 1..].find('\'') {
            let actual_close = actual_open + 1 + close;
            let candidate = &diag[actual_open + 1..actual_close];
            let clean = candidate.split('<').next().unwrap_or(candidate);
            let sym = clean.split('.').next_back().unwrap_or(clean).trim();
            if is_valid_ident(sym) && sym.len() > 1 && !is_common_keyword_or_diag_word(sym) {
                return Some(sym.to_string());
            }
            start_idx = actual_close + 1;
        } else {
            break;
        }
    }
    None
}

/// Deterministically extract the primary symbol from a compiler diagnostic message.
pub fn extract_symbol_from_diagnostic(diag: &str) -> Option<String> {
    if let Some(sym) = extract_quoted_symbol(diag) {
        return Some(sym);
    }

    // 3. PascalCase token in diagnostic string
    for word in diag.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.len() >= 2
            && word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && !is_common_keyword_or_diag_word(word)
            && is_valid_ident(word)
        {
            return Some(word.to_string());
        }
    }

    None
}

/// Deterministically resolve a pivot handle for the symbol.
pub fn resolve_suggested_pivot(conn: &Connection, sym: &str) -> String {
    let sym_info: Option<(String, String)> = conn
        .query_row(
            "SELECT path, kind FROM symbols
             WHERE name = ?1
             ORDER BY (kind IN ('struct', 'enum', 'interface', 'class', 'type')) DESC, (path NOT LIKE '%test%') DESC, line_start ASC
             LIMIT 1",
            params![sym],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();

    if let Some((path, kind)) = sym_info {
        if matches!(
            kind.as_str(),
            "struct" | "enum" | "interface" | "class" | "type"
        ) {
            format!("[expand: shape:{sym}] ({kind} in `{path}`)")
        } else {
            format!("[expand: def:{sym}] ({kind} in `{path}`)")
        }
    } else {
        format!("[expand: shape:{sym}]")
    }
}

struct SessionHistoryEntry {
    turn: usize,
    state_hash: String,
    diff_summary: String,
    diag_codes: String,
    diag_count: usize,
    action: String,
}

pub fn record_and_check_loop_internal(
    conn: &Connection,
    session_id: &str,
    state_hash: &str,
    diff_hash: &str,
    diff_summary: &str,
    diagnostic_codes: &[String],
    action: &str,
) -> rusqlite::Result<LoopAlert> {
    let _ = conn.execute(
        "CREATE TABLE IF NOT EXISTS session_states (
             id           INTEGER PRIMARY KEY AUTOINCREMENT,
             session_id   TEXT NOT NULL,
             turn         INTEGER NOT NULL,
             state_hash   TEXT NOT NULL,
             diff_hash    TEXT NOT NULL,
             diff_summary TEXT NOT NULL DEFAULT '',
             diag_codes   TEXT NOT NULL,
             diag_count   INTEGER NOT NULL DEFAULT 0,
             action       TEXT NOT NULL,
             created_at   INTEGER NOT NULL
         )",
        [],
    );
    let _ = conn.execute(
        "ALTER TABLE session_states ADD COLUMN diff_summary TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute(
        "ALTER TABLE session_states ADD COLUMN diag_count INTEGER NOT NULL DEFAULT 0",
        [],
    );

    let mut sorted_codes = diagnostic_codes.to_vec();
    sorted_codes.sort();
    let diag_codes = sorted_codes.join(",");
    let current_diag_count = diagnostic_codes.len();

    // Get current turn number for this session
    let last_turn: usize = conn
        .query_row(
            "SELECT COALESCE(MAX(turn), 0) FROM session_states WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let current_turn = last_turn + 1;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    // Query recent history for cycle detection
    let mut stmt = conn.prepare(
        "SELECT turn, state_hash, diff_summary, diag_codes, diag_count, action
         FROM session_states
         WHERE session_id = ?1
         ORDER BY turn DESC
         LIMIT 10",
    )?;

    let history: Vec<SessionHistoryEntry> = stmt
        .query_map(params![session_id], |r| {
            Ok(SessionHistoryEntry {
                turn: r.get(0)?,
                state_hash: r.get(1)?,
                diff_summary: r.get(2).unwrap_or_default(),
                diag_codes: r.get(3)?,
                diag_count: r.get(4).unwrap_or(0),
                action: r.get(5)?,
            })
        })?
        .flatten()
        .collect();

    // 1. Check for identical state hash (oscillating loop: Turn t matches Turn t-k)
    let mut matching_turn: Option<usize> = None;
    let mut reverted_action: Option<String> = None;

    for (i, row) in history.iter().enumerate() {
        if row.state_hash == state_hash {
            matching_turn = Some(row.turn);
            if i > 0 {
                let attempted = &history[i - 1];
                reverted_action = Some(format!(
                    "Turn {}: \"{}\" ({})",
                    attempted.turn, attempted.action, attempted.diff_summary
                ));
            } else {
                reverted_action = Some(format!(
                    "Turn {}: \"{}\" ({})",
                    row.turn, row.action, row.diff_summary
                ));
            }
            break;
        }
    }

    // 2. Check for diagnostic stagnation: 3 consecutive turns with identical diagnostics without count shrinking
    let mut repeating_diagnostic: Option<String> = None;
    if !diag_codes.is_empty() && history.len() >= 2 {
        let prev1 = &history[0];
        let prev2 = &history[1];

        if prev1.diag_codes == diag_codes && prev2.diag_codes == diag_codes {
            // Count shrank if current < prev1 and prev1 <= prev2
            let count_shrank = current_diag_count < prev1.diag_count;
            if !count_shrank {
                repeating_diagnostic = Some(diag_codes.clone());
            }
        }
    }

    let detected = matching_turn.is_some() || repeating_diagnostic.is_some();

    // 3. Resolve suggested pivot from repeating diagnostic or current diagnostics
    let suggested_pivot = if detected {
        let mut pivot_sym = None;
        // Priority 1: quoted/backticked symbols in current diagnostics
        for diag in diagnostic_codes {
            if let Some(s) = extract_quoted_symbol(diag) {
                pivot_sym = Some(s);
                break;
            }
        }
        // Priority 2: any extracted symbol in current diagnostics
        if pivot_sym.is_none() {
            for diag in diagnostic_codes {
                if let Some(s) = extract_symbol_from_diagnostic(diag) {
                    pivot_sym = Some(s);
                    break;
                }
            }
        }
        // Priority 3: quoted/backticked in history
        if pivot_sym.is_none() {
            for h in &history {
                for code in h.diag_codes.split(',') {
                    if let Some(s) = extract_quoted_symbol(code) {
                        pivot_sym = Some(s);
                        break;
                    }
                }
                if pivot_sym.is_some() {
                    break;
                }
            }
        }
        // Priority 4: any symbol in history
        if pivot_sym.is_none() {
            for h in &history {
                for code in h.diag_codes.split(',') {
                    if let Some(s) = extract_symbol_from_diagnostic(code) {
                        pivot_sym = Some(s);
                        break;
                    }
                }
                if pivot_sym.is_some() {
                    break;
                }
            }
        }
        pivot_sym.map(|s| resolve_suggested_pivot(conn, &s))
    } else {
        None
    };

    let known_fixes: Vec<String> = if detected {
        extract_error_code(diagnostic_codes)
            .and_then(|(lang, code)| {
                scout_store::migrations::find_fix_runbooks(conn, lang, &code).ok()
            })
            .unwrap_or_default()
            .into_iter()
            .take(2)
            .map(|r| {
                format!(
                    "{} (verified {}x for {})",
                    r.fix_description, r.success_count, r.error_code
                )
            })
            .collect()
    } else {
        Vec::new()
    };

    let warning_markdown = if detected {
        let mut msg = format!("## ⚠️ AGENT LOOP DETECTED (Turn {current_turn})\n");
        if let Some(match_t) = matching_turn {
            msg.push_str(&format!(
                "- Current workspace state is byte-for-byte identical to **Turn {match_t}**.\n"
            ));
            if let Some(reverted) = &reverted_action {
                msg.push_str(&format!(
                    "- Action previously attempted: `{reverted}`.\n\
                     - Reverted back by recent action: `{action}`.\n"
                ));
            } else {
                msg.push_str(&format!(
                    "- Your recent action `{action}` reverted back to Turn {match_t}.\n"
                ));
            }
        }
        if let Some(codes) = &repeating_diagnostic {
            msg.push_str(&format!(
                "- Diagnostic signature `{codes}` has repeated for 3 consecutive turns without shrinking.\n"
            ));
        }
        for fix in &known_fixes {
            msg.push_str(&format!("- **Known fix:** {fix}\n"));
        }
        if let Some(pivot) = &suggested_pivot {
            msg.push_str(&format!(
                "- **Suggested Pivot:** Stop repeating local edits. Inspect type definition or contract: `{pivot}`\n"
            ));
        } else {
            msg.push_str("- **Suggested Pivot:** Stop making incremental line tweaks to the current function. Inspect related type definitions or check upstream callers using `rekh impact`.\n");
        }
        Some(msg)
    } else {
        None
    };

    // Record current state in database
    conn.execute(
        "INSERT INTO session_states (session_id, turn, state_hash, diff_hash, diff_summary, diag_codes, diag_count, action, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            session_id,
            current_turn as i64,
            state_hash,
            diff_hash,
            diff_summary,
            diag_codes,
            current_diag_count as i64,
            action,
            now
        ],
    )?;

    Ok(LoopAlert {
        detected,
        matching_turn,
        current_turn,
        repeating_diagnostic,
        suggested_pivot,
        warning_markdown,
        known_fixes,
        budget_boost: if detected { LOOP_BUDGET_BOOST } else { 1.0 },
    })
}

/// Record current turn state in session_states and check for oscillating loops or stuck states.
pub fn record_and_check_loop(
    conn: &Connection,
    session_id: &str,
    root: &Path,
    diagnostic_codes: &[String],
    action: &str,
) -> rusqlite::Result<LoopAlert> {
    let (state_hash, _) = compute_state_hash(root, diagnostic_codes);
    let diff_summary = get_diff_summary(root);
    record_and_check_loop_internal(
        conn,
        session_id,
        &state_hash,
        &state_hash,
        &diff_summary,
        diagnostic_codes,
        action,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_symbol_from_diagnostic() {
        assert_eq!(
            extract_symbol_from_diagnostic(
                "error[E0425]: cannot find value `UserSession` in this scope"
            ),
            Some("UserSession".to_string())
        );
        assert_eq!(
            extract_symbol_from_diagnostic(
                "error[E0599]: no method named `process` found for struct `TaskRunner`"
            ),
            Some("process".to_string())
        );
        assert_eq!(
            extract_symbol_from_diagnostic(
                "CS0246: The type or namespace name 'BudgetPlan' could not be found"
            ),
            Some("BudgetPlan".to_string())
        );
        assert_eq!(
            extract_symbol_from_diagnostic("TS2304: Cannot find name 'ConfigData'"),
            Some("ConfigData".to_string())
        );
    }

    #[test]
    fn test_circuit_breaker_oscillation_a_b_a() {
        let conn = Connection::open_in_memory().unwrap();
        let sid = "session-test-oscillation";
        let diags = vec!["error[E0425]: cannot find value `UserConfig` in this scope".to_string()];

        // Turn 1: State A
        let alert1 = record_and_check_loop_internal(
            &conn,
            sid,
            "HASH_STATE_A",
            "HASH_DIFF_A",
            "edit foo.rs (+3 -1)",
            &diags,
            "initial edit in foo.rs",
        )
        .unwrap();
        assert!(!alert1.detected);
        assert_eq!(alert1.current_turn, 1);

        // Turn 2: State B
        let alert2 = record_and_check_loop_internal(
            &conn,
            sid,
            "HASH_STATE_B",
            "HASH_DIFF_B",
            "edit bar.rs (+10 -2)",
            &diags,
            "attempt alternative fix in bar.rs",
        )
        .unwrap();
        assert!(!alert2.detected);
        assert_eq!(alert2.current_turn, 2);

        // Turn 3: State A again (oscillation loop A -> B -> A!)
        let alert3 = record_and_check_loop_internal(
            &conn,
            sid,
            "HASH_STATE_A",
            "HASH_DIFF_A",
            "revert bar.rs (+2 -10)",
            &diags,
            "reverted bar.rs back to foo",
        )
        .unwrap();

        assert!(alert3.detected, "Loop must be detected on A -> B -> A");
        assert_eq!(alert3.matching_turn, Some(1));
        assert_eq!(alert3.current_turn, 3);
        assert!(alert3.suggested_pivot.is_some());
        let pivot = alert3.suggested_pivot.unwrap();
        assert!(pivot.contains("UserConfig"));

        let warn = alert3.warning_markdown.expect("Warning markdown required");
        assert!(warn.contains("Turn 1"));
        assert!(warn.contains("attempt alternative fix in bar.rs"));
        assert!(warn.contains("reverted bar.rs back to foo"));
        assert!(warn.contains("Suggested Pivot"));
    }

    #[test]
    fn test_circuit_breaker_stuck_diagnostic_stagnation() {
        let conn = Connection::open_in_memory().unwrap();
        let sid = "session-test-stagnation";
        let diags = vec![
            "E0308: mismatched types".to_string(),
            "E0425: cannot find value `DataHandler`".to_string(),
        ];

        // Turn 1
        let a1 =
            record_and_check_loop_internal(&conn, sid, "HASH_1", "DIFF_1", "diff1", &diags, "act1")
                .unwrap();
        assert!(!a1.detected);

        // Turn 2
        let a2 =
            record_and_check_loop_internal(&conn, sid, "HASH_2", "DIFF_2", "diff2", &diags, "act2")
                .unwrap();
        assert!(!a2.detected);

        // Turn 3: 3 consecutive turns with same diagnostics and count not shrinking (2 -> 2 -> 2)
        let a3 =
            record_and_check_loop_internal(&conn, sid, "HASH_3", "DIFF_3", "diff3", &diags, "act3")
                .unwrap();
        assert!(
            a3.detected,
            "Stagnant diagnostics must trigger circuit breaker on 3rd turn"
        );
        assert!(a3.repeating_diagnostic.is_some());
        assert!(a3.suggested_pivot.is_some());
        let pivot = a3.suggested_pivot.unwrap();
        assert!(pivot.contains("DataHandler"));

        let warn = a3.warning_markdown.unwrap();
        assert!(warn.contains("3 consecutive turns without shrinking"));
    }

    #[test]
    fn test_circuit_breaker_shrinking_diagnostics_does_not_trip() {
        let conn = Connection::open_in_memory().unwrap();
        let sid = "session-test-progress";

        let diags1 = vec![
            "E0308".to_string(),
            "E0425".to_string(),
            "E0599".to_string(),
        ];
        let diags2 = vec!["E0308".to_string(), "E0425".to_string()];
        let diags3 = vec!["E0308".to_string()];

        let a1 =
            record_and_check_loop_internal(&conn, sid, "H1", "D1", "d1", &diags1, "act1").unwrap();
        assert!(!a1.detected);

        let a2 =
            record_and_check_loop_internal(&conn, sid, "H2", "D2", "d2", &diags2, "act2").unwrap();
        assert!(!a2.detected);

        // Turn 3: count shrank from 3 -> 2 -> 1, so developer is making progress
        let a3 =
            record_and_check_loop_internal(&conn, sid, "H3", "D3", "d3", &diags3, "act3").unwrap();
        assert!(
            !a3.detected,
            "Shrinking diagnostics must NOT trigger loop detector"
        );
    }

    #[test]
    fn test_circuit_breaker_symbol_table_resolution() {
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
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/auth/session.rs', 'AuthSession', 'struct', 10, 25, 'pub struct AuthSession')",
            [],
        )
        .unwrap();

        let pivot = resolve_suggested_pivot(&conn, "AuthSession");
        assert_eq!(
            pivot,
            "[expand: shape:AuthSession] (struct in `src/auth/session.rs`)"
        );
    }
}
