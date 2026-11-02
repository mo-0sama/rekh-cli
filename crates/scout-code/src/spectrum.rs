//! Hybrid Ochiai spectrum fault localization.
//!
//! Score(s) = ochiai(s) * (1 + 0.50 [s in backward slice]) * (1 + 0.35 [s in git diff]) with
//! `ochiai(s) = ef / sqrt(NF * (ef + ep))`. Here `NF = ef + nf` is the failing-run count, so the
//! denominator is positive whenever `ef >= 1`; statements no failing run executed score 0 and are
//! never ranked. Ordering is total and deterministic: score descending, then `(file, line)`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Multiplier bonus for statements inside the backward slice of the failure.
pub const SLICE_BOOST: f64 = 0.50;
/// Multiplier bonus for statements touched by the uncommitted diff.
pub const DIFF_BOOST: f64 = 0.35;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StatementLoc {
    pub file: PathBuf,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedSuspect {
    pub loc: StatementLoc,
    pub ochiai_base: f64,
    pub final_score: f64,
    pub executed_by_failing: usize,
    pub executed_by_passing: usize,
    pub in_backward_slice: bool,
    pub in_git_diff: bool,
}

/// Ochiai coefficient for a statement; `0.0` when it is undefined (no failing runs, or the
/// statement was executed by nothing).
pub fn ochiai(ef: usize, ep: usize, total_failing: usize) -> f64 {
    if ef == 0 || total_failing == 0 {
        return 0.0;
    }
    let denom = ((total_failing as f64) * ((ef + ep) as f64)).sqrt();
    if denom <= 1e-9 {
        return 0.0;
    }
    ef as f64 / denom
}

/// Ranks statements by the hybrid score and returns at most `top_k` of them.
pub fn rank_ochiai_suspects(
    failing_spectra: &[HashSet<StatementLoc>],
    passing_spectra: &[HashSet<StatementLoc>],
    backward_slice_set: &HashSet<StatementLoc>,
    git_diff_set: &HashSet<StatementLoc>,
    top_k: usize,
) -> Vec<RankedSuspect> {
    let total_failing = failing_spectra.len();
    if total_failing == 0 || top_k == 0 {
        return Vec::new();
    }

    let mut ef_counts: HashMap<&StatementLoc, usize> = HashMap::new();
    for run in failing_spectra {
        for loc in run {
            *ef_counts.entry(loc).or_insert(0) += 1;
        }
    }

    // Only statements some failing run executed can score, so only those need ep counts.
    let mut ep_counts: HashMap<&StatementLoc, usize> = HashMap::new();
    for run in passing_spectra {
        for loc in run {
            if let Some((key, _)) = ef_counts.get_key_value(loc) {
                *ep_counts.entry(key).or_insert(0) += 1;
            }
        }
    }

    let mut suspects: Vec<RankedSuspect> = ef_counts
        .into_iter()
        .map(|(loc, ef)| {
            let ep = ep_counts.get(loc).copied().unwrap_or(0);
            let base = ochiai(ef, ep, total_failing);
            let in_slice = backward_slice_set.contains(loc);
            let in_diff = git_diff_set.contains(loc);
            let slice_boost = if in_slice { 1.0 + SLICE_BOOST } else { 1.0 };
            let diff_boost = if in_diff { 1.0 + DIFF_BOOST } else { 1.0 };
            RankedSuspect {
                loc: loc.clone(),
                ochiai_base: base,
                final_score: base * slice_boost * diff_boost,
                executed_by_failing: ef,
                executed_by_passing: ep,
                in_backward_slice: in_slice,
                in_git_diff: in_diff,
            }
        })
        .filter(|s| s.final_score > 0.0)
        .collect();

    suspects.sort_by(|a, b| {
        b.final_score
            .total_cmp(&a.final_score)
            .then_with(|| a.loc.cmp(&b.loc))
    });
    suspects.truncate(top_k);
    suspects
}

/// Statements of `lines` in `file` as locations.
pub fn locs_from_lines(file: &Path, lines: &[usize]) -> HashSet<StatementLoc> {
    lines
        .iter()
        .map(|&line| StatementLoc {
            file: file.to_path_buf(),
            line,
        })
        .collect()
}

/// The covered statements that fall inside the diff's changed-line ranges (inclusive on both
/// ends, the `parse_diff_ranges` convention). Restricting to covered
/// statements keeps the set small however large the diff is.
pub fn locs_in_ranges(
    covered: &HashSet<StatementLoc>,
    ranges: &BTreeMap<PathBuf, Vec<Range<usize>>>,
) -> HashSet<StatementLoc> {
    covered
        .iter()
        .filter(|loc| {
            ranges
                .get(&loc.file)
                .is_some_and(|rs| rs.iter().any(|r| loc.line >= r.start && loc.line <= r.end))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loc(line: usize) -> StatementLoc {
        StatementLoc {
            file: PathBuf::from("src/calc.rs"),
            line,
        }
    }

    #[test]
    fn test_ochiai_ranks_faulty_branch_above_shared_setup_lines() {
        let (setup, buggy, healthy) = (loc(10), loc(24), loc(30));
        let failing = vec![HashSet::from([setup.clone(), buggy.clone()])];
        let passing = vec![
            HashSet::from([setup.clone(), healthy.clone()]),
            HashSet::from([setup.clone(), healthy.clone()]),
        ];
        let slice = HashSet::from([buggy.clone()]);
        let diff = HashSet::from([buggy.clone()]);

        let ranked = rank_ochiai_suspects(&failing, &passing, &slice, &diff, 5);
        assert_eq!(ranked[0].loc, buggy);
        assert!((ranked[0].ochiai_base - 1.0).abs() < 1e-6);
        assert!((ranked[0].final_score - 1.5 * 1.35).abs() < 1e-9);
        assert!(ranked[0].final_score > ranked[1].final_score * 2.0);
        assert_eq!(ranked.len(), 2, "never-failing statements are not ranked");
    }

    #[test]
    fn edge_cases_have_no_zero_denominators() {
        let none = HashSet::new();
        assert!(rank_ochiai_suspects(&[], &[HashSet::from([loc(1)])], &none, &none, 5).is_empty());
        let failing = vec![HashSet::from([loc(1)])];
        assert!(rank_ochiai_suspects(&failing, &[], &none, &none, 0).is_empty());
        // No passing runs: every failing-executed statement scores exactly 1.
        let r = rank_ochiai_suspects(&failing, &[], &none, &none, 5);
        assert_eq!(r.len(), 1);
        assert!((r[0].ochiai_base - 1.0).abs() < 1e-12);
        // An empty failing spectrum (failing run executed nothing) ranks nothing.
        assert!(rank_ochiai_suspects(&[HashSet::new()], &[], &none, &none, 5).is_empty());
        assert_eq!(ochiai(0, 3, 2), 0.0);
        assert_eq!(ochiai(1, 0, 0), 0.0);
    }

    #[test]
    fn ties_break_by_location_and_ordering_is_stable() {
        let none = HashSet::new();
        let failing = vec![HashSet::from([loc(9), loc(3), loc(5), loc(7)])];
        let a = rank_ochiai_suspects(&failing, &[], &none, &none, 10);
        let lines: Vec<usize> = a.iter().map(|s| s.loc.line).collect();
        assert_eq!(lines, vec![3, 5, 7, 9]);
        for _ in 0..20 {
            let b = rank_ochiai_suspects(&failing, &[], &none, &none, 10);
            assert_eq!(
                b.iter().map(|s| s.loc.clone()).collect::<Vec<_>>(),
                a.iter().map(|s| s.loc.clone()).collect::<Vec<_>>()
            );
        }
        assert_eq!(
            rank_ochiai_suspects(&failing, &[], &none, &none, 2).len(),
            2
        );
    }

    #[test]
    fn partial_failing_coverage_lowers_score() {
        let none = HashSet::new();
        // Two failing runs; line 1 in both, line 2 in only one, line 1 also passes once.
        let failing = vec![HashSet::from([loc(1), loc(2)]), HashSet::from([loc(1)])];
        let passing = vec![HashSet::from([loc(1)])];
        let r = rank_ochiai_suspects(&failing, &passing, &none, &none, 5);
        let by = |l| r.iter().find(|s| s.loc.line == l).unwrap();
        assert!((by(1).ochiai_base - 2.0 / (2.0f64 * 3.0).sqrt()).abs() < 1e-12);
        assert!((by(2).ochiai_base - 1.0 / (2.0f64 * 1.0).sqrt()).abs() < 1e-12);
    }

    #[test]
    fn diff_ranges_restrict_to_covered_statements() {
        let covered = HashSet::from([loc(4), loc(5), loc(8)]);
        let mut ranges = BTreeMap::new();
        ranges.insert(PathBuf::from("src/calc.rs"), vec![3..4, 20..30]);
        let got = locs_in_ranges(&covered, &ranges);
        assert_eq!(got, HashSet::from([loc(4)]));
    }
}
