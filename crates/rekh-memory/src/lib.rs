pub mod runbooks;
pub use runbooks::{
    auto_harvest_runbook, extract_diagnostic_signatures, find_matching_runbook,
    format_runbook_hint, record_verified_runbook, template_matches, DiagnosticSignature, Runbook,
};

use anyhow::Result;
use rusqlite::{params, Connection};
use scout_pack::simhash::{distance, simhash};
use scout_pack::tokens::count as count_tokens;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: i64,
    pub scope: String,
    pub kind: String,
    pub key: String,
    pub content: String,
    pub tags: Vec<String>,
    pub importance: f64,
    pub created: i64,
    pub last_access: i64,
    pub access_count: u32,
    pub simhash: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RememberOptions {
    pub scope: String,
    pub kind: String,
    pub key: Option<String>,
    pub content: String,
    pub tags: Vec<String>,
    pub importance: f64,
}

impl Default for RememberOptions {
    fn default() -> Self {
        Self {
            scope: "workspace".to_string(),
            kind: "semantic".to_string(),
            key: None,
            content: String::new(),
            tags: Vec::new(),
            importance: 1.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallOptions {
    pub query: String,
    pub scope: Option<String>,
    pub kind: Option<String>,
    pub limit: usize,
    pub budget: usize,
}

impl Default for RecallOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            scope: None,
            kind: None,
            limit: 8,
            budget: 1000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsolidationReport {
    pub consolidated: usize,
    pub pruned: usize,
}

pub struct MemoryStore {
    conn: Mutex<Connection>,
    working: Mutex<VecDeque<Memory>>,
}

fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl MemoryStore {
    pub fn open_workspace(root: &Path) -> Result<Self> {
        let scout_dir = scout_store::resolve_store_dir(root);
        fs::create_dir_all(&scout_dir)?;
        Self::open_path(&scout_dir.join("store.db"))
    }

    pub fn open_global() -> Result<Self> {
        let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))?;
        let global_dir = scout_core::paths::home_state_dir(&PathBuf::from(home));
        fs::create_dir_all(&global_dir)?;
        Self::open_path(&global_dir.join("global.db"))
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    pub fn open_path(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self> {
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");

        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS memories (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                scope TEXT NOT NULL,
                kind TEXT NOT NULL,
                key TEXT NOT NULL,
                content TEXT NOT NULL,
                tags TEXT NOT NULL,
                importance REAL NOT NULL DEFAULT 1.0,
                created INTEGER NOT NULL,
                last_access INTEGER NOT NULL,
                access_count INTEGER NOT NULL DEFAULT 1,
                simhash INTEGER NOT NULL DEFAULT 0,
                UNIQUE(scope, key)
            );

            CREATE INDEX IF NOT EXISTS idx_memories_scope ON memories(scope);
            CREATE INDEX IF NOT EXISTS idx_memories_kind ON memories(kind);
            CREATE INDEX IF NOT EXISTS idx_memories_access ON memories(last_access);

            CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
                key,
                content,
                tags,
                content='memories',
                content_rowid='id'
            );

            CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
                INSERT INTO memories_fts(rowid, key, content, tags) VALUES (new.id, new.key, new.content, new.tags);
            END;

            CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, key, content, tags) VALUES('delete', old.id, old.key, old.content, old.tags);
            END;

            CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, key, content, tags) VALUES('delete', old.id, old.key, old.content, old.tags);
                INSERT INTO memories_fts(rowid, key, content, tags) VALUES (new.id, new.key, new.content, new.tags);
            END;
            "#,
        )?;

        Ok(Self {
            conn: Mutex::new(conn),
            working: Mutex::new(VecDeque::with_capacity(64)),
        })
    }

    pub fn remember(&self, opts: RememberOptions) -> Result<Memory> {
        let now = now_epoch_secs();
        let content_hash = simhash(&opts.content);
        let tags_str = opts.tags.join(",");

        // Check working memory
        if opts.kind == "working" {
            let mut working = self.working.lock().expect("lock poisoned");
            let key = opts
                .key
                .clone()
                .unwrap_or_else(|| format!("work_{}", working.len() + 1));
            let mem = Memory {
                id: -(working.len() as i64 + 1),
                scope: opts.scope,
                kind: opts.kind,
                key,
                content: opts.content,
                tags: opts.tags,
                importance: opts.importance,
                created: now,
                last_access: now,
                access_count: 1,
                simhash: content_hash,
                score: None,
            };
            if working.len() >= 64 {
                working.pop_front();
            }
            working.push_back(mem.clone());
            return Ok(mem);
        }

        let conn = self.conn.lock().expect("lock poisoned");

        // Check near-duplicate in SQLite: check top recent memories in scope
        {
            let mut stmt = conn.prepare(
                "SELECT id, scope, kind, key, content, tags, importance, created, last_access, access_count, simhash
                 FROM memories
                 WHERE scope = ?1
                 ORDER BY last_access DESC
                 LIMIT 250",
            )?;

            let candidate_rows = stmt.query_map(params![opts.scope], |row| {
                let tags_raw: String = row.get(5)?;
                let tags = if tags_raw.is_empty() {
                    Vec::new()
                } else {
                    tags_raw.split(',').map(|s| s.trim().to_string()).collect()
                };
                let sim: i64 = row.get(10)?;
                Ok(Memory {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    kind: row.get(2)?,
                    key: row.get(3)?,
                    content: row.get(4)?,
                    tags,
                    importance: row.get(6)?,
                    created: row.get(7)?,
                    last_access: row.get(8)?,
                    access_count: row.get(9)?,
                    simhash: sim as u64,
                    score: None,
                })
            })?;

            for cand in candidate_rows.flatten() {
                if distance(cand.simhash, content_hash) <= 3 {
                    // Near-duplicate found! Merge into existing memory
                    let new_importance = cand.importance.max(opts.importance) + 0.2;
                    let new_access = cand.access_count + 1;
                    let mut merged_tags = cand.tags.clone();
                    for t in &opts.tags {
                        if !merged_tags.contains(t) {
                            merged_tags.push(t.clone());
                        }
                    }
                    let merged_tags_str = merged_tags.join(",");

                    conn.execute(
                        "UPDATE memories
                         SET importance = ?1, access_count = ?2, last_access = ?3, tags = ?4
                         WHERE id = ?5",
                        params![new_importance, new_access, now, merged_tags_str, cand.id],
                    )?;

                    return Ok(Memory {
                        id: cand.id,
                        scope: cand.scope,
                        kind: cand.kind,
                        key: cand.key,
                        content: cand.content,
                        tags: merged_tags,
                        importance: new_importance,
                        created: cand.created,
                        last_access: now,
                        access_count: new_access,
                        simhash: cand.simhash,
                        score: None,
                    });
                }
            }
        }

        // Insert or Upsert by (scope, key)
        let key = opts
            .key
            .unwrap_or_else(|| format!("mem_{:016x}", content_hash));

        conn.execute(
            r#"
            INSERT INTO memories (scope, kind, key, content, tags, importance, created, last_access, access_count, simhash)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)
            ON CONFLICT(scope, key) DO UPDATE SET
                kind = excluded.kind,
                content = excluded.content,
                tags = excluded.tags,
                importance = max(memories.importance, excluded.importance) + 0.1,
                last_access = excluded.last_access,
                access_count = memories.access_count + 1,
                simhash = excluded.simhash
            "#,
            params![
                opts.scope,
                opts.kind,
                key,
                opts.content,
                tags_str,
                opts.importance,
                now,
                now,
                content_hash as i64
            ],
        )?;

        let id = conn.last_insert_rowid();

        Ok(Memory {
            id,
            scope: opts.scope,
            kind: opts.kind,
            key,
            content: opts.content,
            tags: opts.tags,
            importance: opts.importance,
            created: now,
            last_access: now,
            access_count: 1,
            simhash: content_hash,
            score: None,
        })
    }

    pub fn remember_batch(&self, items: Vec<RememberOptions>) -> Result<()> {
        let now = now_epoch_secs();
        let mut conn = self.conn.lock().expect("lock poisoned");
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                r#"
                INSERT INTO memories (scope, kind, key, content, tags, importance, created, last_access, access_count, simhash)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)
                ON CONFLICT(scope, key) DO UPDATE SET
                    kind = excluded.kind,
                    content = excluded.content,
                    tags = excluded.tags,
                    importance = max(memories.importance, excluded.importance) + 0.1,
                    last_access = excluded.last_access,
                    access_count = memories.access_count + 1,
                    simhash = excluded.simhash
                "#,
            )?;

            for opts in items {
                let content_hash = simhash(&opts.content);
                let tags_str = opts.tags.join(",");
                let key = opts
                    .key
                    .unwrap_or_else(|| format!("mem_{:016x}", content_hash));
                stmt.execute(params![
                    opts.scope,
                    opts.kind,
                    key,
                    opts.content,
                    tags_str,
                    opts.importance,
                    now,
                    now,
                    content_hash as i64
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn recall(&self, opts: RecallOptions) -> Result<Vec<Memory>> {
        let now = now_epoch_secs();
        let conn = self.conn.lock().expect("lock poisoned");

        let query_clean = sanitize_fts_query(&opts.query);

        let mut candidate_map: std::collections::HashMap<i64, (Memory, f64)> =
            std::collections::HashMap::new();

        if !query_clean.is_empty() {
            // Query FTS5 for bm25 scores
            let mut fts_stmt = conn.prepare(
                r#"
                SELECT m.id, m.scope, m.kind, m.key, m.content, m.tags, m.importance,
                       m.created, m.last_access, m.access_count, m.simhash,
                       -bm25(memories_fts) as bm25_score
                FROM memories_fts f
                JOIN memories m ON m.id = f.rowid
                WHERE memories_fts MATCH ?1
                LIMIT 500
                "#,
            )?;

            let rows = fts_stmt.query_map(params![query_clean], |row| {
                let tags_raw: String = row.get(5)?;
                let tags = if tags_raw.is_empty() {
                    Vec::new()
                } else {
                    tags_raw.split(',').map(|s| s.trim().to_string()).collect()
                };
                let sim: i64 = row.get(10)?;
                let mem = Memory {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    kind: row.get(2)?,
                    key: row.get(3)?,
                    content: row.get(4)?,
                    tags,
                    importance: row.get(6)?,
                    created: row.get(7)?,
                    last_access: row.get(8)?,
                    access_count: row.get(9)?,
                    simhash: sim as u64,
                    score: None,
                };
                let bm25_score: f64 = row.get(11)?;
                Ok((mem, bm25_score))
            })?;

            for item in rows.flatten() {
                candidate_map.insert(item.0.id, item);
            }
        }

        // If candidates are few or query is empty, add recent/important memories
        if candidate_map.len() < opts.limit * 2 {
            let mut base_stmt = conn.prepare(
                r#"
                SELECT id, scope, kind, key, content, tags, importance, created, last_access, access_count, simhash
                FROM memories
                ORDER BY last_access DESC
                LIMIT 200
                "#,
            )?;

            let rows = base_stmt.query_map([], |row| {
                let tags_raw: String = row.get(5)?;
                let tags = if tags_raw.is_empty() {
                    Vec::new()
                } else {
                    tags_raw.split(',').map(|s| s.trim().to_string()).collect()
                };
                let sim: i64 = row.get(10)?;
                Ok(Memory {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    kind: row.get(2)?,
                    key: row.get(3)?,
                    content: row.get(4)?,
                    tags,
                    importance: row.get(6)?,
                    created: row.get(7)?,
                    last_access: row.get(8)?,
                    access_count: row.get(9)?,
                    simhash: sim as u64,
                    score: None,
                })
            })?;

            for mem in rows.flatten() {
                candidate_map.entry(mem.id).or_insert((mem, 0.0));
            }
        }

        // Add working memories
        {
            let working = self.working.lock().expect("lock poisoned");
            for w in working.iter() {
                let bm25 = if opts.query.is_empty() {
                    0.0
                } else {
                    let q_lower = opts.query.to_lowercase();
                    let c_lower = w.content.to_lowercase();
                    if c_lower.contains(&q_lower) {
                        2.0
                    } else {
                        0.0
                    }
                };
                candidate_map.insert(w.id, (w.clone(), bm25));
            }
        }

        // Filter by scope and kind if specified
        let mut scored_memories: Vec<Memory> = Vec::new();

        for (mut mem, bm25) in candidate_map.into_values() {
            if let Some(ref sc) = opts.scope {
                if sc != "all" && &mem.scope != sc {
                    continue;
                }
            }
            if let Some(ref kd) = opts.kind {
                if kd != "all" && &mem.kind != kd {
                    continue;
                }
            }

            // Calculate recency
            let half_life_days = match mem.kind.as_str() {
                "episodic" => 3.0,
                "semantic" => 30.0,
                "working" => 0.5,
                _ => 7.0,
            };
            let delta_days = ((now - mem.last_access).max(0) as f64) / 86400.0;
            let recency = (-delta_days / half_life_days).exp();

            // Frequency term: 0.3 * ln(1 + access_count)
            let frequency = 0.3 * (1.0 + mem.access_count as f64).ln();

            // Total Score = bm25 + 0.5*importance + recency + 0.3*ln(1+access_count)
            let score = bm25 + 0.5 * mem.importance + recency + frequency;
            mem.score = Some(score);
            scored_memories.push(mem);
        }

        // Sort by score descending
        scored_memories.sort_by(|a, b| {
            b.score
                .unwrap_or(0.0)
                .partial_cmp(&a.score.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // Apply limit and budget
        let mut results = Vec::new();
        let mut total_tokens = 0;

        for mem in scored_memories {
            if results.len() >= opts.limit {
                break;
            }
            let tok = count_tokens(&mem.content);
            if total_tokens + tok > opts.budget && !results.is_empty() {
                continue;
            }
            total_tokens += tok;
            results.push(mem);
        }

        // Bump access_count and last_access for retrieved persistent memories
        for res in &results {
            if res.id > 0 {
                let _ = conn.execute(
                    "UPDATE memories SET access_count = access_count + 1, last_access = ?1 WHERE id = ?2",
                    params![now, res.id],
                );
            }
        }

        Ok(results)
    }

    pub fn consolidate(&self) -> Result<ConsolidationReport> {
        let now = now_epoch_secs();
        let conn = self.conn.lock().expect("lock poisoned");

        // 1. Delete memories with score < 0.1 that were never accessed (access_count <= 1 and created > 7 days ago)
        let seven_days_ago = now - (7 * 86400);
        let pruned = conn.execute(
            "DELETE FROM memories
             WHERE access_count <= 1 AND importance < 0.5 AND created < ?1",
            params![seven_days_ago],
        )?;

        // 2. Consolidate episodic entries older than 14 days with the same primary tag
        let fourteen_days_ago = now - (14 * 86400);
        let mut stmt = conn.prepare(
            r#"
            SELECT id, scope, tags, content, importance
            FROM memories
            WHERE kind = 'episodic' AND created < ?1
            ORDER BY tags
            "#,
        )?;

        let rows = stmt.query_map(params![fourteen_days_ago], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, f64>(4)?,
            ))
        })?;

        let mut groups: std::collections::HashMap<String, Vec<(i64, String, String, f64)>> =
            std::collections::HashMap::new();

        for item in rows.flatten() {
            let primary_tag = item
                .2
                .split(',')
                .next()
                .unwrap_or("general")
                .trim()
                .to_string();
            if primary_tag.is_empty() {
                continue;
            }
            groups
                .entry(primary_tag)
                .or_default()
                .push((item.0, item.1, item.3, item.4));
        }

        let mut consolidated_count = 0;
        for (tag, entries) in groups {
            if entries.len() < 2 {
                continue;
            }

            let scope = entries[0].1.clone();
            let mut combined_content = String::new();
            let mut max_importance = 1.0f64;
            let ids_to_delete: Vec<i64> = entries.iter().map(|e| e.0).collect();

            for (_, _, content, imp) in &entries {
                if !combined_content.is_empty() {
                    combined_content.push('\n');
                }
                combined_content.push_str(content);
                if *imp > max_importance {
                    max_importance = *imp;
                }
            }

            // Create consolidated semantic memory
            let content_hash = simhash(&combined_content);
            let key = format!("consolidated_{}_{:08x}", tag, content_hash & 0xFFFFFFFF);

            conn.execute(
                r#"
                INSERT INTO memories (scope, kind, key, content, tags, importance, created, last_access, access_count, simhash)
                VALUES (?1, 'semantic', ?2, ?3, ?4, ?5, ?6, ?6, 1, ?7)
                "#,
                params![scope, key, combined_content, tag, max_importance, now, content_hash as i64],
            )?;

            // Delete old episodic entries
            for id in ids_to_delete {
                let _ = conn.execute("DELETE FROM memories WHERE id = ?1", params![id]);
            }

            consolidated_count += entries.len();
        }

        Ok(ConsolidationReport {
            consolidated: consolidated_count,
            pruned,
        })
    }
}

fn sanitize_fts_query(q: &str) -> String {
    let mut terms = Vec::new();
    for token in q.split_whitespace() {
        let clean: String = token
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !clean.is_empty() {
            terms.push(format!("\"{}\"*", clean));
        }
    }
    terms.join(" ")
}
