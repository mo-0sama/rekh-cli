#[derive(Debug, Clone, Copy)]
pub struct Candidate {
    pub tokens: usize,
    pub score: f32,
    pub pinned: bool,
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
