use std::cmp::Ordering;
use std::collections::BinaryHeap;
use xxhash_rust::xxh3::xxh3_64;

#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub tokens: usize,
    pub score: f32,
    pub pinned: bool,
}

#[derive(Debug, Clone)]
pub struct SubmodularCandidate {
    pub tokens: usize,
    pub score: f32,
    pub pinned: bool,
    /// Feature hashes for computing pairwise overlap penalty (e.g. file path, AST symbols, n-grams)
    pub features: Vec<u64>,
}

impl From<Candidate> for SubmodularCandidate {
    fn from(c: Candidate) -> Self {
        Self {
            tokens: c.tokens,
            score: c.score,
            pinned: c.pinned,
            features: Vec::new(),
        }
    }
}

/// Helper to generate feature hashes from text and an optional file path.
pub fn extract_features(text: &str, file: Option<&str>) -> Vec<u64> {
    let mut features = Vec::new();
    if let Some(f) = file {
        features.push(xxh3_64(f.as_bytes()));
    }
    // Tokenize words and generate word hashes
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() > 2)
        .collect();

    for w in &words {
        features.push(xxh3_64(w.as_bytes()));
    }
    features.sort_unstable();
    features.dedup();
    features
}

/// Chooses which candidates fit in `budget` tokens. Pinned candidates are taken first,
/// in order; the rest go by value density (score per token), the classic greedy
/// approximation of 0/1 knapsack. The total of kept tokens never exceeds `budget`.
pub fn select(cands: &[Candidate], budget: usize) -> Vec<bool> {
    let mut keep = vec![false; cands.len()];
    let mut used = 0usize;

    for (i, c) in cands.iter().enumerate().filter(|(_, c)| c.pinned) {
        if used + c.tokens <= budget {
            keep[i] = true;
            used += c.tokens;
        }
    }

    let mut rest: Vec<usize> = (0..cands.len()).filter(|&i| !cands[i].pinned).collect();
    rest.sort_by(|&a, &b| density(&cands[b]).total_cmp(&density(&cands[a])));
    for i in rest {
        if used + cands[i].tokens <= budget {
            keep[i] = true;
            used += cands[i].tokens;
        }
    }
    keep
}

#[derive(Debug, PartialEq)]
struct HeapEntry {
    density: f32,
    index: usize,
    iteration: usize,
}

impl Eq for HeapEntry {}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.density
            .partial_cmp(&other.density)
            .unwrap_or(Ordering::Equal)
    }
}

/// Cost-Effective Lazy Forward (CELF) greedy submodular knapsack selection.
/// Penalizes semantic and structural redundancy between selected items.
pub fn select_submodular(cands: &[SubmodularCandidate], budget: usize, lambda: f32) -> Vec<bool> {
    let mut keep = vec![false; cands.len()];
    let mut used = 0usize;
    let mut selected_indices = Vec::new();

    // 1. Pinned items are selected first
    for (i, c) in cands.iter().enumerate().filter(|(_, c)| c.pinned) {
        if used + c.tokens <= budget {
            keep[i] = true;
            used += c.tokens;
            selected_indices.push(i);
        }
    }

    // 2. Build initial CELF max-heap for remaining candidates
    let mut heap = BinaryHeap::new();
    for (i, c) in cands.iter().enumerate() {
        if !c.pinned {
            let dens = c.score / c.tokens.max(1) as f32;
            heap.push(HeapEntry {
                density: dens,
                index: i,
                iteration: 0,
            });
        }
    }

    // 3. CELF Lazy evaluations
    let mut iteration = 0;
    while let Some(top) = heap.pop() {
        let i = top.index;
        let cand = &cands[i];

        if used + cand.tokens > budget {
            continue;
        }

        if top.iteration == iteration {
            // Lazy evaluation guarantee: this entry has the highest current marginal density
            keep[i] = true;
            used += cand.tokens;
            selected_indices.push(i);
            iteration += 1;
        } else {
            // Recompute marginal gain taking overlap penalty into account
            let mut total_overlap = 0.0f32;
            if lambda > 0.0 && !cand.features.is_empty() {
                for &sel_idx in &selected_indices {
                    let sel_cand = &cands[sel_idx];
                    let sim = jaccard_similarity(&cand.features, &sel_cand.features);
                    total_overlap += sim;
                }
            }

            let marginal_gain = (cand.score - lambda * total_overlap).max(0.01);
            let new_density = marginal_gain / cand.tokens.max(1) as f32;

            heap.push(HeapEntry {
                density: new_density,
                index: i,
                iteration,
            });
        }
    }

    keep
}

fn jaccard_similarity(a: &[u64], b: &[u64]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut i = 0;
    let mut j = 0;
    let mut intersection = 0usize;

    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
            Ordering::Equal => {
                intersection += 1;
                i += 1;
                j += 1;
            }
        }
    }

    let union = a.len() + b.len() - intersection;
    if union == 0 {
        0.0
    } else {
        (intersection as f32) / (union as f32)
    }
}

fn density(c: &Candidate) -> f32 {
    c.score / c.tokens.max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn cand(tokens: usize, score: f32, pinned: bool) -> Candidate {
        Candidate {
            tokens,
            score,
            pinned,
        }
    }

    #[test]
    fn prefers_pinned_then_density() {
        let cands = [
            cand(5, 1.0, false),
            cand(4, 0.0, true),
            cand(2, 10.0, false),
        ];
        assert_eq!(select(&cands, 6), vec![false, true, true]);
    }

    #[test]
    fn submodular_penalizes_redundant_items() {
        // Item 0: unique topic A (features [10, 20])
        // Item 1: duplicate topic A (features [10, 20])
        // Item 2: unique topic B (features [30, 40])
        let cands = vec![
            SubmodularCandidate {
                tokens: 10,
                score: 10.0,
                pinned: false,
                features: vec![10, 20],
            },
            SubmodularCandidate {
                tokens: 10,
                score: 9.5,
                pinned: false,
                features: vec![10, 20],
            },
            SubmodularCandidate {
                tokens: 10,
                score: 8.0,
                pinned: false,
                features: vec![30, 40],
            },
        ];
        // Budget 20 allows selecting 2 items out of 3.
        // Standard knapsack would greedily take Item 0 and Item 1 (redundant).
        // Submodular CELF with lambda=5.0 penalizes Item 1 so Item 2 is preferred for diversity!
        let keep = select_submodular(&cands, 20, 5.0);
        assert_eq!(keep, vec![true, false, true]);
    }

    proptest! {
        #[test]
        fn never_exceeds_budget(
            items in prop::collection::vec((0usize..500, 0f32..100.0, any::<bool>()), 0..60),
            budget in 0usize..3000,
        ) {
            let cands: Vec<_> = items.iter().map(|&(t, s, p)| cand(t, s, p)).collect();
            let keep = select(&cands, budget);
            let used: usize = cands.iter().zip(&keep).filter(|(_, k)| **k).map(|(c, _)| c.tokens).sum();
            prop_assert!(used <= budget);
        }
    }
}
