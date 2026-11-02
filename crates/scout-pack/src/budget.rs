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

/// Joins `lines` (already in priority order, header first) into text of at most `budget`
/// tokens. Leading lines are kept while they fit; when any are dropped a one-line marker
/// naming how many is appended, and the marker itself is counted against the budget. A
/// budget too small for even the marker yields the longest fitting prefix of the first line.
pub fn fit_lines(lines: &[String], budget: usize) -> String {
    let total: usize = lines.iter().map(|l| crate::tokens::count(l) + 1).sum();
    if total <= budget {
        return join_lines(lines);
    }
    let mut kept = 0usize;
    let mut used = 0usize;
    let reserve = crate::tokens::count("... 000000 more line(s) over budget") + 1;
    for l in lines {
        let cost = crate::tokens::count(l) + 1;
        if used + cost + reserve > budget {
            break;
        }
        used += cost;
        kept += 1;
    }
    if kept == 0 {
        let mut head: String = lines.first().cloned().unwrap_or_default();
        while !head.is_empty() && crate::tokens::count(&head) > budget {
            head.pop();
        }
        return head;
    }
    let mut out = join_lines(&lines[..kept]);
    out.push_str(&format!(
        "... {} more line(s) over budget\n",
        lines.len() - kept
    ));
    out
}

fn join_lines(lines: &[String]) -> String {
    let mut out = String::new();
    for l in lines {
        out.push_str(l);
        out.push('\n');
    }
    out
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
    fn fit_lines_respects_budget_and_marks_drops() {
        let lines: Vec<String> = (0..40)
            .map(|i| format!("line number {i} with words"))
            .collect();
        let out = fit_lines(&lines, 60);
        assert!(crate::tokens::count(&out) <= 60, "{out}");
        assert!(out.starts_with("line number 0"));
        assert!(out.contains("more line(s) over budget"));
        let whole = fit_lines(&lines[..2], 500);
        assert_eq!(
            whole,
            "line number 0 with words\nline number 1 with words\n"
        );
        assert!(crate::tokens::count(&fit_lines(&lines, 3)) <= 3);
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
