use rusqlite::Connection;
use scout_store::Store;

/// One test, run sequentially: it sets `SCOUT_STORE`, which is process-global.
#[test]
fn telemetry_survives_first_use_and_old_schemas() {
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("SCOUT_STORE", d.path().join(".scout"));

    // Fresh store: the very first record must be kept (the table is created with session_id).
    let store = Store::open(d.path()).unwrap();
    store.record_telemetry(Some("s1"), "read", 100, 10).unwrap();
    let rows = store.query_telemetry(None, 1).unwrap();
    assert_eq!(rows.len(), 1, "the first record must not be lost");
    assert_eq!(
        (rows[0].total_raw_tokens, rows[0].total_out_tokens),
        (100, 10)
    );
    let db = store.dir().join("scout.db");
    drop(store);

    // A database from before `session_id` existed gets the column on the next open.
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "DROP TABLE command_telemetry;
         CREATE TABLE command_telemetry (
             id INTEGER PRIMARY KEY AUTOINCREMENT, cmd TEXT NOT NULL, ts INTEGER NOT NULL,
             raw_tokens INTEGER NOT NULL, out_tokens INTEGER NOT NULL);",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(d.path()).unwrap();
    store.record_telemetry(Some("s2"), "run", 50, 5).unwrap();
    assert_eq!(store.query_telemetry(Some("s2"), 1).unwrap().len(), 1);

    // Read counting: new = 1, unchanged re-read = 2, changed re-read = 3 (not 4).
    store
        .check_or_record_session_read("rc", "a.rs", "h1", "h:1", 1)
        .unwrap();
    store
        .check_or_record_session_read("rc", "a.rs", "h1", "h:1", 2)
        .unwrap();
    store
        .check_or_record_session_read("rc", "a.rs", "h2", "h:2", 3)
        .unwrap();
    let top = store.top_re_read_files(Some("rc"), 5).unwrap();
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].1, 3, "three reads were made: {top:?}");
}
