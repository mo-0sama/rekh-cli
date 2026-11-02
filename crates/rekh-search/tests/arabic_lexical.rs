use scout_code::index_code;
use scout_index::Index;
use scout_search::LexicalIndex;
use scout_store::Store;
use std::fs;

fn build() -> (tempfile::TempDir, LexicalIndex) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/a.rs"),
        "pub fn load_all() -> usize {\n    // تحميل المكتبات الخارجية عند بدء التشغيل\n    3\n}\n",
    )
    .unwrap();
    Index::open(root).unwrap().refresh().unwrap();
    let store = Store::open(root).unwrap();
    index_code(&store, root).unwrap();
    let lex = LexicalIndex::open_or_create(root).unwrap();
    lex.build_index(&store, root).unwrap();
    (dir, lex)
}

#[test]
fn lexical_index_matches_arabic_inflections() {
    let (_d, lex) = build();
    for q in ["المكتبات", "مكتبة", "مكتبات", "مُكْتَبَة", "تحميل"]
    {
        let hits = lex.search(q, 10).unwrap();
        assert!(
            hits.iter().any(|h| h.path == "src/a.rs"),
            "query {q} found {:?}",
            hits.iter().map(|h| &h.path).collect::<Vec<_>>()
        );
    }
    assert!(lex.search("أسماء", 10).unwrap().is_empty());
}
