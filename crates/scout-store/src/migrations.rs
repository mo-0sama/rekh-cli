//! Database migrations and query helper functions for Next-Gen SQLite tables.

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub const TARGET_USER_VERSION: i64 = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTurnStateRecord {
    pub session_id: String,
    pub turn_seq: usize,
    pub git_diff_hash: String,
    pub error_signature_hash: String,
    pub top_error_code: Option<String>,
    pub error_count: usize,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixRunbookRecord {
    pub id: String,
    pub language: String,
    pub error_code: String,
    pub error_pattern_template: String,
    pub fix_description: String,
    pub minimal_ast_diff: String,
    pub success_count: usize,
    pub last_verified_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitCochangeEdgeRecord {
    pub file_a: String,
    pub file_b: String,
    pub co_commits: usize,
    pub commits_a: usize,
    pub commits_b: usize,
    pub confidence_a_to_b: f64,
    pub lift: f64,
    pub last_commit_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolyglotBridgeRecord {
    pub route_pattern: String,
    pub http_method: String,
    pub backend_file: String,
    pub backend_line: usize,
    pub backend_dto_symbol: Option<String>,
    pub frontend_file: String,
    pub frontend_line: usize,
    pub frontend_type_symbol: Option<String>,
}

/// Applies all pending migrations up to version 4 idempotently.
pub fn apply_migrations(conn: &Connection) -> Result<()> {
    let current_version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap_or(0);

    if current_version < 4 {
        conn.execute_batch(
            "BEGIN TRANSACTION;

             -- 1. Anti-Thrashing Session State History
             CREATE TABLE IF NOT EXISTS session_turn_states (
                 session_id TEXT NOT NULL,
                 turn_seq INTEGER NOT NULL,
                 git_diff_hash TEXT NOT NULL,
                 error_signature_hash TEXT NOT NULL,
                 top_error_code TEXT,
                 error_count INTEGER NOT NULL DEFAULT 0,
                 created_at_ms INTEGER NOT NULL,
                 PRIMARY KEY (session_id, turn_seq)
             );
             CREATE INDEX IF NOT EXISTS idx_turn_states_session 
                 ON session_turn_states(session_id, turn_seq);

             -- 2. Auto-Harvested Fix Runbooks
             CREATE TABLE IF NOT EXISTS fix_runbooks (
                 id TEXT PRIMARY KEY,
                 language TEXT NOT NULL,
                 error_code TEXT NOT NULL,
                 error_pattern_template TEXT NOT NULL,
                 fix_description TEXT NOT NULL,
                 minimal_ast_diff TEXT NOT NULL,
                 success_count INTEGER NOT NULL DEFAULT 1,
                 last_verified_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_runbooks_error 
                 ON fix_runbooks(language, error_code);

             -- 3. Evolutionary Git Co-Change Coupling Matrix
             CREATE TABLE IF NOT EXISTS git_cochange_edges (
                 file_a TEXT NOT NULL,
                 file_b TEXT NOT NULL,
                 co_commits INTEGER NOT NULL,
                 commits_a INTEGER NOT NULL,
                 commits_b INTEGER NOT NULL,
                 confidence_a_to_b REAL NOT NULL,
                 lift REAL NOT NULL,
                 last_commit_sha TEXT NOT NULL,
                 PRIMARY KEY (file_a, file_b)
             );
             CREATE INDEX IF NOT EXISTS idx_cochange_file_a 
                 ON git_cochange_edges(file_a);

             -- 4. Polyglot Cross-Boundary API Routes & DTO Contracts
             CREATE TABLE IF NOT EXISTS polyglot_bridges (
                 route_pattern TEXT NOT NULL,
                 http_method TEXT NOT NULL,
                 backend_file TEXT NOT NULL,
                 backend_line INTEGER NOT NULL,
                 backend_dto_symbol TEXT,
                 frontend_file TEXT NOT NULL,
                 frontend_line INTEGER NOT NULL,
                 frontend_type_symbol TEXT,
                 PRIMARY KEY (route_pattern, http_method, backend_file, frontend_file)
             );
             CREATE INDEX IF NOT EXISTS idx_polyglot_route 
                 ON polyglot_bridges(route_pattern, http_method);
             CREATE INDEX IF NOT EXISTS idx_polyglot_backend 
                 ON polyglot_bridges(backend_file);
             CREATE INDEX IF NOT EXISTS idx_polyglot_frontend 
                 ON polyglot_bridges(frontend_file);

             PRAGMA user_version = 4;
             COMMIT;",
        )
        .context("Failed executing Next-Gen SQLite migration to v4")?;
    }

    Ok(())
}

// =========================================================================
// 1. Session Turn States Query Helpers (Anti-Thrashing Circuit Breaker)
// =========================================================================

pub fn insert_turn_state(conn: &Connection, state: &SessionTurnStateRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO session_turn_states (
             session_id, turn_seq, git_diff_hash, error_signature_hash, 
             top_error_code, error_count, created_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(session_id, turn_seq) DO UPDATE SET
             git_diff_hash = excluded.git_diff_hash,
             error_signature_hash = excluded.error_signature_hash,
             top_error_code = excluded.top_error_code,
             error_count = excluded.error_count,
             created_at_ms = excluded.created_at_ms",
        params![
            state.session_id,
            state.turn_seq as i64,
            state.git_diff_hash,
            state.error_signature_hash,
            state.top_error_code,
            state.error_count as i64,
            state.created_at_ms,
        ],
    )?;
    Ok(())
}

pub fn get_turn_state(
    conn: &Connection,
    session_id: &str,
    turn_seq: usize,
) -> Result<Option<SessionTurnStateRecord>> {
    let row = conn
        .query_row(
            "SELECT session_id, turn_seq, git_diff_hash, error_signature_hash, 
                    top_error_code, error_count, created_at_ms
             FROM session_turn_states
             WHERE session_id = ?1 AND turn_seq = ?2",
            params![session_id, turn_seq as i64],
            |r| {
                Ok(SessionTurnStateRecord {
                    session_id: r.get(0)?,
                    turn_seq: r.get::<_, i64>(1)? as usize,
                    git_diff_hash: r.get(2)?,
                    error_signature_hash: r.get(3)?,
                    top_error_code: r.get(4)?,
                    error_count: r.get::<_, i64>(5)? as usize,
                    created_at_ms: r.get(6)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub fn list_turn_states(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<SessionTurnStateRecord>> {
    let mut stmt = conn.prepare(
        "SELECT session_id, turn_seq, git_diff_hash, error_signature_hash, 
                top_error_code, error_count, created_at_ms
         FROM session_turn_states
         WHERE session_id = ?1
         ORDER BY turn_seq ASC",
    )?;
    let rows = stmt.query_map(params![session_id], |r| {
        Ok(SessionTurnStateRecord {
            session_id: r.get(0)?,
            turn_seq: r.get::<_, i64>(1)? as usize,
            git_diff_hash: r.get(2)?,
            error_signature_hash: r.get(3)?,
            top_error_code: r.get(4)?,
            error_count: r.get::<_, i64>(5)? as usize,
            created_at_ms: r.get(6)?,
        })
    })?;
    let mut result = Vec::new();
    for r in rows {
        result.push(r?);
    }
    Ok(result)
}

/// Checks if current turn state oscillates back to any historical turn t' < current_turn - 1.
/// Returns Some(t') if oscillation loop is detected.
pub fn check_state_oscillation(
    conn: &Connection,
    session_id: &str,
    current_turn: usize,
    git_diff_hash: &str,
    error_signature_hash: &str,
) -> Result<Option<usize>> {
    if current_turn <= 1 {
        return Ok(None);
    }
    let prior_turn_threshold = current_turn - 1;
    let matched_turn: Option<i64> = conn
        .query_row(
            "SELECT turn_seq FROM session_turn_states
             WHERE session_id = ?1 
               AND turn_seq < ?2
               AND git_diff_hash = ?3
               AND error_signature_hash = ?4
             ORDER BY turn_seq DESC LIMIT 1",
            params![
                session_id,
                prior_turn_threshold as i64,
                git_diff_hash,
                error_signature_hash
            ],
            |r| r.get(0),
        )
        .optional()?;
    Ok(matched_turn.map(|t| t as usize))
}

/// Checks if top_error_code is non-empty and identical across `consecutive_turns` consecutive turns.
/// Returns Some(error_code) if stagnation is detected.
pub fn check_error_stagnation(
    conn: &Connection,
    session_id: &str,
    current_turn: usize,
    consecutive_turns: usize,
) -> Result<Option<String>> {
    if current_turn < consecutive_turns {
        return Ok(None);
    }
    let mut stmt = conn.prepare(
        "SELECT top_error_code FROM session_turn_states
         WHERE session_id = ?1 AND turn_seq <= ?2
         ORDER BY turn_seq DESC LIMIT ?3",
    )?;
    let rows = stmt.query_map(
        params![session_id, current_turn as i64, consecutive_turns as i64],
        |r| r.get::<_, Option<String>>(0),
    )?;

    let mut codes: Vec<String> = Vec::new();
    for r in rows {
        match r? {
            Some(c) if !c.trim().is_empty() => codes.push(c),
            _ => return Ok(None),
        }
    }
    if codes.len() == consecutive_turns && codes.windows(2).all(|w| w[0] == w[1]) {
        Ok(codes.into_iter().next())
    } else {
        Ok(None)
    }
}

// =========================================================================
// 2. Fix Runbooks Query Helpers
// =========================================================================

pub fn save_fix_runbook(conn: &Connection, runbook: &FixRunbookRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO fix_runbooks (
             id, language, error_code, error_pattern_template, 
             fix_description, minimal_ast_diff, success_count, last_verified_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET
             fix_description = excluded.fix_description,
             minimal_ast_diff = excluded.minimal_ast_diff,
             success_count = fix_runbooks.success_count + 1,
             last_verified_ms = excluded.last_verified_ms",
        params![
            runbook.id,
            runbook.language,
            runbook.error_code,
            runbook.error_pattern_template,
            runbook.fix_description,
            runbook.minimal_ast_diff,
            runbook.success_count as i64,
            runbook.last_verified_ms,
        ],
    )?;
    Ok(())
}

pub fn find_fix_runbooks(
    conn: &Connection,
    language: &str,
    error_code: &str,
) -> Result<Vec<FixRunbookRecord>> {
    let mut stmt = conn.prepare(
        "SELECT id, language, error_code, error_pattern_template, 
                fix_description, minimal_ast_diff, success_count, last_verified_ms
         FROM fix_runbooks
         WHERE language = ?1 AND error_code = ?2
         ORDER BY success_count DESC, last_verified_ms DESC",
    )?;
    let rows = stmt.query_map(params![language, error_code], |r| {
        Ok(FixRunbookRecord {
            id: r.get(0)?,
            language: r.get(1)?,
            error_code: r.get(2)?,
            error_pattern_template: r.get(3)?,
            fix_description: r.get(4)?,
            minimal_ast_diff: r.get(5)?,
            success_count: r.get::<_, i64>(6)? as usize,
            last_verified_ms: r.get(7)?,
        })
    })?;
    let mut result = Vec::new();
    for r in rows {
        result.push(r?);
    }
    Ok(result)
}

pub fn find_fix_runbook_by_template(
    conn: &Connection,
    language: &str,
    error_code: &str,
    error_pattern_template: &str,
) -> Result<Option<FixRunbookRecord>> {
    let row = conn
        .query_row(
            "SELECT id, language, error_code, error_pattern_template, 
                    fix_description, minimal_ast_diff, success_count, last_verified_ms
             FROM fix_runbooks
             WHERE language = ?1 AND error_code = ?2 AND error_pattern_template = ?3
             LIMIT 1",
            params![language, error_code, error_pattern_template],
            |r| {
                Ok(FixRunbookRecord {
                    id: r.get(0)?,
                    language: r.get(1)?,
                    error_code: r.get(2)?,
                    error_pattern_template: r.get(3)?,
                    fix_description: r.get(4)?,
                    minimal_ast_diff: r.get(5)?,
                    success_count: r.get::<_, i64>(6)? as usize,
                    last_verified_ms: r.get(7)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

// =========================================================================
// 3. Git Co-Change Edges Query Helpers
// =========================================================================

pub fn save_git_cochange_edges(
    conn: &mut Connection,
    edges: &[GitCochangeEdgeRecord],
) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO git_cochange_edges (
                 file_a, file_b, co_commits, commits_a, commits_b, 
                 confidence_a_to_b, lift, last_commit_sha
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(file_a, file_b) DO UPDATE SET
                 co_commits = excluded.co_commits,
                 commits_a = excluded.commits_a,
                 commits_b = excluded.commits_b,
                 confidence_a_to_b = excluded.confidence_a_to_b,
                 lift = excluded.lift,
                 last_commit_sha = excluded.last_commit_sha",
        )?;
        for e in edges {
            stmt.execute(params![
                e.file_a,
                e.file_b,
                e.co_commits as i64,
                e.commits_a as i64,
                e.commits_b as i64,
                e.confidence_a_to_b,
                e.lift,
                e.last_commit_sha,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn query_cochange_edges(
    conn: &Connection,
    file_a: &str,
    min_confidence: f64,
) -> Result<Vec<GitCochangeEdgeRecord>> {
    let mut stmt = conn.prepare(
        "SELECT file_a, file_b, co_commits, commits_a, commits_b, 
                confidence_a_to_b, lift, last_commit_sha
         FROM git_cochange_edges
         WHERE file_a = ?1 AND confidence_a_to_b >= ?2
         ORDER BY confidence_a_to_b DESC, co_commits DESC",
    )?;
    let rows = stmt.query_map(params![file_a, min_confidence], |r| {
        Ok(GitCochangeEdgeRecord {
            file_a: r.get(0)?,
            file_b: r.get(1)?,
            co_commits: r.get::<_, i64>(2)? as usize,
            commits_a: r.get::<_, i64>(3)? as usize,
            commits_b: r.get::<_, i64>(4)? as usize,
            confidence_a_to_b: r.get(5)?,
            lift: r.get(6)?,
            last_commit_sha: r.get(7)?,
        })
    })?;
    let mut result = Vec::new();
    for r in rows {
        result.push(r?);
    }
    Ok(result)
}

// =========================================================================
// 4. Polyglot Bridges Query Helpers
// =========================================================================

pub fn save_polyglot_bridges(
    conn: &mut Connection,
    bridges: &[PolyglotBridgeRecord],
) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO polyglot_bridges (
                 route_pattern, http_method, backend_file, backend_line, 
                 backend_dto_symbol, frontend_file, frontend_line, frontend_type_symbol
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(route_pattern, http_method, backend_file, frontend_file) DO UPDATE SET
                 backend_line = excluded.backend_line,
                 backend_dto_symbol = excluded.backend_dto_symbol,
                 frontend_line = excluded.frontend_line,
                 frontend_type_symbol = excluded.frontend_type_symbol",
        )?;
        for b in bridges {
            stmt.execute(params![
                b.route_pattern,
                b.http_method,
                b.backend_file,
                b.backend_line as i64,
                b.backend_dto_symbol,
                b.frontend_file,
                b.frontend_line as i64,
                b.frontend_type_symbol,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn find_bridges_by_route(
    conn: &Connection,
    route_pattern: &str,
    http_method: &str,
) -> Result<Vec<PolyglotBridgeRecord>> {
    let mut stmt = conn.prepare(
        "SELECT route_pattern, http_method, backend_file, backend_line, 
                backend_dto_symbol, frontend_file, frontend_line, frontend_type_symbol
         FROM polyglot_bridges
         WHERE route_pattern = ?1 AND (http_method = ?2 OR ?2 = '')
         ORDER BY backend_file, frontend_file",
    )?;
    let rows = stmt.query_map(params![route_pattern, http_method], |r| {
        Ok(PolyglotBridgeRecord {
            route_pattern: r.get(0)?,
            http_method: r.get(1)?,
            backend_file: r.get(2)?,
            backend_line: r.get::<_, i64>(3)? as usize,
            backend_dto_symbol: r.get(4)?,
            frontend_file: r.get(5)?,
            frontend_line: r.get::<_, i64>(6)? as usize,
            frontend_type_symbol: r.get(7)?,
        })
    })?;
    let mut result = Vec::new();
    for r in rows {
        result.push(r?);
    }
    Ok(result)
}

pub fn find_bridges_by_file(
    conn: &Connection,
    file_path: &str,
) -> Result<Vec<PolyglotBridgeRecord>> {
    let mut stmt = conn.prepare(
        "SELECT route_pattern, http_method, backend_file, backend_line, 
                backend_dto_symbol, frontend_file, frontend_line, frontend_type_symbol
         FROM polyglot_bridges
         WHERE backend_file = ?1 OR frontend_file = ?1
         ORDER BY route_pattern, http_method",
    )?;
    let rows = stmt.query_map(params![file_path], |r| {
        Ok(PolyglotBridgeRecord {
            route_pattern: r.get(0)?,
            http_method: r.get(1)?,
            backend_file: r.get(2)?,
            backend_line: r.get::<_, i64>(3)? as usize,
            backend_dto_symbol: r.get(4)?,
            frontend_file: r.get(5)?,
            frontend_line: r.get::<_, i64>(6)? as usize,
            frontend_type_symbol: r.get(7)?,
        })
    })?;
    let mut result = Vec::new();
    for r in rows {
        result.push(r?);
    }
    Ok(result)
}
