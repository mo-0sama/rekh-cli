//! Speculative shadow compilation cache and workspace BLAKE3 state verification.

use anyhow::Result;
use scout_core::heal::{HealReport, SpanEdit};
use scout_core::Diagnostic;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Cached speculative compilation and auto-heal artifacts keyed by workspace BLAKE3 content hash.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeculativeCache {
    /// 64-character BLAKE3 content hash of all workspace source files.
    pub workspace_hash: String,
    /// Compiler diagnostics produced by speculative background check.
    pub diagnostics: Vec<Diagnostic>,
    /// Pre-computed candidate AST span edits resolving compiler errors.
    pub candidate_edits: Vec<SpanEdit>,
    /// Pre-computed closed-loop heal report (dry-run or warm candidate).
    pub heal_report: Option<HealReport>,
    /// Pre-computed list of impacted unit tests for dirty files.
    pub impacted_tests: Vec<String>,
    /// Unix timestamp in milliseconds when this cache was computed.
    pub timestamp_ms: u64,
}

impl SpeculativeCache {
    /// True if the cache contains a successful zero-error compilation state.
    pub fn is_clean(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|d| d.severity != scout_core::Severity::Error)
    }
}

/// Recursively collect relative paths to source files in the workspace, skipping build/vcs noise.
fn collect_source_files(base: &Path, current: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };

    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();

        if name == ".git"
            || name == ".scout"
            || name == "target"
            || name == "node_modules"
            || name == "dist"
            || name == "bin"
            || name == "obj"
            || name == "build"
            || name == ".idea"
            || name == ".vscode"
        {
            continue;
        }

        if p.is_dir() {
            collect_source_files(base, &p, out);
        } else if p.is_file() {
            let is_source = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext,
                        "rs" | "toml"
                            | "json"
                            | "ts"
                            | "js"
                            | "tsx"
                            | "jsx"
                            | "go"
                            | "py"
                            | "cs"
                            | "java"
                            | "cpp"
                            | "c"
                            | "h"
                            | "hpp"
                            | "yaml"
                            | "yml"
                    )
                });
            if is_source {
                if let Ok(rel) = p.strip_prefix(base) {
                    out.push(rel.to_path_buf());
                }
            }
        }
    }
}

/// Compute a deterministic 64-character BLAKE3 content hash over all workspace source files.
pub fn compute_workspace_hash(root: &Path) -> Result<String> {
    let mut files = Vec::new();
    collect_source_files(root, root, &mut files);
    files.sort();

    let mut hasher = blake3::Hasher::new();
    for rel in &files {
        hasher.update(rel.to_string_lossy().as_bytes());
        let full = root.join(rel);
        if let Ok(data) = fs::read(&full) {
            hasher.update(&(data.len() as u64).to_le_bytes());
            hasher.update(&data);
        }
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Path to the persisted speculative cache file in `.scout/speculative_cache.json`.
pub fn cache_file_path(root: &Path) -> PathBuf {
    root.join(".scout").join("speculative_cache.json")
}

/// Persist the speculative cache atomically into `.scout/speculative_cache.json`.
pub fn save_speculative_cache(root: &Path, cache: &SpeculativeCache) -> Result<()> {
    let scout_dir = root.join(".scout");
    if !scout_dir.exists() {
        fs::create_dir_all(&scout_dir)?;
    }
    let p = cache_file_path(root);
    let json = serde_json::to_string_pretty(cache)?;
    let tmp = p.with_extension("tmp");
    fs::write(&tmp, json)?;
    fs::rename(tmp, p)?;
    Ok(())
}

/// Load the speculative cache if it exists, is within `max_age`, and matches the current workspace hash.
pub fn load_speculative_cache(root: &Path, max_age: Duration) -> Option<SpeculativeCache> {
    let p = cache_file_path(root);
    if !p.exists() {
        return None;
    }
    let content = fs::read_to_string(&p).ok()?;
    let cache: SpeculativeCache = serde_json::from_str(&content).ok()?;

    // Check TTL
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as u64;
    if now_ms.saturating_sub(cache.timestamp_ms) >= max_age.as_millis() as u64 {
        return None;
    }

    // Verify workspace BLAKE3 hash
    let current_hash = compute_workspace_hash(root).ok()?;
    if current_hash == cache.workspace_hash {
        Some(cache)
    } else {
        None
    }
}

/// Pre-compute impacted unit test names for dirty/changed workspace files.
pub fn precompute_impacted_tests(root: &Path, changed_files: &[PathBuf]) -> Vec<String> {
    let mut tests = Vec::new();
    for file in changed_files {
        let full = if file.is_absolute() {
            file.clone()
        } else {
            root.join(file)
        };
        if let Ok(content) = fs::read_to_string(&full) {
            let lines: Vec<&str> = content.lines().collect();
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim();
                if trimmed.contains("#[test]") || trimmed.contains("#[tokio::test]") {
                    // Look at the next few lines for fn <name>
                    for next_line in lines.iter().skip(idx + 1).take(4) {
                        let t = next_line.trim();
                        if let Some(rest) = t.strip_prefix("fn ").or_else(|| t.strip_prefix("async fn ")) {
                            let fn_name = rest
                                .split('(')
                                .next()
                                .unwrap_or("")
                                .trim();
                            if !fn_name.is_empty() {
                                tests.push(fn_name.to_string());
                            }
                            break;
                        }
                    }
                } else if trimmed.starts_with("def test_") {
                    let fn_name = trimmed
                        .strip_prefix("def ")
                        .unwrap_or("")
                        .split('(')
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !fn_name.is_empty() {
                        tests.push(fn_name.to_string());
                    }
                }
            }
        }
    }
    tests.sort();
    tests.dedup();
    tests
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_workspace_hash_deterministic() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { a + b }").unwrap();

        let h1 = compute_workspace_hash(tmp.path()).unwrap();
        let h2 = compute_workspace_hash(tmp.path()).unwrap();
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);

        // Modifying file changes hash
        fs::write(src.join("lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { a + b + 1 }").unwrap();
        let h3 = compute_workspace_hash(tmp.path()).unwrap();
        assert_ne!(h1, h3);
    }

    #[test]
    fn test_cache_save_and_load_within_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("lib.rs"), "fn hello() {}").unwrap();

        let hash = compute_workspace_hash(tmp.path()).unwrap();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let cache = SpeculativeCache {
            workspace_hash: hash,
            diagnostics: Vec::new(),
            candidate_edits: Vec::new(),
            heal_report: None,
            impacted_tests: vec!["test_hello".to_string()],
            timestamp_ms: now_ms,
        };

        save_speculative_cache(tmp.path(), &cache).unwrap();
        let loaded = load_speculative_cache(tmp.path(), Duration::from_secs(60));
        assert!(loaded.is_some());
        let l = loaded.unwrap();
        assert_eq!(l.impacted_tests, vec!["test_hello"]);

        // Expired TTL returns None
        let expired = load_speculative_cache(tmp.path(), Duration::from_millis(0));
        assert!(expired.is_none());
    }

    #[test]
    fn test_precompute_impacted_tests() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("tests.rs");
        fs::write(
            &file,
            "#[test]\nfn test_addition() {\n    assert_eq!(2 + 2, 4);\n}\n\n#[test]\nasync fn test_async_fetch() {}\n",
        )
        .unwrap();

        let tests = precompute_impacted_tests(tmp.path(), &[file]);
        assert_eq!(tests, vec!["test_addition", "test_async_fetch"]);
    }
}
