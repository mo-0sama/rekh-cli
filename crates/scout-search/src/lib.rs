//! Hybrid code retrieval for Scout.
//!
//! Combines Tantivy lexical BM25 search with identifier splitting, ripgrep exact matching,
//! Reciprocal Rank Fusion, and MMR diversity reranking.

pub mod exact;
pub mod fusion;
pub mod lexical;
pub mod synonyms;
pub mod tokenizer;

pub use exact::{is_exact_candidate, search_exact};
pub use fusion::{extract_snippet, format_candidate, fuse_and_rerank, FusedCandidate};
pub use lexical::{ChunkHit, LexicalIndex};
pub use tokenizer::{split_identifier, CodeTokenizer};

use anyhow::Result;
use scout_core::Item;
use scout_pack::budget::select;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use std::path::Path;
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
    search_with_components_scoped(root, store, lexical, query, limit, budget, force_regex, None)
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
    let trace = std::env::var("SCOUT_TRACE").is_ok();
    let started = Instant::now();
    let mut hit_lists = Vec::new();
    let mut lex_files = Vec::new();

    let (resolved_prefix, _) = if let Some(sc) = scope {
        scout_code::resolve_scope(root, sc)
    } else {
        (String::new(), None)
    };

    // 1. Lexical search
    let t_lex = Instant::now();
    let fetch_limit = if scope.is_some() { limit * 4 } else { limit };
    if let Ok(mut lex_hits) = lexical.search(query, fetch_limit) {
        if let Some(sc) = scope {
            lex_hits.retain(|h| scout_code::matches_scope(&h.path, sc, Some(&resolved_prefix)));
        }
        if !lex_hits.is_empty() {
            for h in &lex_hits {
                lex_files.push(h.path.clone());
            }
            hit_lists.push(lex_hits);
        }
    }
    if trace {
        eprintln!("[SCOUT_TRACE] lexical search: {:.2}ms", t_lex.elapsed().as_secs_f64() * 1000.0);
    }

    // 2. Exact search if query looks like identifier, path, regex, or forced, or lexical produced no hits
    let t_exact = Instant::now();
    if is_exact_candidate(query, force_regex) || hit_lists.is_empty() {
        if let Ok(mut exact_hits) = search_exact(root, store.conn(), query, force_regex, fetch_limit, Some(&lex_files)) {
            if let Some(sc) = scope {
                exact_hits.retain(|h| scout_code::matches_scope(&h.path, sc, Some(&resolved_prefix)));
            }
            if !exact_hits.is_empty() {
                hit_lists.push(exact_hits);
            }
        }
    }
    if trace {
        eprintln!("[SCOUT_TRACE] exact search: {:.2}ms", t_exact.elapsed().as_secs_f64() * 1000.0);
    }

    // 3. RRF + MMR
    let t_fuse = Instant::now();
    let mut fused = fuse_and_rerank(&hit_lists, limit, 0.7);
    if let Some(sc) = scope {
        fused.retain(|c| scout_code::matches_scope(&c.hit.path, sc, Some(&resolved_prefix)));
    }
    if trace {
        eprintln!("[SCOUT_TRACE] fuse & rerank: {:.2}ms", t_fuse.elapsed().as_secs_f64() * 1000.0);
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
        eprintln!("[SCOUT_TRACE] format candidates: {:.2}ms", t_fmt.elapsed().as_secs_f64() * 1000.0);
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
    let keep = select(&candidates, budget);
    let packed_tokens: usize = candidates
        .iter()
        .zip(keep.iter())
        .filter_map(|(cand, &kept)| if kept { Some(cand.tokens) } else { None })
        .sum();
    let mut flags = keep.into_iter();
    items.retain(|_| flags.next().unwrap_or(false));
    if trace {
        eprintln!("[SCOUT_TRACE] budget packing: {:.2}ms", t_pack.elapsed().as_secs_f64() * 1000.0);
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
    let trace = std::env::var("SCOUT_TRACE").is_ok();
    let t0 = Instant::now();
    let store = Store::open(root)?;
    if trace {
        eprintln!("[SCOUT_TRACE] Store::open: {:.2}ms", t0.elapsed().as_secs_f64() * 1000.0);
    }
    let t1 = Instant::now();
    let lexical = LexicalIndex::open_or_create(root)?;
    if trace {
        eprintln!("[SCOUT_TRACE] LexicalIndex::open_or_create: {:.2}ms", t1.elapsed().as_secs_f64() * 1000.0);
    }
    search_with_components_scoped(root, &store, &lexical, query, limit, budget, force_regex, scope)
}
