use scout_index::Index;
use std::fs;
use std::time::Duration;
use tempfile::tempdir;

#[test]
fn test_index_budget_stops_early_and_reports_partial_coverage() {
    let td = tempdir().unwrap();
    let root = td.path();

    // Create 30 files
    for i in 0..30 {
        fs::write(
            root.join(format!("file_{}.rs", i)),
            format!("fn func_{}() {{}}", i),
        )
        .unwrap();
    }

    let index = Index::open(root).unwrap();

    // With zero duration budget, indexing should stop immediately
    let stats = index.refresh_budgeted(Some(Duration::ZERO)).unwrap();

    assert!(
        stats.incomplete,
        "Expected stats.incomplete to be true when budget is 0"
    );
    assert_eq!(stats.total_files, 30);
    assert!(stats.indexed_files < stats.total_files);

    // Running again without budget should complete all 30 files
    let full_stats = index.refresh_budgeted(None).unwrap();
    assert!(!full_stats.incomplete);
    assert_eq!(full_stats.total_files, 30);
    assert_eq!(full_stats.indexed_files, 30);
}
