//! The per-workspace `.rekh/` store.
//!
//! - **Blobs**: full, unreduced content (raw command output, whole files, pages), zstd
//!   compressed and addressed by content hash. The short hash is the *expand handle*
//!   (`h:…`) a Brief cites so an LLM can pull detail only when it needs it.
//! - **Cache**: results keyed by a fingerprint of their inputs, so repeating work costs nothing.

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use xxhash_rust::xxh3::xxh3_64;

pub mod migrations;
pub mod snapshot;

pub use migrations::{
    apply_migrations, FixRunbookRecord, GitCochangeEdgeRecord, PolyglotBridgeRecord,
    SessionHandoffRecord, SessionTurnStateRecord, TARGET_USER_VERSION,
};
pub use snapshot::{SnapshotMode, WorkspaceRollbackGuard, DEFAULT_DISK_SPILL_THRESHOLD};

pub const DIR: &str = rekh_core::paths::STATE_DIR;

/// Resolves the state directory (`.rekh`, legacy `.rekh`) for a given workspace root.
/// If `REKH_STORE` is set in the environment, returns that path directly.
/// If `REKH_HOME` is set, uses `<REKH_HOME>/.rekh` (or REKH_HOME if already ending in `.rekh`).
/// If `workspace_root` is a git worktree (`git-common-dir` != `git-dir`), resolves to `<common-dir>/../.rekh`.
/// Otherwise defaults to `<workspace_root>/.rekh`.
pub fn resolve_store_dir(workspace_root: &Path) -> PathBuf {
    if let Ok(store) = rekh_core::paths::env_var("REKH_STORE") {
        if !store.trim().is_empty() {
            return PathBuf::from(store);
        }
    }
    if let Ok(home) = rekh_core::paths::env_var("REKH_HOME") {
        if !home.trim().is_empty() {
            let p = PathBuf::from(home);
            let legacy = rekh_core::paths::LEGACY_STATE_DIR;
            return if p.ends_with(DIR) || p.ends_with(legacy) {
                p
            } else {
                rekh_core::paths::state_dir(&p)
            };
        }
    }

    if let Some(main_root) = find_git_worktree_main_root(workspace_root) {
        return rekh_core::paths::state_dir(&main_root);
    }

    rekh_core::paths::state_dir(workspace_root)
}

/// Identifies if `workspace_root` is a git worktree and returns the main repo root path if so.
pub fn find_git_worktree_main_root(workspace_root: &Path) -> Option<PathBuf> {
    let git_path = workspace_root.join(".git");
    // If .git is a directory, this is the main repository root, NOT a linked worktree.
    // In linked worktrees, .git is a file containing "gitdir: ...".
    if git_path.is_dir() || !git_path.exists() {
        return None;
    }

    let git_dir_out = std::process::Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(workspace_root)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let git_common_out = std::process::Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(workspace_root)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;

    if !git_dir_out.status.success() || !git_common_out.status.success() {
        return None;
    }

    let git_dir = String::from_utf8_lossy(&git_dir_out.stdout)
        .trim()
        .to_string();
    let common_dir = String::from_utf8_lossy(&git_common_out.stdout)
        .trim()
        .to_string();

    if git_dir != common_dir && !common_dir.is_empty() {
        let common_path = Path::new(&common_dir);
        let full_common = if common_path.is_absolute() {
            common_path.to_path_buf()
        } else {
            workspace_root.join(common_path)
        };
        let canon = full_common.canonicalize().unwrap_or(full_common);
        if let Some(parent) = canon.parent() {
            return Some(parent.to_path_buf());
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct BlobMeta {
    pub handle: String,
    pub kind: String,
    pub label: String,
    pub size: usize,
}

pub struct Store {
    conn: Connection,
    dir: PathBuf,
}

impl Store {
    pub fn open(workspace_root: &Path) -> Result<Self> {
        let dir = resolve_store_dir(workspace_root);
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            fs::write(&ignore, "*\n")?;
        }

        let conn = Connection::open(dir.join("rekh.db"))?;
        // Parallel commands each hold a connection; writers wait their turn instead of failing.
        conn.busy_timeout(Duration::from_secs(10))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");

        let user_version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap_or(0);
        if user_version == 0 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS blobs (
                     handle  TEXT PRIMARY KEY,
                     kind    TEXT NOT NULL,
                     label   TEXT NOT NULL,
                     size    INTEGER NOT NULL,
                     data    BLOB NOT NULL,
                     created INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS cache (
                     key     TEXT PRIMARY KEY,
                     value   TEXT NOT NULL,
                     created INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS files (
                     path       TEXT PRIMARY KEY,
                     size       INTEGER NOT NULL,
                     mtime_ns   INTEGER NOT NULL,
                     hash       TEXT NOT NULL,
                     lang       TEXT NOT NULL,
                     indexed_at INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS symbols (
                     id         INTEGER PRIMARY KEY AUTOINCREMENT,
                     path       TEXT NOT NULL,
                     name       TEXT NOT NULL,
                     kind       TEXT NOT NULL,
                     line_start INTEGER NOT NULL,
                     line_end   INTEGER NOT NULL,
                     signature  TEXT NOT NULL,
                     parent     TEXT
                 );
                 CREATE INDEX IF NOT EXISTS idx_symbols_path ON symbols(path);
                 CREATE INDEX IF NOT EXISTS idx_symbols_name ON symbols(name);
                 CREATE TABLE IF NOT EXISTS refs (
                     path TEXT NOT NULL,
                     name TEXT NOT NULL,
                     line INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_refs_path ON refs(path);
                 CREATE INDEX IF NOT EXISTS idx_refs_name ON refs(name);
                 CREATE TABLE IF NOT EXISTS sessions (
                     session_id TEXT PRIMARY KEY,
                     brief_data TEXT NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 PRAGMA user_version = 1;",
            )?;
        }
        if user_version < 2 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS temporal_coupling (
                     file_a     TEXT NOT NULL,
                     file_b     TEXT NOT NULL,
                     co_commits INTEGER NOT NULL,
                     total_a    INTEGER NOT NULL,
                     total_b    INTEGER NOT NULL,
                     confidence REAL NOT NULL,
                     lift       REAL NOT NULL,
                     PRIMARY KEY (file_a, file_b)
                 );
                 CREATE INDEX IF NOT EXISTS idx_temporal_file_a ON temporal_coupling(file_a);
                 CREATE TABLE IF NOT EXISTS handle_telemetry (
                     recipe      TEXT NOT NULL,
                     error_code  TEXT NOT NULL,
                     item_kind   TEXT NOT NULL,
                     target      TEXT NOT NULL,
                     expands     INTEGER NOT NULL DEFAULT 0,
                     emits       INTEGER NOT NULL DEFAULT 0,
                     PRIMARY KEY (recipe, error_code, item_kind, target)
                 );
                 CREATE TABLE IF NOT EXISTS session_diagnostics (
                     id              INTEGER PRIMARY KEY AUTOINCREMENT,
                     session_id      TEXT NOT NULL,
                     turn            INTEGER NOT NULL,
                     error_code      TEXT NOT NULL,
                     error_template  TEXT NOT NULL,
                     exit_code       INTEGER NOT NULL,
                     resolved        INTEGER NOT NULL DEFAULT 0,
                     created_at      INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_session_diag ON session_diagnostics(session_id, turn);
                 PRAGMA user_version = 3;",
            )?;
        }
        if user_version < 3 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS session_diagnostics (
                     id              INTEGER PRIMARY KEY AUTOINCREMENT,
                     session_id      TEXT NOT NULL,
                     turn            INTEGER NOT NULL,
                     error_code      TEXT NOT NULL,
                     error_template  TEXT NOT NULL,
                     exit_code       INTEGER NOT NULL,
                     resolved        INTEGER NOT NULL DEFAULT 0,
                     created_at      INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_session_diag ON session_diagnostics(session_id, turn);
                 PRAGMA user_version = 3;",
            )?;
        }
        let _ = conn.execute(
            "ALTER TABLE session_reads ADD COLUMN read_count INTEGER NOT NULL DEFAULT 1",
            [],
        );
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_reads (
                 session_id   TEXT NOT NULL,
                 target       TEXT NOT NULL,
                 content_hash TEXT NOT NULL,
                 turn         INTEGER NOT NULL,
                 handle       TEXT NOT NULL,
                 read_count   INTEGER NOT NULL DEFAULT 1,
                 updated_at   INTEGER NOT NULL,
                 PRIMARY KEY (session_id, target)
             );
             CREATE TABLE IF NOT EXISTS session_turns (
                 session_id   TEXT PRIMARY KEY,
                 current_turn INTEGER NOT NULL DEFAULT 1,
                 updated_at   INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS session_run_diagnostics (
                 session_id      TEXT NOT NULL,
                 command         TEXT NOT NULL,
                 turn            INTEGER NOT NULL,
                 diag_key        TEXT NOT NULL,
                 severity        TEXT NOT NULL,
                 code            TEXT,
                 file            TEXT,
                 line            INTEGER,
                 col             INTEGER,
                 message         TEXT NOT NULL,
                 created_at      INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_session_run_diags ON session_run_diagnostics(session_id, command, turn);
             CREATE TABLE IF NOT EXISTS session_run_drain (
                 session_id  TEXT NOT NULL,
                 command     TEXT NOT NULL,
                 turn        INTEGER NOT NULL,
                 template    TEXT NOT NULL,
                 count       INTEGER NOT NULL,
                 PRIMARY KEY (session_id, command, turn, template)
             );
             CREATE INDEX IF NOT EXISTS idx_session_run_drain 
                 ON session_run_drain(session_id, command, turn);
             CREATE TABLE IF NOT EXISTS command_telemetry (
                 id          INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id  TEXT,
                 cmd         TEXT NOT NULL,
                 ts          INTEGER NOT NULL,
                 raw_tokens  INTEGER NOT NULL,
                 out_tokens  INTEGER NOT NULL
             );",
        )?;
        // Databases created before `session_id` existed already have the table, so add the
        // column after the create (it is a no-op error on new databases).
        let _ = conn.execute(
            "ALTER TABLE command_telemetry ADD COLUMN session_id TEXT",
            [],
        );

        // Next-Gen v4 migrations
        migrations::apply_migrations(&conn)?;

        Ok(Self { conn, dir })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    // =========================================================================
    // Next-Gen SQLite Query Helpers
    // =========================================================================

    // Session Turn States (Circuit Breaker)
    pub fn record_turn_state(&self, state: &SessionTurnStateRecord) -> Result<()> {
        migrations::insert_turn_state(&self.conn, state)
    }

    pub fn get_turn_state(
        &self,
        session_id: &str,
        turn: usize,
    ) -> Result<Option<SessionTurnStateRecord>> {
        migrations::get_turn_state(&self.conn, session_id, turn)
    }

    pub fn list_turn_states(&self, session_id: &str) -> Result<Vec<SessionTurnStateRecord>> {
        migrations::list_turn_states(&self.conn, session_id)
    }

    pub fn check_oscillation(
        &self,
        session_id: &str,
        turn: usize,
        diff_hash: &str,
        err_hash: &str,
    ) -> Result<Option<usize>> {
        migrations::check_state_oscillation(&self.conn, session_id, turn, diff_hash, err_hash)
    }

    pub fn check_stagnation(
        &self,
        session_id: &str,
        turn: usize,
        count: usize,
    ) -> Result<Option<String>> {
        migrations::check_error_stagnation(&self.conn, session_id, turn, count)
    }

    // Fix Runbooks
    pub fn save_fix_runbook(&self, runbook: &FixRunbookRecord) -> Result<()> {
        migrations::save_fix_runbook(&self.conn, runbook)
    }

    pub fn find_fix_runbooks(
        &self,
        language: &str,
        error_code: &str,
    ) -> Result<Vec<FixRunbookRecord>> {
        migrations::find_fix_runbooks(&self.conn, language, error_code)
    }

    pub fn find_fix_runbook_by_template(
        &self,
        language: &str,
        error_code: &str,
        template: &str,
    ) -> Result<Option<FixRunbookRecord>> {
        migrations::find_fix_runbook_by_template(&self.conn, language, error_code, template)
    }

    // Git Co-change Edges
    pub fn save_git_cochange_edges(&mut self, edges: &[GitCochangeEdgeRecord]) -> Result<()> {
        migrations::save_git_cochange_edges(&mut self.conn, edges)
    }

    pub fn query_cochange_edges(
        &self,
        file_a: &str,
        min_confidence: f64,
    ) -> Result<Vec<GitCochangeEdgeRecord>> {
        migrations::query_cochange_edges(&self.conn, file_a, min_confidence)
    }

    // Polyglot Bridges
    pub fn save_polyglot_bridges(&mut self, bridges: &[PolyglotBridgeRecord]) -> Result<()> {
        migrations::save_polyglot_bridges(&mut self.conn, bridges)
    }

    pub fn find_bridges_by_route(
        &self,
        route: &str,
        method: &str,
    ) -> Result<Vec<PolyglotBridgeRecord>> {
        migrations::find_bridges_by_route(&self.conn, route, method)
    }

    pub fn find_bridges_by_file(&self, file_path: &str) -> Result<Vec<PolyglotBridgeRecord>> {
        migrations::find_bridges_by_file(&self.conn, file_path)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Stores `data` and returns its expand handle. Identical content shares one handle.
    pub fn put(&self, kind: &str, label: &str, data: &[u8]) -> Result<String> {
        let handle = handle_for(data);
        let exists: bool = self
            .conn
            .query_row(
                "SELECT 1 FROM blobs WHERE handle = ?1",
                params![handle],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !exists {
            let compressed = zstd::encode_all(data, 1)?;
            self.conn.execute(
                "INSERT OR IGNORE INTO blobs (handle, kind, label, size, data, created)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![handle, kind, label, data.len() as i64, compressed, now()],
            )?;
        }
        Ok(handle)
    }

    /// Looks up a handle, with or without its `h:` prefix.
    pub fn get(&self, handle: &str) -> Result<Option<(BlobMeta, Vec<u8>)>> {
        let handle = normalize(handle);
        let row = self
            .conn
            .query_row(
                "SELECT kind, label, size, data FROM blobs WHERE handle = ?1",
                params![handle],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((kind, label, size, data)) = row else {
            return Ok(None);
        };
        let data = zstd::decode_all(data.as_slice())?;
        Ok(Some((
            BlobMeta {
                handle,
                kind,
                label,
                size: size as usize,
            },
            data,
        )))
    }

    pub fn cache_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM cache WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn cache_put(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO cache (key, value, created) VALUES (?1, ?2, ?3)",
            params![key, value, now()],
        )?;
        Ok(())
    }

    pub fn get_session_brief(&self, session_id: &str) -> Result<Option<String>> {
        let row = self
            .conn
            .query_row(
                "SELECT brief_data FROM sessions WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row)
    }

    pub fn set_session_brief(&self, session_id: &str, brief_data: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sessions (session_id, brief_data, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET brief_data = excluded.brief_data, updated_at = excluded.updated_at",
            params![session_id, brief_data, now()],
        )?;
        Ok(())
    }

    pub fn save_session_handoff(&self, record: &SessionHandoffRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO session_handoffs (
                 session_id, created_at_ms, budget, markdown, transcript_handle, stats_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(session_id) DO UPDATE SET
                 created_at_ms = excluded.created_at_ms,
                 budget = excluded.budget,
                 markdown = excluded.markdown,
                 transcript_handle = excluded.transcript_handle,
                 stats_json = excluded.stats_json",
            params![
                record.session_id,
                record.created_at_ms,
                record.budget as i64,
                record.markdown,
                record.transcript_handle,
                record.stats_json,
            ],
        )?;
        Ok(())
    }

    pub fn get_session_handoff(&self, session_id: &str) -> Result<Option<SessionHandoffRecord>> {
        let row = self
            .conn
            .query_row(
                "SELECT session_id, created_at_ms, budget, markdown, transcript_handle, stats_json
                 FROM session_handoffs
                 WHERE session_id = ?1",
                params![session_id],
                |r| {
                    Ok(SessionHandoffRecord {
                        session_id: r.get(0)?,
                        created_at_ms: r.get(1)?,
                        budget: r.get::<_, i64>(2)? as usize,
                        markdown: r.get(3)?,
                        transcript_handle: r.get(4)?,
                        stats_json: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn record_handle_emit(
        &self,
        recipe: &str,
        error_code: &str,
        item_kind: &str,
        target: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO handle_telemetry (recipe, error_code, item_kind, target, emits, expands)
             VALUES (?1, ?2, ?3, ?4, 1, 0)
             ON CONFLICT(recipe, error_code, item_kind, target) DO UPDATE SET emits = emits + 1",
            params![recipe, error_code, item_kind, target],
        )?;
        Ok(())
    }

    pub fn record_handle_expand(&self, handle: &str) -> Result<()> {
        let norm = normalize(handle);
        self.conn.execute(
            "UPDATE handle_telemetry SET expands = expands + 1 WHERE target = ?1 OR target LIKE ?2",
            params![norm, format!("%{norm}%")],
        )?;
        Ok(())
    }

    pub fn get_expand_probability(
        &self,
        recipe: &str,
        error_code: &str,
        item_kind: &str,
    ) -> Result<f64> {
        let row: Option<(i64, i64)> = self.conn.query_row(
            "SELECT COALESCE(SUM(expands), 0), COALESCE(SUM(emits), 0)
             FROM handle_telemetry
             WHERE (recipe = ?1 OR ?1 = '') AND (error_code = ?2 OR ?2 = '') AND (item_kind = ?3 OR ?3 = '')",
            params![recipe, error_code, item_kind],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;

        let (expands, emits) = row.unwrap_or((0, 0));
        // Laplace smoothing: (expands + 1) / (emits + 2)
        let prob = (expands as f64 + 1.0) / (emits as f64 + 2.0);
        Ok(prob)
    }

    /// Advance and return the current turn number for a session.
    pub fn advance_session_turn(&self, session_id: &str) -> Result<usize> {
        let now = now();
        let turn: Option<i64> = self
            .conn
            .query_row(
                "SELECT current_turn FROM session_turns WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;

        let next_turn = match turn {
            Some(t) => (t + 1) as usize,
            None => 1,
        };

        self.conn.execute(
            "INSERT INTO session_turns (session_id, current_turn, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE SET current_turn = excluded.current_turn, updated_at = excluded.updated_at",
            params![session_id, next_turn as i64, now],
        )?;

        Ok(next_turn)
    }

    pub fn get_session_turn(&self, session_id: &str) -> Result<usize> {
        let turn: Option<i64> = self
            .conn
            .query_row(
                "SELECT current_turn FROM session_turns WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(turn.unwrap_or(0) as usize)
    }

    /// Peek at the existing session read record for `target` **without** updating it.
    /// Returns `None` if the target has not been seen in this session yet.
    pub fn get_session_read(
        &self,
        session_id: &str,
        target: &str,
    ) -> Result<Option<SessionReadRecord>> {
        let row: Option<(String, i64, String)> = self
            .conn
            .query_row(
                "SELECT content_hash, turn, handle FROM session_reads WHERE session_id = ?1 AND target = ?2",
                params![session_id, target],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(row.map(|(content_hash, turn, handle)| SessionReadRecord {
            content_hash,
            turn: turn as usize,
            handle,
        }))
    }

    /// Check if target was previously read in this session and if content_hash matches.
    /// If content_hash matches, returns Some(record).
    /// If content_hash differs or not seen, records the new read under current_turn and returns None.
    pub fn check_or_record_session_read(
        &self,
        session_id: &str,
        target: &str,
        content_hash: &str,
        handle: &str,
        current_turn: usize,
    ) -> Result<Option<SessionReadRecord>> {
        let existing: Option<(String, i64, String)> = self
            .conn
            .query_row(
                "SELECT content_hash, turn, handle FROM session_reads WHERE session_id = ?1 AND target = ?2",
                params![session_id, target],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        if let Some((prev_hash, prev_turn, prev_handle)) = existing {
            if prev_hash == content_hash {
                // A changed read is counted by the upsert below; counting here too would be +2.
                let _ = self.conn.execute(
                    "UPDATE session_reads SET read_count = read_count + 1 WHERE session_id = ?1 AND target = ?2",
                    params![session_id, target],
                );
                return Ok(Some(SessionReadRecord {
                    content_hash: prev_hash,
                    turn: prev_turn as usize,
                    handle: prev_handle,
                }));
            }
        }

        let now = now();
        self.conn.execute(
            "INSERT INTO session_reads (session_id, target, content_hash, turn, handle, read_count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)
             ON CONFLICT(session_id, target) DO UPDATE SET
                 content_hash = excluded.content_hash,
                 turn = excluded.turn,
                 handle = excluded.handle,
                 read_count = session_reads.read_count + 1,
                 updated_at = excluded.updated_at",
            params![
                session_id,
                target,
                content_hash,
                current_turn as i64,
                handle,
                now
            ],
        )?;

        Ok(None)
    }

    pub fn save_drain_templates(
        &self,
        session_id: &str,
        command: &str,
        turn: usize,
        templates: &[(String, usize)],
    ) -> Result<()> {
        let mut stmt = self.conn.prepare(
            "INSERT INTO session_run_drain (session_id, command, turn, template, count)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(session_id, command, turn, template) DO UPDATE SET count = excluded.count",
        )?;
        for (template, count) in templates {
            stmt.execute(params![
                session_id,
                command,
                turn as i64,
                template,
                *count as i64
            ])?;
        }
        Ok(())
    }

    pub fn load_drain_templates(
        &self,
        session_id: &str,
        command: &str,
        prev_turn: usize,
    ) -> Result<Vec<(String, usize)>> {
        let mut stmt = self.conn.prepare(
            "SELECT template, count FROM session_run_drain
             WHERE session_id = ?1 AND command = ?2 AND turn = ?3
             ORDER BY template",
        )?;
        let rows = stmt.query_map(params![session_id, command, prev_turn as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
        })?;
        let mut result = Vec::new();
        for r in rows {
            result.push(r?);
        }
        Ok(result)
    }

    /// Record one invocation of a rekh sub-command with its token counts.
    /// `cmd` is the sub-command name (e.g. "run", "read", "brief").
    /// `raw_tokens` = tokens consumed from the workspace / tool output.
    /// `out_tokens` = tokens in the structured report returned to the LLM.
    pub fn record_telemetry(
        &self,
        session_id: Option<&str>,
        cmd: &str,
        raw_tokens: usize,
        out_tokens: usize,
    ) -> Result<()> {
        let ts = now();
        self.conn.execute(
            "INSERT INTO command_telemetry (session_id, cmd, ts, raw_tokens, out_tokens) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session_id, cmd, ts, raw_tokens as i64, out_tokens as i64],
        )?;
        Ok(())
    }

    /// Aggregate telemetry rows since `since_days` days ago.
    /// Returns `(cmd, invocations, total_raw, total_out)` sorted by invocations desc.
    pub fn query_telemetry(
        &self,
        session_id: Option<&str>,
        since_days: u64,
    ) -> Result<Vec<TelemetryRow>> {
        let cutoff = now()
            - (since_days as i64)
                .checked_mul(86400)
                .unwrap_or(i64::MAX / 2);
        let mut result = Vec::new();
        if let Some(sid) = session_id {
            let mut stmt = self.conn.prepare(
                "SELECT cmd, COUNT(*) as n, SUM(raw_tokens), SUM(out_tokens)
                 FROM command_telemetry
                 WHERE ts >= ?1 AND session_id = ?2
                 GROUP BY cmd
                 ORDER BY n DESC",
            )?;
            let rows = stmt.query_map(params![cutoff, sid], |r| {
                Ok(TelemetryRow {
                    cmd: r.get(0)?,
                    invocations: r.get::<_, i64>(1)? as usize,
                    total_raw_tokens: r.get::<_, i64>(2)? as usize,
                    total_out_tokens: r.get::<_, i64>(3)? as usize,
                })
            })?;
            for r in rows {
                result.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT cmd, COUNT(*) as n, SUM(raw_tokens), SUM(out_tokens)
                 FROM command_telemetry
                 WHERE ts >= ?1
                 GROUP BY cmd
                 ORDER BY n DESC",
            )?;
            let rows = stmt.query_map(params![cutoff], |r| {
                Ok(TelemetryRow {
                    cmd: r.get(0)?,
                    invocations: r.get::<_, i64>(1)? as usize,
                    total_raw_tokens: r.get::<_, i64>(2)? as usize,
                    total_out_tokens: r.get::<_, i64>(3)? as usize,
                })
            })?;
            for r in rows {
                result.push(r?);
            }
        }
        Ok(result)
    }

    pub fn top_re_read_files(
        &self,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, usize)>> {
        let mut result = Vec::new();
        if let Some(sid) = session_id {
            let mut stmt = self.conn.prepare(
                "SELECT target, read_count FROM session_reads
                 WHERE session_id = ?1 AND read_count > 1
                 ORDER BY read_count DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![sid, limit as i64], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? as usize))
            })?;
            for r in rows {
                result.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT target, SUM(read_count) as total_reads FROM session_reads
                 GROUP BY target
                 HAVING total_reads > 1
                 ORDER BY total_reads DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? as usize))
            })?;
            for r in rows {
                result.push(r?);
            }
        }
        Ok(result)
    }

    pub fn get_overall_expand_rate(&self) -> Result<f64> {
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(expands), 0), COALESCE(SUM(emits), 0) FROM handle_telemetry",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (expands, emits) = row.unwrap_or((0, 0));
        if emits == 0 {
            Ok(0.0)
        } else {
            Ok((expands as f64) / (emits as f64) * 100.0)
        }
    }
}

#[derive(Debug, Clone)]
pub struct TelemetryRow {
    pub cmd: String,
    pub invocations: usize,
    pub total_raw_tokens: usize,
    pub total_out_tokens: usize,
}

#[derive(Debug, Clone)]
pub struct SessionReadRecord {
    pub content_hash: String,
    pub turn: usize,
    pub handle: String,
}

pub fn handle_for(data: &[u8]) -> String {
    format!("h:{:012x}", xxh3_64(data) >> 16)
}

fn normalize(handle: &str) -> String {
    let h = handle.trim();
    if h.starts_with("h:") {
        h.to_string()
    } else {
        format!("h:{h}")
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_roundtrip_and_dedup() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let h1 = store.put("cmd", "cargo test", b"hello output").unwrap();
        let h2 = store.put("cmd", "again", b"hello output").unwrap();
        assert_eq!(h1, h2);
        let (meta, data) = store.get(h1.trim_start_matches("h:")).unwrap().unwrap();
        assert_eq!(data, b"hello output");
        assert_eq!(meta.label, "cargo test");
        assert!(store.get("h:000000000000").unwrap().is_none());
    }

    #[test]
    fn cache_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        assert!(store.cache_get("k").unwrap().is_none());
        store.cache_put("k", "v1").unwrap();
        store.cache_put("k", "v2").unwrap();
        assert_eq!(store.cache_get("k").unwrap().as_deref(), Some("v2"));
    }

    #[test]
    fn session_brief_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        assert!(store.get_session_brief("sess1").unwrap().is_none());
        store
            .set_session_brief("sess1", "brief_content_v1")
            .unwrap();
        assert_eq!(
            store.get_session_brief("sess1").unwrap().as_deref(),
            Some("brief_content_v1")
        );
        store
            .set_session_brief("sess1", "brief_content_v2")
            .unwrap();
        assert_eq!(
            store.get_session_brief("sess1").unwrap().as_deref(),
            Some("brief_content_v2")
        );
    }

    #[test]
    fn test_markov_handle_probability_math() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();

        // Baseline unobserved: (0 + 1) / (0 + 2) = 0.5
        let p0 = store
            .get_expand_probability("diagnose-build", "E0425", "section_raw")
            .unwrap();
        assert!((p0 - 0.5).abs() < 1e-6);

        // Emit once: (0 + 1) / (1 + 2) = 1/3
        store
            .record_handle_emit("diagnose-build", "E0425", "section_raw", "h:abc1")
            .unwrap();
        let p1 = store
            .get_expand_probability("diagnose-build", "E0425", "section_raw")
            .unwrap();
        assert!((p1 - (1.0 / 3.0)).abs() < 1e-6);

        // Expand once: (1 + 1) / (1 + 2) = 2/3 ≈ 0.667 < 0.75
        store.record_handle_expand("h:abc1").unwrap();
        let p2 = store
            .get_expand_probability("diagnose-build", "E0425", "section_raw")
            .unwrap();
        assert!((p2 - (2.0 / 3.0)).abs() < 1e-6);

        // Emit second time, expand second time: (2 + 1) / (2 + 2) = 3/4 = 0.75 >= 0.75
        store
            .record_handle_emit("diagnose-build", "E0425", "section_raw", "h:abc2")
            .unwrap();
        store.record_handle_expand("h:abc2").unwrap();
        let p3 = store
            .get_expand_probability("diagnose-build", "E0425", "section_raw")
            .unwrap();
        assert!((p3 - 0.75).abs() < 1e-6);

        // Emit third time, expand third time: (3 + 1) / (3 + 2) = 4/5 = 0.80
        store
            .record_handle_emit("diagnose-build", "E0425", "section_raw", "h:abc3")
            .unwrap();
        store.record_handle_expand("h:abc3").unwrap();
        let p4 = store
            .get_expand_probability("diagnose-build", "E0425", "section_raw")
            .unwrap();
        assert!((p4 - 0.80).abs() < 1e-6);
    }

    #[test]
    fn drain_templates_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let tmpls = vec![
            ("GET /api/users <*>".to_string(), 5),
            ("POST /login <*>".to_string(), 2),
        ];
        store
            .save_drain_templates("sess1", "my_cmd", 1, &tmpls)
            .unwrap();
        let loaded = store.load_drain_templates("sess1", "my_cmd", 1).unwrap();
        assert_eq!(loaded, tmpls);
    }
}
