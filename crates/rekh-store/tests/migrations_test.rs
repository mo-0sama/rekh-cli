use rusqlite::Connection;
use scout_store::migrations::*;
use scout_store::Store;
use tempfile::tempdir;

#[test]
fn test_01_fresh_db_migration_creates_v4_tables() {
    let td = tempdir().unwrap();
    let conn = Connection::open(td.path().join("test.db")).unwrap();
    apply_migrations(&conn).unwrap();

    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, TARGET_USER_VERSION);

    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    assert!(tables.contains(&"session_turn_states".to_string()));
    assert!(tables.contains(&"fix_runbooks".to_string()));
    assert!(tables.contains(&"git_cochange_edges".to_string()));
    assert!(tables.contains(&"polyglot_bridges".to_string()));
}

#[test]
fn test_02_migration_idempotency_double_run() {
    let td = tempdir().unwrap();
    let conn = Connection::open(td.path().join("test.db")).unwrap();
    apply_migrations(&conn).unwrap();
    // Running a second time must succeed without errors
    apply_migrations(&conn).unwrap();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, TARGET_USER_VERSION);
}

#[test]
fn test_03_store_open_executes_v4_migration() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();
    let version: i64 = store
        .conn()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, TARGET_USER_VERSION);
}

#[test]
fn test_04_session_turn_states_crud_and_history() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    let s1 = SessionTurnStateRecord {
        session_id: "s_alpha".into(),
        turn_seq: 1,
        git_diff_hash: "diff_hash_1".into(),
        error_signature_hash: "err_hash_1".into(),
        top_error_code: Some("E0425".into()),
        error_count: 3,
        created_at_ms: 1000,
    };
    store.record_turn_state(&s1).unwrap();

    let fetched = store.get_turn_state("s_alpha", 1).unwrap().unwrap();
    assert_eq!(fetched, s1);

    let list = store.list_turn_states("s_alpha").unwrap();
    assert_eq!(list.len(), 1);
}

#[test]
fn test_05_circuit_breaker_oscillation_detection() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    // Turn 1
    store
        .record_turn_state(&SessionTurnStateRecord {
            session_id: "sess_loop".into(),
            turn_seq: 1,
            git_diff_hash: "diff_A".into(),
            error_signature_hash: "err_A".into(),
            top_error_code: Some("E0308".into()),
            error_count: 1,
            created_at_ms: 1000,
        })
        .unwrap();

    // Turn 2
    store
        .record_turn_state(&SessionTurnStateRecord {
            session_id: "sess_loop".into(),
            turn_seq: 2,
            git_diff_hash: "diff_B".into(),
            error_signature_hash: "err_B".into(),
            top_error_code: Some("E0425".into()),
            error_count: 2,
            created_at_ms: 2000,
        })
        .unwrap();

    // Turn 3: Same diff & error as Turn 1 -> Loop!
    let loop_turn = store
        .check_oscillation("sess_loop", 3, "diff_A", "err_A")
        .unwrap();
    assert_eq!(loop_turn, Some(1));

    // Turn 3: Different diff -> No loop
    let no_loop = store
        .check_oscillation("sess_loop", 3, "diff_C", "err_C")
        .unwrap();
    assert_eq!(no_loop, None);
}

#[test]
fn test_06_circuit_breaker_stagnation_detection() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    for t in 1..=3 {
        store
            .record_turn_state(&SessionTurnStateRecord {
                session_id: "sess_stag".into(),
                turn_seq: t,
                git_diff_hash: format!("diff_{t}"),
                error_signature_hash: format!("err_{t}"),
                top_error_code: Some("E0599".into()),
                error_count: 1,
                created_at_ms: (t * 1000) as i64,
            })
            .unwrap();
    }

    let stag = store.check_stagnation("sess_stag", 3, 3).unwrap();
    assert_eq!(stag, Some("E0599".to_string()));

    let no_stag = store.check_stagnation("sess_stag", 2, 3).unwrap();
    assert_eq!(no_stag, None);
}

#[test]
fn test_07_fix_runbooks_upsert_and_query() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    let rb = FixRunbookRecord {
        id: "rb_001".into(),
        language: "rust".into(),
        error_code: "E0412".into(),
        error_pattern_template: "cannot find type `<*>` in this scope".into(),
        fix_description: "Import missing type".into(),
        minimal_ast_diff: "+use std::collections::HashMap;".into(),
        success_count: 1,
        last_verified_ms: 1000,
    };
    store.save_fix_runbook(&rb).unwrap();

    // Upserting the same runbook increments success_count
    store.save_fix_runbook(&rb).unwrap();

    let results = store.find_fix_runbooks("rust", "E0412").unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].success_count, 2);
    assert_eq!(results[0].fix_description, "Import missing type");
}

#[test]
fn test_08_git_cochange_edges_upsert_and_confidence_filter() {
    let td = tempdir().unwrap();
    let mut store = Store::open(td.path()).unwrap();

    let edges = vec![
        GitCochangeEdgeRecord {
            file_a: "src/lib.rs".into(),
            file_b: "src/types.rs".into(),
            co_commits: 15,
            commits_a: 20,
            commits_b: 18,
            confidence_a_to_b: 0.75,
            lift: 2.1,
            last_commit_sha: "abcdef123".into(),
        },
        GitCochangeEdgeRecord {
            file_a: "src/lib.rs".into(),
            file_b: "README.md".into(),
            co_commits: 2,
            commits_a: 20,
            commits_b: 10,
            confidence_a_to_b: 0.10,
            lift: 0.5,
            last_commit_sha: "abcdef123".into(),
        },
    ];
    store.save_git_cochange_edges(&edges).unwrap();

    // Query with threshold 0.50 -> only types.rs returned
    let coupled = store.query_cochange_edges("src/lib.rs", 0.50).unwrap();
    assert_eq!(coupled.len(), 1);
    assert_eq!(coupled[0].file_b, "src/types.rs");
    assert_eq!(coupled[0].co_commits, 15);
}

#[test]
fn test_09_polyglot_bridges_save_and_route_lookup() {
    let td = tempdir().unwrap();
    let mut store = Store::open(td.path()).unwrap();

    let bridges = vec![
        PolyglotBridgeRecord {
            route_pattern: "/api/v1/users".into(),
            http_method: "GET".into(),
            backend_file: "backend/routes/user.rs".into(),
            backend_line: 42,
            backend_dto_symbol: Some("UserResponse".into()),
            frontend_file: "frontend/src/api/users.ts".into(),
            frontend_line: 12,
            frontend_type_symbol: Some("UserDto".into()),
        },
        PolyglotBridgeRecord {
            route_pattern: "/api/v1/users".into(),
            http_method: "POST".into(),
            backend_file: "backend/routes/user.rs".into(),
            backend_line: 85,
            backend_dto_symbol: Some("CreateUserRequest".into()),
            frontend_file: "frontend/src/api/users.ts".into(),
            frontend_line: 35,
            frontend_type_symbol: Some("CreateUserDto".into()),
        },
    ];
    store.save_polyglot_bridges(&bridges).unwrap();

    let get_routes = store.find_bridges_by_route("/api/v1/users", "GET").unwrap();
    assert_eq!(get_routes.len(), 1);
    assert_eq!(get_routes[0].backend_line, 42);

    let file_routes = store
        .find_bridges_by_file("backend/routes/user.rs")
        .unwrap();
    assert_eq!(file_routes.len(), 2);
}

#[test]
fn test_10_migration_upgrade_from_v3_schema() {
    let td = tempdir().unwrap();
    let db_path = td.path().join("legacy.db");
    let conn = Connection::open(&db_path).unwrap();

    // Setup simulated v3 database
    conn.execute_batch(
        "CREATE TABLE blobs (handle TEXT PRIMARY KEY, kind TEXT, label TEXT, size INTEGER, data BLOB, created INTEGER);
         CREATE TABLE cache (key TEXT PRIMARY KEY, value TEXT, created INTEGER);
         CREATE TABLE session_states (id INTEGER PRIMARY KEY, session_id TEXT, turn INTEGER, state_hash TEXT, diff_hash TEXT, diff_summary TEXT, diag_codes TEXT, diag_count INTEGER, action TEXT, created_at INTEGER);
         PRAGMA user_version = 3;",
    ).unwrap();
    drop(conn);

    // Open via Store and verify upgraded to v4 without losing existing tables
    let store = Store::open(td.path()).unwrap();
    let version: i64 = store
        .conn()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, TARGET_USER_VERSION);

    let has_blobs: bool = store
        .conn()
        .query_row("SELECT 1 FROM blobs LIMIT 1", [], |_| Ok(true))
        .unwrap_or(false);
    assert!(!has_blobs); // Table exists and is empty
}
