use rekh_memory::{MemoryStore, RecallOptions, RememberOptions};
use std::time::Instant;

#[test]
fn test_recency_importance_ordering() {
    let store = MemoryStore::open_in_memory().unwrap();

    // Insert memory A: low importance, but fresh
    store
        .remember(RememberOptions {
            scope: "workspace".into(),
            kind: "semantic".into(),
            key: Some("low_imp".into()),
            content: "Architecture guideline for controllers".into(),
            tags: vec!["arch".into()],
            importance: 1.0,
        })
        .unwrap();

    // Insert memory B: high importance
    store
        .remember(RememberOptions {
            scope: "workspace".into(),
            kind: "semantic".into(),
            key: Some("high_imp".into()),
            content: "Architecture guideline for services".into(),
            tags: vec!["arch".into()],
            importance: 10.0,
        })
        .unwrap();

    let recalled = store
        .recall(RecallOptions {
            query: "Architecture".into(),
            limit: 10,
            budget: 1000,
            ..Default::default()
        })
        .unwrap();

    assert_eq!(recalled.len(), 2);
    // Higher importance item should rank first
    assert_eq!(recalled[0].key, "high_imp");
    assert_eq!(recalled[1].key, "low_imp");
}

#[test]
fn test_near_duplicate_merge() {
    let store = MemoryStore::open_in_memory().unwrap();

    // Base memory
    let mem1 = store
        .remember(RememberOptions {
            scope: "workspace".into(),
            kind: "semantic".into(),
            key: Some("dog1".into()),
            content: "The system architecture uses a clean layered design separating Domain, Application, Infrastructure and Presentation layers for scalability.".into(),
            tags: vec!["animal".into(), "fox".into()],
            importance: 2.0,
        })
        .unwrap();

    // Near-duplicate memory (same content submitted under a different key / different tags)
    let mem2 = store
        .remember(RememberOptions {
            scope: "workspace".into(),
            kind: "semantic".into(),
            key: Some("dog2".into()),
            content: "The system architecture uses a clean layered design separating Domain, Application, Infrastructure and Presentation layers for scalability.".into(),
            tags: vec!["nature".into()],
            importance: 3.0,
        })
        .unwrap();

    // Should merge into mem1 instead of creating new row!
    assert_eq!(mem1.id, mem2.id);
    assert_eq!(mem2.access_count, 2);
    assert!(mem2.importance >= 3.0);
    assert!(mem2.tags.contains(&"animal".to_string()));
    assert!(mem2.tags.contains(&"nature".to_string()));
}

#[test]
fn test_recall_10k_memories_under_20ms() {
    let store = MemoryStore::open_in_memory().unwrap();

    let mut items = Vec::with_capacity(10_000);
    for i in 0..10_000 {
        let content = if i == 5432 {
            "Special critical insight about database connection pool timeouts".to_string()
        } else {
            format!(
                "Routine log or observation number {} about system status and heartbeats",
                i
            )
        };

        items.push(RememberOptions {
            scope: "workspace".into(),
            kind: "semantic".into(),
            key: Some(format!("key_{}", i)),
            content,
            tags: vec!["perf".into()],
            importance: (i % 5) as f64 + 1.0,
        });
    }
    store.remember_batch(items).unwrap();

    // Warm-up query
    let _ = store.recall(RecallOptions {
        query: "database".into(),
        limit: 5,
        budget: 500,
        ..Default::default()
    });

    // Timed recall benchmark
    let start = Instant::now();
    let results = store
        .recall(RecallOptions {
            query: "database connection pool timeouts".into(),
            limit: 5,
            budget: 500,
            ..Default::default()
        })
        .unwrap();
    let elapsed = start.elapsed();

    println!("Recall over 10,000 memories took: {:?}", elapsed);
    assert!(!results.is_empty(), "Should find the matching memory");
    assert_eq!(results[0].key, "key_5432");
    assert!(
        elapsed.as_millis()
            < 20 * if std::env::var_os("CI").is_some() {
                10
            } else {
                1
            },
        "Recall over 10k memories must take < 20ms, took {:?}",
        elapsed
    );
}

#[test]
fn test_working_memory_and_consolidation() {
    let store = MemoryStore::open_in_memory().unwrap();

    // Working memory
    store
        .remember(RememberOptions {
            scope: "workspace".into(),
            kind: "working".into(),
            key: Some("temp_work".into()),
            content: "Temporary working buffer for active task".into(),
            tags: vec!["work".into()],
            importance: 5.0,
        })
        .unwrap();

    let recalled = store
        .recall(RecallOptions {
            query: "working buffer".into(),
            limit: 5,
            budget: 500,
            ..Default::default()
        })
        .unwrap();

    assert_eq!(recalled.len(), 1);
    assert_eq!(recalled[0].kind, "working");

    // Consolidation
    let report = store.consolidate().unwrap();
    assert_eq!(report.pruned, 0);
}
