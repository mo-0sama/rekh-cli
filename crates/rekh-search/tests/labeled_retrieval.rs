use scout_code::index_code;
use scout_core::Provenance;
use scout_index::Index;
use scout_search::{search, LexicalIndex};
use scout_store::Store;
use serde::Deserialize;
use std::fs;

#[derive(Deserialize)]
struct TestCase {
    query: String,
    expected_file: String,
}

#[test]
#[ignore]
fn test_labeled_retrieval_on_repo() {
    let cwd = std::env::current_dir().unwrap();
    let root = scout_core::find_root(&cwd);

    // Ensure index is fresh
    let index = Index::open(&root).unwrap();
    index.refresh().unwrap();

    let store = Store::open(&root).unwrap();
    index_code(&store, &root).unwrap();

    let lex = LexicalIndex::open_or_create(&root).unwrap();
    lex.build_index(&store, &root).unwrap();

    let cases_json = fs::read_to_string("tests/queries.json").unwrap();
    let cases: Vec<TestCase> = serde_json::from_str(&cases_json).unwrap();

    let mut top3_hits = 0;
    for tc in &cases {
        let res = search(&root, &tc.query, 10, 2000, false).unwrap();
        let top3_files: Vec<String> = res
            .items
            .iter()
            .take(3)
            .filter_map(|it| match &it.source {
                Some(Provenance::File { path, .. }) => Some(path.clone()),
                _ => None,
            })
            .collect();

        let matched = top3_files
            .iter()
            .any(|f| f.ends_with(&tc.expected_file) || tc.expected_file.ends_with(f));
        if matched {
            top3_hits += 1;
            println!(
                "PASS: query '{}' -> found in top 3: {:?}",
                tc.query, top3_files
            );
        } else {
            println!(
                "FAIL: query '{}' -> expected '{}', got {:?}",
                tc.query, tc.expected_file, top3_files
            );
        }
    }

    println!("Labeled retrieval accuracy: {}/{}", top3_hits, cases.len());
    assert!(
        top3_hits >= 13,
        "Expected at least 13/15 queries in top 3, got {}/{}",
        top3_hits,
        cases.len()
    );
}
