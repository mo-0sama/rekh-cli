//! Fast, incremental file indexing for Scout.
//!
//! Maintains a cache of tracked, non-binary repository files in `.scout/scout.db`,
//! skipping reads when `(size, mtime)` are unchanged and skipping re-indexing when
//! `xxh3` content hashes match.

use anyhow::Result;
use ignore::WalkBuilder;
use rusqlite::params;
use scout_core::Lang;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use xxhash_rust::xxh3::xxh3_64;

pub mod temporal;

pub use temporal::{
    index_temporal_coupling, mine_git_history, query_coupling_warnings, TemporalCoupling,
};

pub const DEFAULT_MAX_FILE_SIZE: u64 = 2 * 1024 * 1024; // 2 MB
pub const BINARY_CHECK_BYTES: usize = 8192; // 8 KB

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshStats {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub ms: u64,
    #[serde(default)]
    pub incomplete: bool,
    #[serde(default)]
    pub indexed_files: usize,
    #[serde(default)]
    pub total_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub hash: String,
    pub lang: Lang,
    pub indexed_at: i64,
}

pub struct Index {
    root: PathBuf,
    store: Store,
    max_file_size: u64,
}

impl Index {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let store = Store::open(&root)?;
        Ok(Self {
            root,
            store,
            max_file_size: DEFAULT_MAX_FILE_SIZE,
        })
    }

    pub fn with_max_file_size(mut self, max_size: u64) -> Self {
        self.max_file_size = max_size;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Incrementally refresh file metadata and hashes.
    pub fn refresh(&self) -> Result<RefreshStats> {
        self.refresh_budgeted(None)
    }

    /// Incrementally refresh file metadata and hashes with an optional time budget.
    /// If budget expires before all files are indexed, commits what was indexed so far,
    /// sets `incomplete: true`, and returns partial counts.
    pub fn refresh_budgeted(&self, budget: Option<Duration>) -> Result<RefreshStats> {
        let started = Instant::now();
        let env_budget = scout_core::paths::env_var("SCOUT_INDEX_BUDGET_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_millis);
        let effective_budget = budget.or(env_budget);
        let conn = self.store.conn();

        // 1. Read existing cached file records
        let mut existing: HashMap<String, (u64, i64, String)> = HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT path, size, mtime_ns, hash FROM files")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)? as u64,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (path, size, mtime, hash) = row?;
                existing.insert(path, (size, mtime, hash));
            }
        }

        // 2. Walk directory honoring .gitignore, .scoutignore, and config.index.ignore, skipping special directories
        let config = scout_core::ScoutConfig::load(&self.root);
        let mut builder_ig = ignore::gitignore::GitignoreBuilder::new(&self.root);
        for pat in &config.index.ignore {
            let _ = builder_ig.add_line(None, pat);
        }
        let custom_ignore = builder_ig.build().ok();

        let mut builder = WalkBuilder::new(&self.root);
        builder
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .add_custom_ignore_filename(".scoutignore")
            .add_custom_ignore_filename(".rekhignore")
            .filter_entry({
                let gi = custom_ignore.clone();
                move |entry| {
                    if let Some(ref g) = gi {
                        let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
                        if g.matched(entry.path(), is_dir).is_ignore() {
                            return false;
                        }
                    }
                    if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                        let name = entry.file_name().to_str().unwrap_or("");
                        if name == ".git"
                            || name == ".scout"
                            || name == ".rekh"
                            || name == ".agents"
                            || name == "target"
                            || name == "node_modules"
                            || name == "bin"
                            || name == "obj"
                            || name == "dist"
                            || name == "build"
                            || name == "wwwroot"
                        {
                            return false;
                        }
                    }
                    true
                }
            });

        let mut entries = Vec::new();
        for e in builder.build().flatten() {
            if e.file_type().is_some_and(|ft| ft.is_file()) {
                if let Some(ref g) = custom_ignore {
                    if g.matched(e.path(), false).is_ignore() {
                        continue;
                    }
                }
                entries.push(e);
            }
        }
        let total_files = entries.len();

        let mut seen = HashSet::new();
        let mut added = 0;
        let mut changed = 0;

        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let mut to_upsert: Vec<FileRecord> = Vec::new();
        let mut incomplete = false;
        let mut processed_count = 0;

        for entry in entries {
            if let Some(b) = effective_budget {
                if started.elapsed() >= b {
                    incomplete = true;
                    break;
                }
            }

            let path = entry.path();
            let rel_path = match path.strip_prefix(&self.root) {
                Ok(p) => normalize_path(p),
                Err(_) => continue,
            };

            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };

            let size = metadata.len();
            if size > self.max_file_size {
                processed_count += 1;
                continue;
            }

            let mtime_ns = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0);

            // Fast path: if (size, mtime_ns) match existing, file is untouched
            if let Some(&(old_size, old_mtime, _)) = existing.get(&rel_path) {
                if old_size == size && old_mtime == mtime_ns {
                    seen.insert(rel_path);
                    processed_count += 1;
                    continue;
                }
            }

            // Check if binary and read contents
            let mut file = match File::open(path) {
                Ok(f) => f,
                Err(_) => continue,
            };

            let mut head = vec![0u8; BINARY_CHECK_BYTES.min(size as usize)];
            let read_head = match file.read(&mut head) {
                Ok(n) => n,
                Err(_) => continue,
            };
            head.truncate(read_head);

            if head.contains(&0) {
                // Binary file with NUL byte
                processed_count += 1;
                continue;
            }

            // Read the rest of the file
            let mut content = head;
            if size as usize > content.len() && file.read_to_end(&mut content).is_err() {
                processed_count += 1;
                continue;
            }

            let hash = format!("{:016x}", xxh3_64(&content));
            let lang = Lang::from_path(path);

            if let Some((_, _, old_hash)) = existing.get(&rel_path) {
                if old_hash != &hash {
                    changed += 1;
                }
            } else {
                added += 1;
            }

            seen.insert(rel_path.clone());
            to_upsert.push(FileRecord {
                path: rel_path,
                size,
                mtime_ns,
                hash,
                lang,
                indexed_at: now_sec,
            });
            processed_count += 1;
        }

        // 3. Batch write changes to SQLite in one transaction
        let mut removed = 0;
        conn.execute_batch("BEGIN TRANSACTION")?;
        {
            let mut insert_stmt = conn.prepare(
                "INSERT OR REPLACE INTO files (path, size, mtime_ns, hash, lang, indexed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for rec in to_upsert {
                insert_stmt.execute(params![
                    rec.path,
                    rec.size as i64,
                    rec.mtime_ns,
                    rec.hash,
                    rec.lang.as_str(),
                    rec.indexed_at,
                ])?;
            }

            if !incomplete {
                let to_remove: Vec<String> = existing
                    .keys()
                    .filter(|p| !seen.contains(*p))
                    .cloned()
                    .collect();
                let mut delete_stmt = conn.prepare("DELETE FROM files WHERE path = ?1")?;
                for rem in to_remove {
                    delete_stmt.execute(params![rem])?;
                    removed += 1;
                }
            }
        }
        conn.execute_batch("COMMIT")?;

        // 5. Incrementally index git temporal coupling if inside git repository and HEAD changed
        let git_head = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.root)
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string());

        if let Some(head) = git_head {
            let last_head = self.store.cache_get("git_head_temporal").ok().flatten();
            if last_head.as_deref() != Some(&head) {
                let within_budget = match effective_budget {
                    Some(b) => started.elapsed() < b,
                    None => true,
                };
                if within_budget
                    && temporal::index_temporal_coupling(&self.store, &self.root).is_ok()
                {
                    let _ = self.store.cache_put("git_head_temporal", &head);
                }
            }
        }

        let elapsed = started.elapsed().as_millis() as u64;
        Ok(RefreshStats {
            added,
            changed,
            removed,
            ms: elapsed,
            incomplete,
            indexed_files: if incomplete {
                processed_count
            } else {
                total_files
            },
            total_files,
        })
    }

    /// Retrieve all indexed files from the database.
    pub fn files(&self) -> Result<Vec<FileRecord>> {
        let conn = self.store.conn();
        let mut stmt = conn.prepare(
            "SELECT path, size, mtime_ns, hash, lang, indexed_at FROM files ORDER BY path",
        )?;
        let rows = stmt.query_map([], |row| {
            let lang_str: String = row.get(4)?;
            let lang = Lang::from_str(&lang_str).unwrap_or(Lang::Other);
            Ok(FileRecord {
                path: row.get(0)?,
                size: row.get::<_, i64>(1)? as u64,
                mtime_ns: row.get(2)?,
                hash: row.get(3)?,
                lang,
                indexed_at: row.get(5)?,
            })
        })?;

        let mut list = Vec::new();
        for r in rows {
            list.push(r?);
        }
        Ok(list)
    }

    /// Retrieve file record by path.
    pub fn file_by_path(&self, path: &str) -> Result<Option<FileRecord>> {
        let conn = self.store.conn();
        let norm = path.replace('\\', "/");
        let mut stmt = conn.prepare(
            "SELECT path, size, mtime_ns, hash, lang, indexed_at FROM files WHERE path = ?1",
        )?;
        let mut rows = stmt.query_map(params![norm], |row| {
            let lang_str: String = row.get(4)?;
            let lang = Lang::from_str(&lang_str).unwrap_or(Lang::Other);
            Ok(FileRecord {
                path: row.get(0)?,
                size: row.get::<_, i64>(1)? as u64,
                mtime_ns: row.get(2)?,
                hash: row.get(3)?,
                lang,
                indexed_at: row.get(5)?,
            })
        })?;

        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }
}

fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_index_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // Create sample files
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("main.rs"), b"fn main() {}").unwrap();
        fs::write(src.join("lib.rs"), b"pub fn hello() {}").unwrap();
        fs::write(root.join("README.md"), b"# Test Project").unwrap();

        // Subdirectories to skip
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("output.txt"), b"compiled").unwrap();

        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("app.dll"), b"fake binary").unwrap();

        // Binary file with NUL
        fs::write(src.join("test.bin"), b"test\0binary").unwrap();

        let index = Index::open(root).unwrap();

        // Cold refresh
        let stats = index.refresh().unwrap();
        assert_eq!(stats.added, 3); // main.rs, lib.rs, README.md
        assert_eq!(stats.changed, 0);
        assert_eq!(stats.removed, 0);

        let files = index.files().unwrap();
        assert_eq!(files.len(), 3);
        assert!(files
            .iter()
            .any(|f| f.path == "src/main.rs" && f.lang == Lang::Rust));
        assert!(files
            .iter()
            .any(|f| f.path == "src/lib.rs" && f.lang == Lang::Rust));
        assert!(files
            .iter()
            .any(|f| f.path == "README.md" && f.lang == Lang::Other));

        // Warm refresh without changes
        let warm_stats = index.refresh().unwrap();
        assert_eq!(warm_stats.added, 0);
        assert_eq!(warm_stats.changed, 0);
        assert_eq!(warm_stats.removed, 0);

        // Edit one file
        fs::write(src.join("main.rs"), b"fn main() { println!(\"edit\"); }").unwrap();
        let edit_stats = index.refresh().unwrap();
        assert_eq!(edit_stats.added, 0);
        assert_eq!(edit_stats.changed, 1);
        assert_eq!(edit_stats.removed, 0);

        // Remove one file
        fs::remove_file(src.join("lib.rs")).unwrap();
        let rem_stats = index.refresh().unwrap();
        assert_eq!(rem_stats.added, 0);
        assert_eq!(rem_stats.changed, 0);
        assert_eq!(rem_stats.removed, 1);

        let remaining = index.files().unwrap();
        assert_eq!(remaining.len(), 2);
    }
}
