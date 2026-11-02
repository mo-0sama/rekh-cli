//! Hybrid code retrieval for Scout.
//!
//! Combines Tantivy lexical BM25 search with identifier splitting, ripgrep exact matching,
//! Reciprocal Rank Fusion, and MMR diversity reranking.

pub mod exact;
pub mod fusion;
pub mod lexical;
pub mod synonyms;
pub mod tokenizer;

pub use exact::{is_exact_candidate, search_exact, search_exact_filtered};
pub use fusion::{extract_snippet, format_candidate, fuse_and_rerank, FusedCandidate};
pub use lexical::{ChunkHit, LexicalIndex};
pub use tokenizer::{split_identifier, CodeTokenizer};

use anyhow::Result;
use scout_core::Item;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Serialize, Deserialize)]
pub struct SearchResult {
    pub query: String,
    pub items: Vec<Item>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub packed_tokens: usize,
    #[serde(default)]
    pub raw_tokens: usize,
}

/// Execute a hybrid search using warm store and lexical index instances.
pub fn search_with_components(
    root: &Path,
    store: &Store,
    lexical: &LexicalIndex,
    query: &str,
    limit: usize,
    budget: usize,
    force_regex: bool,
) -> Result<SearchResult> {
    search_with_components_scoped(
        root,
        store,
        lexical,
        query,
        limit,
        budget,
        force_regex,
        None,
    )
}

/// Execute a hybrid search using warm store and lexical index instances with optional sub-project scope.
#[allow(clippy::too_many_arguments)]
pub fn search_with_components_scoped(
    root: &Path,
    store: &Store,
    lexical: &LexicalIndex,
    query: &str,
    limit: usize,
    budget: usize,
    force_regex: bool,
    scope: Option<&str>,
) -> Result<SearchResult> {
    search_with_components_filtered(
        root,
        store,
        lexical,
        query,
        limit,
        budget,
        force_regex,
        scope,
        None,
    )
}

/// Execute a hybrid search using warm store and lexical index instances with optional scope and file filter.
#[allow(clippy::too_many_arguments)]
pub fn search_with_components_filtered(
    root: &Path,
    store: &Store,
    lexical: &LexicalIndex,
    query: &str,
    limit: usize,
    budget: usize,
    force_regex: bool,
    scope: Option<&str>,
    file_filter: Option<&HashSet<PathBuf>>,
) -> Result<SearchResult> {
    let trace = scout_core::paths::env_var("SCOUT_TRACE").is_ok();
    let started = Instant::now();
    let mut hit_lists = Vec::new();
    let mut lex_files = Vec::new();

    let (resolved_prefix, _) = if let Some(sc) = scope {
        scout_code::resolve_scope(root, sc)
    } else {
        (String::new(), None)
    };

    // Load .scoutignore and scout.toml [index] ignore patterns
    let config = scout_core::ScoutConfig::load(root);
    let mut builder_ig = ignore::gitignore::GitignoreBuilder::new(root);
    for name in [".scoutignore", ".rekhignore"] {
        let p = root.join(name);
        if p.exists() {
            let _ = builder_ig.add(&p);
        }
    }
    for pat in &config.index.ignore {
        let _ = builder_ig.add_line(None, pat);
    }
    let ignore_matcher = builder_ig.build().ok();

    // 1. Lexical search
    let t_lex = Instant::now();
    let fetch_limit = if scope.is_some() || file_filter.is_some() {
        limit * 4
    } else {
        limit
    };
    if let Ok(mut lex_hits) = lexical.search(query, fetch_limit) {
        if let Some(sc) = scope {
            lex_hits.retain(|h| scout_code::matches_scope(&h.path, sc, Some(&resolved_prefix)));
        }
        if let Some(filter) = file_filter {
            lex_hits.retain(|h| {
                filter.contains(Path::new(&h.path)) || filter.contains(&root.join(&h.path))
            });
        }
        if let Some(ref gi) = ignore_matcher {
            lex_hits.retain(|h| {
                !gi.matched_path_or_any_parents(root.join(&h.path), false)
                    .is_ignore()
            });
        }
        if !lex_hits.is_empty() {
            for h in &lex_hits {
                lex_files.push(h.path.clone());
            }
            hit_lists.push(lex_hits);
        }
    }
    if trace {
        eprintln!(
            "[REKH_TRACE] lexical search: {:.2}ms",
            t_lex.elapsed().as_secs_f64() * 1000.0
        );
    }

    // 2. Exact search if query looks like identifier, path, regex, or forced, or lexical produced no hits
    let t_exact = Instant::now();
    if is_exact_candidate(query, force_regex) || hit_lists.is_empty() {
        if let Ok(mut exact_hits) = search_exact_filtered(
            root,
            store.conn(),
            query,
            force_regex,
            fetch_limit,
            Some(&lex_files),
            file_filter,
        ) {
            if let Some(sc) = scope {
                exact_hits
                    .retain(|h| scout_code::matches_scope(&h.path, sc, Some(&resolved_prefix)));
            }
            if let Some(filter) = file_filter {
                exact_hits.retain(|h| {
                    filter.contains(Path::new(&h.path)) || filter.contains(&root.join(&h.path))
                });
            }
            if let Some(ref gi) = ignore_matcher {
                exact_hits.retain(|h| {
                    !gi.matched_path_or_any_parents(root.join(&h.path), false)
                        .is_ignore()
                });
            }
            if !exact_hits.is_empty() {
                hit_lists.push(exact_hits);
            }
        }
    }
    if trace {
        eprintln!(
            "[REKH_TRACE] exact search: {:.2}ms",
            t_exact.elapsed().as_secs_f64() * 1000.0
        );
    }

    // 3. RRF + MMR
    let t_fuse = Instant::now();
    let mut fused = fuse_and_rerank(&hit_lists, limit, 0.7);
    if let Some(sc) = scope {
        fused.retain(|c| scout_code::matches_scope(&c.hit.path, sc, Some(&resolved_prefix)));
    }
    if let Some(filter) = file_filter {
        fused.retain(|c| {
            filter.contains(Path::new(&c.hit.path)) || filter.contains(&root.join(&c.hit.path))
        });
    }
    if let Some(ref gi) = ignore_matcher {
        fused.retain(|c| {
            !gi.matched_path_or_any_parents(root.join(&c.hit.path), false)
                .is_ignore()
        });
    }
    if trace {
        eprintln!(
            "[REKH_TRACE] fuse & rerank: {:.2}ms",
            t_fuse.elapsed().as_secs_f64() * 1000.0
        );
    }

    // 4. Format items with snippets and handles
    let t_fmt = Instant::now();
    let mut items = Vec::new();
    {
        let _ = store.conn().execute_batch("BEGIN IMMEDIATE");
        for cand in fused {
            if let Ok(item) = format_candidate(&cand, query, store) {
                items.push(item);
            }
        }
        let _ = store.conn().execute_batch("COMMIT");
    }
    if trace {
        eprintln!(
            "[REKH_TRACE] format candidates: {:.2}ms",
            t_fmt.elapsed().as_secs_f64() * 1000.0
        );
    }

    // 5. Budget packing
    let t_pack = Instant::now();
    let candidates: Vec<scout_pack::budget::Candidate> = items
        .iter()
        .map(|it| scout_pack::budget::Candidate {
            tokens: scout_pack::tokens::count(&it.text),
            score: it.score,
            pinned: it.pinned,
        })
        .collect();
    let raw_tokens: usize = candidates.iter().map(|c| c.tokens).sum();
    let texts: Vec<&str> = items.iter().map(|it| it.text.as_str()).collect();
    let keep = scout_pack::select_diverse(&candidates, &texts, budget);
    let packed_tokens: usize = candidates
        .iter()
        .zip(keep.iter())
        .filter_map(|(cand, &kept)| if kept { Some(cand.tokens) } else { None })
        .sum();
    let mut flags = keep.into_iter();
    items.retain(|_| flags.next().unwrap_or(false));
    if trace {
        eprintln!(
            "[REKH_TRACE] budget packing: {:.2}ms",
            t_pack.elapsed().as_secs_f64() * 1000.0
        );
    }
    let elapsed = started.elapsed().as_millis() as u64;
    Ok(SearchResult {
        query: query.to_string(),
        items,
        elapsed_ms: elapsed,
        packed_tokens,
        raw_tokens,
    })
}

/// Execute a hybrid search over the repository.
pub fn search(
    root: &Path,
    query: &str,
    limit: usize,
    budget: usize,
    force_regex: bool,
) -> Result<SearchResult> {
    search_scoped(root, query, limit, budget, force_regex, None)
}

/// Execute a hybrid search over the repository with optional sub-project scope.
pub fn search_scoped(
    root: &Path,
    query: &str,
    limit: usize,
    budget: usize,
    force_regex: bool,
    scope: Option<&str>,
) -> Result<SearchResult> {
    search_filtered(root, query, limit, budget, force_regex, scope, None)
}

/// Execute a hybrid search with optional scope and file filter.
pub fn search_filtered(
    root: &Path,
    query: &str,
    limit: usize,
    budget: usize,
    force_regex: bool,
    scope: Option<&str>,
    file_filter: Option<&HashSet<PathBuf>>,
) -> Result<SearchResult> {
    if let Some(filter) = file_filter {
        if filter.is_empty() {
            return Ok(SearchResult {
                query: query.to_string(),
                items: Vec::new(),
                elapsed_ms: 0,
                packed_tokens: 0,
                raw_tokens: 0,
            });
        }
    }
    let trace = scout_core::paths::env_var("SCOUT_TRACE").is_ok();
    let t0 = Instant::now();
    let store = Store::open(root)?;
    if trace {
        eprintln!(
            "[REKH_TRACE] Store::open: {:.2}ms",
            t0.elapsed().as_secs_f64() * 1000.0
        );
    }
    let t1 = Instant::now();
    let lexical = LexicalIndex::open_or_create(root)?;
    if trace {
        eprintln!(
            "[REKH_TRACE] LexicalIndex::open_or_create: {:.2}ms",
            t1.elapsed().as_secs_f64() * 1000.0
        );
    }
    search_with_components_filtered(
        root,
        &store,
        &lexical,
        query,
        limit,
        budget,
        force_regex,
        scope,
        file_filter,
    )
}

/// Return changed files in workspace using git status (for uncommitted) and git diff (for since_rev).
pub fn git_changed_files(
    root: &Path,
    uncommitted: bool,
    since_rev: Option<&str>,
) -> Result<HashSet<PathBuf>> {
    let status = std::process::Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output();

    match status {
        Ok(out)
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true" => {}
        _ => anyhow::bail!("not a git repository (required for --changed or --since)"),
    }

    // Git reports paths relative to the repository top; map them under `root`.
    let top = std::process::Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    let top = PathBuf::from(String::from_utf8_lossy(&top.stdout).trim());
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let top = top.canonicalize().unwrap_or(top);

    let mut changed = HashSet::new();
    let mut add = |p: &str| {
        if p.is_empty() {
            return;
        }
        if let Ok(rel) = top.join(p).strip_prefix(&root_canon) {
            changed.insert(root.join(rel));
            changed.insert(rel.to_path_buf());
        }
    };

    if uncommitted {
        // -z: NUL-separated, never quoted, so non-ASCII names survive.
        let out = std::process::Command::new("git")
            .current_dir(root)
            .args(["status", "--porcelain", "-z", "-uall"])
            .output()?;
        if !out.status.success() {
            anyhow::bail!(
                "git status failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut parts = text.split('\0');
        while let Some(entry) = parts.next() {
            if entry.len() < 4 {
                continue;
            }
            add(&entry[3..]);
            // Renames/copies are followed by the original path as a separate entry.
            if matches!(entry.as_bytes()[0], b'R' | b'C') {
                parts.next();
            }
        }
    }

    if let Some(rev) = since_rev {
        if rev.starts_with('-') {
            anyhow::bail!("invalid revision: {rev}");
        }
        let out = std::process::Command::new("git")
            .current_dir(root)
            .args(["diff", "--name-only", "-z", rev, "--"])
            .output()?;
        if !out.status.success() {
            anyhow::bail!(
                "git diff --name-only {} failed: {}",
                rev,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        for p in String::from_utf8_lossy(&out.stdout).split('\0') {
            add(p);
        }
    }

    Ok(changed)
}
