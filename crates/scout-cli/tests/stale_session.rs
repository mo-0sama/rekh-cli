use scout_store::Store;
use std::fs;
use std::process::Command;

/// A session record written before raw-code blobs existed holds outline text under kind `read`.
/// A delta must never be computed against it: the read falls back to the full view.
#[test]
fn delta_is_refused_against_a_pre_delta_session_record() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let store_dir = root.join(".scout");
    std::env::set_var("SCOUT_STORE", &store_dir);

    let body: String = (0..12)
        .map(|i| format!("pub fn handler_{i}(x: i32) -> i32 {{\n    x + {i}\n}}\n\n"))
        .collect();
    fs::write(root.join("lib.rs"), &body).unwrap();

    {
        let store = Store::open(root).unwrap();
        let turn = store.advance_session_turn("s").unwrap();
        let blob = store
            .put(
                "read",
                "lib.rs",
                b"outline: pub fn handler_0 ... (old record)",
            )
            .unwrap();
        store
            .check_or_record_session_read("s", "lib.rs", "stale-hash", &blob, turn)
            .unwrap();
    }

    let out = Command::new(env!("CARGO_BIN_EXE_scout"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "read",
            "lib.rs",
            "--session",
            "s",
        ])
        .env("SCOUT_STORE", &store_dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !text.contains("changed since turn"),
        "delta against a stale record: {text}"
    );
    assert!(
        text.contains("handler_11"),
        "expected the full read: {text}"
    );
}
