use rekh_read::handoff::{build_handoff, HandoffOptions};
use rekh_store::Store;
use tempfile::tempdir;

#[test]
fn test_handoff_jsonl_drain_dedup_and_budget() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    // Planted root-cause error repeated 5 times among noise
    let mut jsonl = String::new();
    jsonl.push_str(r#"{"type":"tool_use","name":"Edit","input":{"file_path":"src/auth.rs"}}"#);
    jsonl.push('\n');

    for i in 1..=5 {
        jsonl.push_str(r#"{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}"#);
        jsonl.push('\n');
        jsonl.push_str(&format!(
            r#"{{"type":"tool_result","is_error":true,"content":"error[E0425]: cannot find value 'PLANTED_ROOT_CAUSE' in this scope (run {})"}}"#,
            i
        ));
        jsonl.push('\n');
        // Add some noise
        jsonl.push_str(
            r#"{"type":"assistant","message":{"content":"I will inspect the error and fix it."}}"#,
        );
        jsonl.push('\n');
    }

    let opts = HandoffOptions {
        session: "test-session-jsonl",
        goal: Some("Fix authentication compiler error"),
        transcript: Some(&jsonl),
        since: None,
        budget: 400,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();

    assert!(
        handoff.tokens <= 400,
        "handoff tokens {} exceeded budget 400",
        handoff.tokens
    );
    assert!(
        handoff.markdown.contains("PLANTED_ROOT_CAUSE"),
        "expected output to contain planted error, got:\n{}",
        handoff.markdown
    );
    assert!(
        handoff.markdown.contains("×5"),
        "expected output to contain '×5', got:\n{}",
        handoff.markdown
    );
    assert!(
        handoff.markdown.contains("src/auth.rs"),
        "expected output to contain edited file 'src/auth.rs', got:\n{}",
        handoff.markdown
    );
    assert!(handoff.transcript_handle.is_some());
}

#[test]
fn test_handoff_plain_text_fixture() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    let plain = r#"
$ cargo test --package auth
running 1 test
test test_login ... FAILED
error: assertion failed: user.is_authenticated()

I noticed the test is failing because authentication token is not set.
"#;

    let opts = HandoffOptions {
        session: "test-session-plain",
        goal: Some("Fix auth tests"),
        transcript: Some(plain),
        since: None,
        budget: 400,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();
    assert!(handoff.tokens <= 400);
    assert!(handoff.markdown.contains("assertion failed"));
    assert!(
        handoff.markdown.contains("Last agent message") || handoff.markdown.contains("I noticed")
    );
}

#[test]
fn test_handoff_malformed_jsonl_fallback() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    let malformed = r#"
{"type":"tool_use","name":
$ cargo build
error: syntax error unexpected token
Some final status report.
"#;

    let opts = HandoffOptions {
        session: "test-session-malformed",
        goal: Some("Handle broken stream"),
        transcript: Some(malformed),
        since: None,
        budget: 400,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();
    assert!(handoff.tokens <= 400);
    assert!(handoff.markdown.contains("syntax error") || handoff.markdown.contains("cargo build"));
}

#[test]
fn test_handoff_secret_redaction() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();

    let transcript = r#"
{"type":"tool_use","name":"Bash","input":{"command":"curl -H 'Authorization: Bearer SKPFX_abcdef1234567890abcdef1234' http://api.com"}}
{"type":"tool_result","is_error":true,"content":"error: authentication failed with token ghp_1234567890abcdef1234567890abcdef1234"}
"#.replace("SKPFX_", "sk_live_");

    let opts = HandoffOptions {
        session: "test-session-secret",
        goal: Some("API call"),
        transcript: Some(&transcript),
        since: None,
        budget: 400,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();
    assert!(!handoff
        .markdown
        .contains(concat!("sk_", "live_abcdef1234567890abcdef1234")));
    assert!(!handoff
        .markdown
        .contains("ghp_1234567890abcdef1234567890abcdef1234"));
}
