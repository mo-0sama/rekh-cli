//! Cost-Effective Lazy Forward (CELF) Submodular Knapsack Packer.
//!
//! Provides `pack_submodular_celf` to maximize information diversity and AST symbol
//! coverage under a strict token budget.

use crate::budget::Candidate;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

/// Default penalty coefficient for 64-bit SimHash lexical near-duplicates.
pub const DEFAULT_LAMBDA_SIM: f64 = 0.45;

/// Default penalty coefficient for overlapping AST symbol sets.
pub const DEFAULT_LAMBDA_SYM: f64 = 0.35;

/// Maximum SimHash Hamming distance treated as a lexical near-duplicate.
/// The design plan specifies <= 2 bits; wider radii penalise merely-similar
/// text and made unrelated brief items compete with each other.
pub const NEAR_DUP_HAMMING: u32 = 2;

/// A candidate item available for packing into the token budget.
#[derive(Clone, Debug, PartialEq)]
pub struct PackCandidate {
    /// Unique identifier for this candidate (e.g. index, AST node ID, or chunk ID).
    pub id: usize,
    /// Base priority score p_i > 0 (e.g., diagnostic severity, relevance score).
    pub base_priority: f64,
    /// Token cost c_i in tokens.
    pub token_cost: usize,
    /// 64-bit SimHash of text content for near-duplicate detection.
    pub simhash: u64,
    /// Set of AST symbol IDs referenced or defined by this candidate.
    pub symbols: HashSet<u32>,
    /// Whether this candidate is mandatory (e.g., primary compiler error diagnostic).
    pub is_mandatory: bool,
}

impl PackCandidate {
    /// Constructs a basic candidate with default simhash and empty symbol set.
    pub fn new(id: usize, base_priority: f64, token_cost: usize) -> Self {
        Self {
            id,
            base_priority,
            token_cost,
            simhash: 0,
            symbols: HashSet::new(),
            is_mandatory: false,
        }
    }

    /// Sets the SimHash for lexical near-duplicate calculation.
    pub fn with_simhash(mut self, simhash: u64) -> Self {
        self.simhash = simhash;
        self
    }

    /// Sets the symbol set for AST overlap calculation.
    pub fn with_symbols(mut self, symbols: HashSet<u32>) -> Self {
        self.symbols = symbols;
        self
    }

    /// Sets whether the candidate is mandatory.
    pub fn with_mandatory(mut self, mandatory: bool) -> Self {
        self.is_mandatory = mandatory;
        self
    }
}

/// Internal priority queue entry for lazy submodular evaluation.
#[derive(Clone, Debug)]
struct CelfHeapEntry {
    candidate_idx: usize,
    density: f64,
    eval_step: usize,
}

impl PartialEq for CelfHeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.density.to_bits() == other.density.to_bits()
            && self.candidate_idx == other.candidate_idx
    }
}

impl Eq for CelfHeapEntry {}

impl PartialOrd for CelfHeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CelfHeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.density
            .partial_cmp(&other.density)
            .unwrap_or(Ordering::Equal)
            .then_with(|| other.candidate_idx.cmp(&self.candidate_idx))
    }
}

/// Packs candidates into `budget` tokens using Cost-Effective Lazy Forward (CELF) submodular optimization.
///
/// Returns indices of chosen candidates in `candidates` slice. Mandatory items that fit within
/// `budget` are packed first, and subsequent candidates are selected lazily by diminishing marginal density.
pub fn pack_submodular_celf(
    candidates: &[PackCandidate],
    budget: usize,
    lambda_sim: f64,
    lambda_sym: f64,
) -> Vec<usize> {
    if candidates.is_empty() || budget == 0 {
        return Vec::new();
    }

    let lambda_sim = lambda_sim.max(0.0);
    let lambda_sym = lambda_sym.max(0.0);

    let mut selected: Vec<usize> = Vec::new();
    let mut used_tokens = 0usize;
    let mut heap = BinaryHeap::with_capacity(candidates.len());

    // 1. Pack mandatory items first (e.g. top build error) if they fit within budget
    for (idx, c) in candidates.iter().enumerate() {
        if c.is_mandatory {
            if used_tokens + c.token_cost <= budget {
                selected.push(idx);
                used_tokens += c.token_cost;
            }
        } else if c.token_cost <= budget && c.base_priority > 0.0 && !c.base_priority.is_nan() {
            let cost_factor = (c.token_cost.max(1) as f64).powf(0.85);
            let density = c.base_priority / cost_factor;
            heap.push(CelfHeapEntry {
                candidate_idx: idx,
                density,
                eval_step: 0,
            });
        }
    }

    // 2. CELF Lazy Forward Selection Loop
    while let Some(mut top) = heap.pop() {
        let cand = &candidates[top.candidate_idx];
        if used_tokens + cand.token_cost > budget {
            continue;
        }

        // If `top` was evaluated at the current state of `selected`, it is guaranteed optimal!
        if top.eval_step == selected.len() {
            selected.push(top.candidate_idx);
            used_tokens += cand.token_cost;
            continue;
        }

        // Recompute marginal gain taking overlap penalty against all selected items into account
        let mut penalty = 0.0;
        for &sel_idx in &selected {
            let sel = &candidates[sel_idx];

            let sim_score = if lambda_sim > 0.0 {
                let hamming_dist = (cand.simhash ^ sel.simhash).count_ones();
                if hamming_dist <= NEAR_DUP_HAMMING {
                    1.0 - (hamming_dist as f64 / (NEAR_DUP_HAMMING + 1) as f64)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            let sym_overlap =
                if lambda_sym > 0.0 && !cand.symbols.is_empty() && !sel.symbols.is_empty() {
                    let inter = cand.symbols.intersection(&sel.symbols).count() as f64;
                    let union = (cand.symbols.len() + sel.symbols.len()) as f64 - inter;
                    inter / union.max(1.0)
                } else {
                    0.0
                };

            let min_p = cand.base_priority.min(sel.base_priority);
            penalty += (lambda_sim * sim_score + lambda_sym * sym_overlap) * min_p;
        }

        let new_gain = (cand.base_priority - penalty).max(0.0);
        if new_gain <= 1e-6 {
            continue;
        }

        let cost_factor = (cand.token_cost.max(1) as f64).powf(0.85);
        top.density = new_gain / cost_factor;
        top.eval_step = selected.len();

        // Fast-path: if `top.density` is still >= the next best candidate in heap, select immediately
        if heap.peek().is_none_or(|next| top.density >= next.density) {
            selected.push(top.candidate_idx);
            used_tokens += cand.token_cost;
        } else {
            heap.push(top);
        }
    }

    selected
}

/// Budget selection with redundancy penalties, used by brief and compress.
///
/// Wraps [`pack_submodular_celf`] for the `(Candidate, text)` shape callers have: pinned
/// candidates become mandatory, scores become base priorities (floored so zero-score
/// items stay eligible), and the SimHash of `texts[i]` drives the near-duplicate penalty.
/// Returns keep-flags aligned with `cands`; kept tokens never exceed `budget`.
pub fn select_diverse(cands: &[Candidate], texts: &[&str], budget: usize) -> Vec<bool> {
    debug_assert_eq!(cands.len(), texts.len());
    let packed: Vec<PackCandidate> = cands
        .iter()
        .zip(texts)
        .enumerate()
        .map(|(i, (c, t))| {
            PackCandidate::new(i, f64::from(c.score).max(1e-3), c.tokens)
                .with_simhash(crate::simhash::simhash(t))
                .with_mandatory(c.pinned)
        })
        .collect();
    let mut keep = vec![false; cands.len()];
    for i in pack_submodular_celf_default(&packed, budget) {
        keep[i] = true;
    }
    keep
}

/// Convenience wrapper using standard default penalties (`lambda_sim = 0.45`, `lambda_sym = 0.35`).
pub fn pack_submodular_celf_default(candidates: &[PackCandidate], budget: usize) -> Vec<usize> {
    pack_submodular_celf(candidates, budget, DEFAULT_LAMBDA_SIM, DEFAULT_LAMBDA_SYM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_marginal_gain_ordering_simple() {
        let candidates = vec![
            PackCandidate::new(0, 10.0, 10), // density ~ 1.41
            PackCandidate::new(1, 25.0, 10), // density ~ 3.53
            PackCandidate::new(2, 5.0, 10),  // density ~ 0.70
        ];
        // Budget 20 allows selecting 2 items
        let selected = pack_submodular_celf(&candidates, 20, 0.0, 0.0);
        assert_eq!(selected, vec![1, 0]);
    }

    #[test]
    fn test_submodular_simhash_penalty_degradation() {
        let candidates = vec![
            PackCandidate::new(0, 10.0, 10).with_simhash(0xAAAA_AAAA_AAAA_AAAA),
            PackCandidate::new(1, 9.5, 10).with_simhash(0xAAAA_AAAA_AAAA_AAAA),
            PackCandidate::new(2, 8.0, 10).with_simhash(0x5555_5555_5555_5555),
        ];

        // Without penalty (lambda_sim = 0.0), standard knapsack takes [0, 1]
        let greedy = pack_submodular_celf(&candidates, 20, 0.0, 0.0);
        assert_eq!(greedy, vec![0, 1]);

        // With CELF penalty (lambda_sim = 0.8), Candidate 1 is penalized after Candidate 0 is chosen:
        let diversified = pack_submodular_celf(&candidates, 20, 0.8, 0.0);
        assert_eq!(diversified, vec![0, 2]);
    }

    #[test]
    fn test_submodular_symbol_overlap_penalty() {
        let mut sym_a = HashSet::new();
        sym_a.insert(101);
        sym_a.insert(102);

        let mut sym_b = HashSet::new();
        sym_b.insert(201);
        sym_b.insert(202);

        let candidates = vec![
            PackCandidate::new(0, 10.0, 10).with_symbols(sym_a.clone()),
            PackCandidate::new(1, 9.0, 10).with_symbols(sym_a.clone()), // duplicate symbol set
            PackCandidate::new(2, 8.0, 10).with_symbols(sym_b.clone()), // novel symbol set
        ];

        let selected = pack_submodular_celf(&candidates, 20, 0.0, 0.5);
        assert_eq!(selected, vec![0, 2]);
    }

    #[test]
    fn test_mandatory_items_packed_first() {
        let candidates = vec![
            PackCandidate::new(0, 1.0, 50).with_mandatory(true), // Low priority, mandatory
            PackCandidate::new(1, 100.0, 50),                    // High priority, optional
            PackCandidate::new(2, 50.0, 50),                     // Medium priority, optional
        ];

        let selected = pack_submodular_celf(&candidates, 100, 0.45, 0.35);
        assert_eq!(selected, vec![0, 1]);
    }

    #[test]
    fn test_mandatory_item_exceeding_budget_is_skipped() {
        let candidates = vec![
            PackCandidate::new(0, 1.0, 150).with_mandatory(true), // Cannot fit in budget 100
            PackCandidate::new(1, 50.0, 50),
            PackCandidate::new(2, 40.0, 50),
        ];

        let selected = pack_submodular_celf(&candidates, 100, 0.45, 0.35);
        assert_eq!(selected, vec![1, 2]);
    }

    #[test]
    fn test_budget_hard_limit_enforced() {
        let candidates = vec![
            PackCandidate::new(0, 10.0, 40),
            PackCandidate::new(1, 10.0, 40),
            PackCandidate::new(2, 10.0, 40),
        ];

        let selected = pack_submodular_celf(&candidates, 90, 0.0, 0.0);
        let total_cost: usize = selected.iter().map(|&i| candidates[i].token_cost).sum();
        assert!(total_cost <= 90);
        assert_eq!(selected.len(), 2);
    }

    #[test]
    fn test_zero_budget_and_empty_candidates() {
        let empty: Vec<PackCandidate> = Vec::new();
        assert!(pack_submodular_celf(&empty, 100, 0.45, 0.35).is_empty());

        let candidates = vec![PackCandidate::new(0, 10.0, 10)];
        assert!(pack_submodular_celf(&candidates, 0, 0.45, 0.35).is_empty());
    }

    #[test]
    fn test_zero_cost_candidate_handled_safely() {
        let candidates = vec![
            PackCandidate::new(0, 5.0, 0),
            PackCandidate::new(1, 10.0, 10),
        ];
        let selected = pack_submodular_celf(&candidates, 10, 0.45, 0.35);
        assert!(selected.contains(&0));
        assert!(selected.contains(&1));
    }
}
