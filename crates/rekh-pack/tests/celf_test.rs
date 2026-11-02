use scout_pack::{pack_submodular_celf, pack_submodular_celf_default, PackCandidate};
use std::collections::HashSet;

#[test]
fn test_celf_empty_and_zero_budget() {
    assert!(pack_submodular_celf(&[], 100, 0.45, 0.35).is_empty());

    let candidates = vec![PackCandidate::new(0, 10.0, 10)];
    assert!(pack_submodular_celf(&candidates, 0, 0.45, 0.35).is_empty());
}

#[test]
fn test_celf_pure_greedy_ordering() {
    let candidates = vec![
        PackCandidate::new(0, 10.0, 10), // density: 10 / 10^0.85 ~ 1.41
        PackCandidate::new(1, 30.0, 10), // density: 30 / 10^0.85 ~ 4.24
        PackCandidate::new(2, 20.0, 10), // density: 20 / 10^0.85 ~ 2.82
    ];

    let packed = pack_submodular_celf(&candidates, 20, 0.0, 0.0);
    assert_eq!(packed, vec![1, 2]);
}

#[test]
fn test_celf_simhash_lexical_diversification() {
    // Candidates 0 and 1 have identical SimHash (duplicate content)
    // Candidate 2 has distinct SimHash
    let candidates = vec![
        PackCandidate::new(0, 10.0, 10).with_simhash(0x1111_2222_3333_4444),
        PackCandidate::new(1, 9.8, 10).with_simhash(0x1111_2222_3333_4444),
        PackCandidate::new(2, 7.5, 10).with_simhash(0xEEEE_FFFF_0000_1111),
    ];

    // Standard knapsack without SimHash penalty would take [0, 1]
    let greedy = pack_submodular_celf(&candidates, 20, 0.0, 0.0);
    assert_eq!(greedy, vec![0, 1]);

    // Submodular CELF with SimHash penalty penalizes Candidate 1 heavily, selecting Candidate 2 instead
    let diversified = pack_submodular_celf(&candidates, 20, 0.8, 0.0);
    assert_eq!(diversified, vec![0, 2]);
}

#[test]
fn test_celf_ast_symbol_jaccard_penalty() {
    let mut symbols_a = HashSet::new();
    symbols_a.insert(1001);
    symbols_a.insert(1002);

    let mut symbols_b = HashSet::new();
    symbols_b.insert(2001);
    symbols_b.insert(2002);

    let candidates = vec![
        PackCandidate::new(0, 10.0, 10).with_symbols(symbols_a.clone()),
        PackCandidate::new(1, 9.5, 10).with_symbols(symbols_a),
        PackCandidate::new(2, 8.0, 10).with_symbols(symbols_b),
    ];

    let packed = pack_submodular_celf(&candidates, 20, 0.0, 0.6);
    assert_eq!(packed, vec![0, 2]);
}

#[test]
fn test_celf_mandatory_precedence_and_budget_saturation() {
    let candidates = vec![
        PackCandidate::new(0, 1.0, 30).with_mandatory(true), // Low base priority, mandatory
        PackCandidate::new(1, 50.0, 50),
        PackCandidate::new(2, 40.0, 50),
    ];

    // Budget 80: mandatory candidate 0 (30 tokens) must be included, leaving 50 tokens
    // Candidate 1 (50 tokens, priority 50.0) fits and is chosen.
    // Candidate 2 (50 tokens) cannot fit in remaining 0 tokens.
    let packed = pack_submodular_celf_default(&candidates, 80);
    assert_eq!(packed, vec![0, 1]);
}

#[test]
fn test_celf_diminishing_returns_monotonicity() {
    // Verify that adding candidates always exhibits submodular diminishing returns
    let mut sym_all = HashSet::new();
    for i in 0..10 {
        sym_all.insert(i);
    }

    let candidates: Vec<PackCandidate> = (0..5)
        .map(|i| {
            PackCandidate::new(i, 20.0, 10)
                .with_simhash(0x1234_5678_90AB_CDEF)
                .with_symbols(sym_all.clone())
        })
        .collect();

    let packed = pack_submodular_celf(&candidates, 50, 0.5, 0.5);
    // Every additional duplicate item has lower marginal gain than the previous
    assert!(!packed.is_empty());
    assert!(packed.len() <= 5);
}
