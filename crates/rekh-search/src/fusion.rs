use crate::lexical::ChunkHit;
use scout_core::{Item, Provenance};
use scout_pack::simhash::{distance, simhash};
use scout_store::Store;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct FusedCandidate {
    pub hit: ChunkHit,
    pub fused_score: f64,
    pub simhash: u64,
}

/// Combine multiple ranked hit lists using Reciprocal Rank Fusion, then rerank with MMR (λ = 0.7).
pub fn fuse_and_rerank(lists: &[Vec<ChunkHit>], limit: usize, lambda: f64) -> Vec<FusedCandidate> {
    // 1. RRF: key is (path, line_start, line_end)
    let mut candidate_map: HashMap<(String, u32, u32), (ChunkHit, f64)> = HashMap::new();

    for list in lists {
        for (rank, hit) in list.iter().enumerate() {
            let key = (hit.path.clone(), hit.line_start, hit.line_end);
            let rrf_inc = 1.0 / (60.0 + rank as f64);
            let entry = candidate_map
                .entry(key)
                .or_insert_with(|| (hit.clone(), 0.0));
            entry.1 += rrf_inc;
        }
    }

    if candidate_map.is_empty() {
        return Vec::new();
    }

    let mut candidates: Vec<FusedCandidate> = candidate_map
        .into_values()
        .map(|(hit, score)| {
            let hash = simhash(&hit.chunk_text);
            FusedCandidate {
                hit,
                fused_score: score,
                simhash: hash,
            }
        })
        .collect();

    // Sort by fused_score descending
    candidates.sort_by(|a, b| {
        b.fused_score
            .partial_cmp(&a.fused_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let max_score = candidates[0].fused_score.max(1e-9);

    // 2. MMR selection
    let mut selected: Vec<FusedCandidate> = Vec::new();
    let mut remaining = candidates;

    while selected.len() < limit && !remaining.is_empty() {
        let mut best_idx = 0;
        let mut best_mmr = f64::NEG_INFINITY;

        for (i, cand) in remaining.iter().enumerate() {
            let norm_score = cand.fused_score / max_score;

            let max_sim = if selected.is_empty() {
                0.0
            } else {
                selected
                    .iter()
                    .map(|sel| similarity(cand, sel))
                    .fold(0.0f64, f64::max)
            };

            let mmr = lambda * norm_score - (1.0 - lambda) * max_sim;
            if mmr > best_mmr {
                best_mmr = mmr;
                best_idx = i;
            }
        }

        selected.push(remaining.remove(best_idx));
    }

    selected
}

fn similarity(a: &FusedCandidate, b: &FusedCandidate) -> f64 {
    if a.hit.path == b.hit.path {
        // High penalty for same file to enforce diversity across files
        0.85
    } else {
        let d = distance(a.simhash, b.simhash);
        (1.0 - (d as f64 / 64.0)).max(0.0)
    }
}

/// Format a FusedCandidate into a scored Scout Item with a <= 3-line snippet and handle.
pub fn format_candidate(cand: &FusedCandidate, query: &str, store: &Store) -> anyhow::Result<Item> {
    let hit = &cand.hit;
    let snippet = extract_snippet(&hit.chunk_text, hit.line_start, query);

    let handle = store.put(
        "code",
        &format!("{}:{}-{}", hit.path, hit.line_start, hit.line_end),
        hit.chunk_text.as_bytes(),
    )?;

    let header = if !hit.symbol.is_empty() {
        if !hit.signature.is_empty() {
            format!(
                "{}:{}-{}  {} {}\n  {}",
                hit.path, hit.line_start, hit.line_end, hit.kind, hit.symbol, hit.signature
            )
        } else {
            format!(
                "{}:{}-{}  {} {}",
                hit.path, hit.line_start, hit.line_end, hit.kind, hit.symbol
            )
        }
    } else {
        format!("{}:{}-{}", hit.path, hit.line_start, hit.line_end)
    };

    let text = format!("{header}\n{snippet}\n  [expand: {handle}]");
    let score = (cand.fused_score * 10.0) as f32;

    Ok(Item::new(text, score).with_source(Provenance::File {
        path: hit.path.clone(),
        line: Some(hit.line_start),
    }))
}

/// Extract up to 3 lines around the best matching line in chunk_text.
pub fn extract_snippet(chunk_text: &str, base_line: u32, query: &str) -> String {
    let lines: Vec<&str> = chunk_text.lines().collect();
    if lines.is_empty() {
        return String::new();
    }

    let q_terms: Vec<String> = query
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut best_line_idx = 0;
    let mut best_matches = 0;

    for (i, line) in lines.iter().enumerate() {
        let l_lower = line.to_ascii_lowercase();
        let matches = q_terms.iter().filter(|&t| l_lower.contains(t)).count();
        if matches > best_matches {
            best_matches = matches;
            best_line_idx = i;
        }
    }

    let start = best_line_idx.saturating_sub(1);
    let end = (best_line_idx + 2).min(lines.len());

    let mut out = String::new();
    for (idx, line) in lines[start..end].iter().enumerate() {
        let line_num = base_line + (start + idx) as u32;
        out.push_str(&format!("  {:4} | {}\n", line_num, line.trim_end()));
    }
    out.trim_end().to_string()
}
