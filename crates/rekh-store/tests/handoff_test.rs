use rekh_store::{SessionHandoffRecord, Store};
use tempfile::tempdir;

#[test]
fn test_handoff_store_roundtrip_across_open() {
    let td = tempdir().unwrap();
    let record = SessionHandoffRecord {
        session_id: "test-session-123".into(),
        created_at_ms: 123456789,
        budget: 800,
        markdown: "## Goal\nComplete feature\n\n## Still failing\nNone".into(),
        transcript_handle: Some("h:deadbeef1234".into()),
        stats_json: r#"{"tokens":15,"raw_tokens":20}"#.into(),
    };

    {
        let store = Store::open(td.path()).unwrap();
        store.save_session_handoff(&record).unwrap();
        let loaded = store
            .get_session_handoff("test-session-123")
            .unwrap()
            .unwrap();
        assert_eq!(loaded, record);
    }

    {
        // Reopen store from same path
        let store2 = Store::open(td.path()).unwrap();
        let loaded2 = store2
            .get_session_handoff("test-session-123")
            .unwrap()
            .unwrap();
        assert_eq!(loaded2, record);

        // Update record (upsert)
        let mut updated = record.clone();
        updated.budget = 1200;
        updated.markdown = "## Goal\nUpdated goal".into();
        store2.save_session_handoff(&updated).unwrap();
        let loaded3 = store2
            .get_session_handoff("test-session-123")
            .unwrap()
            .unwrap();
        assert_eq!(loaded3, updated);

        // Non-existent session returns None
        assert!(store2.get_session_handoff("nonexistent").unwrap().is_none());
    }
}
