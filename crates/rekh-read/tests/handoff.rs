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
        transcript_path: None,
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
        transcript_path: None,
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
        transcript_path: None,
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
        transcript_path: None,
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

#[test]
fn test_handoff_real_claude_stream_json() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();
    let stream_json = include_str!("fixtures/handoff/stream.jsonl");

    let opts = HandoffOptions {
        session: "test-session-stream-json",
        goal: Some("Fix compile error"),
        transcript: Some(stream_json),
        transcript_path: None,
        since: None,
        budget: 800,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();

    // 1. attributed to cargo build under Tried and failed
    assert!(
        handoff.markdown.contains("`cargo build`:") && handoff.markdown.contains("error[E0425]"),
        "expected error attributed to cargo build, got:\n{}",
        handoff.markdown
    );
    // 2. lists src/lib.rs under Files touched
    assert!(
        handoff.markdown.contains("src/lib.rs"),
        "expected src/lib.rs under Files touched, got:\n{}",
        handoff.markdown
    );
    // 3. last message is result text
    assert!(
        handoff
            .markdown
            .contains("Completed the edits and fixed compiler error."),
        "expected result text in last message, got:\n{}",
        handoff.markdown
    );
    // 4. contains no {"type"
    assert!(
        !handoff.markdown.contains(r#"{"type""#),
        "expected markdown to not contain raw json, got:\n{}",
        handoff.markdown
    );
}

#[test]
fn test_handoff_passing_run() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();
    let passing = include_str!("fixtures/handoff/passing.txt");

    let opts = HandoffOptions {
        session: "test-session-passing",
        goal: Some("Check test results"),
        transcript: Some(passing),
        transcript_path: None,
        since: None,
        budget: 800,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();

    assert!(
        !handoff.markdown.contains("## Still failing"),
        "passing run should not have 'Still failing', got:\n{}",
        handoff.markdown
    );
    assert!(
        !handoff.markdown.contains("## Tried and failed"),
        "passing run should not have 'Tried and failed', got:\n{}",
        handoff.markdown
    );
}

#[test]
fn test_handoff_orchestrator_format() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();
    let orch = include_str!("fixtures/handoff/orchestrator.txt");

    let opts = HandoffOptions {
        session: "test-session-orch",
        goal: Some("Implement calculator"),
        transcript: Some(orch),
        transcript_path: None,
        since: None,
        budget: 800,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();

    assert!(
        handoff
            .markdown
            .contains("Post-execution validation: 3 tests did not pass in CalcTests"),
        "expected failure line under Still failing, got:\n{}",
        handoff.markdown
    );
    assert!(
        handoff
            .markdown
            .contains("I have updated the calculator implementation."),
        "expected assistant message, got:\n{}",
        handoff.markdown
    );
    assert!(
        !handoff.markdown.contains("[assistant]"),
        "markdown should strip [assistant] prefix, got:\n{}",
        handoff.markdown
    );
}

#[test]
fn test_handoff_arabic_9mb_no_panic() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();
    // Arabic text (multi-byte UTF-8) repeated to > 9 MB
    let arabic_unit = "هذا نص تجريبي باللغة العربية لاختبار عدم الانهيار عند قطع الحدود.\n";
    let reps = (9 * 1024 * 1024) / arabic_unit.len() + 1000;
    let big_arabic = arabic_unit.repeat(reps);
    assert!(big_arabic.len() > 9 * 1024 * 1024);

    let opts = HandoffOptions {
        session: "test-session-arabic",
        goal: Some("Arabic test"),
        transcript: Some(&big_arabic),
        transcript_path: None,
        since: None,
        budget: 800,
    };

    let result = build_handoff(td.path(), &store, &opts);
    assert!(
        result.is_ok(),
        "build_handoff should not panic or fail on 9 MB Arabic input"
    );
}

#[test]
fn test_handoff_footer_single_h_prefix() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();
    let transcript = "Some simple transcript line.\n";

    let opts = HandoffOptions {
        session: "test-session-footer",
        goal: Some("Footer test"),
        transcript: Some(&transcript),
        transcript_path: None,
        since: None,
        budget: 800,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();
    let footer_start = handoff
        .markdown
        .rfind("[full transcript: ")
        .expect("footer present");
    let footer = &handoff.markdown[footer_start..];
    assert!(
        footer.starts_with("[full transcript: h:"),
        "footer must start with '[full transcript: h:', got: {footer}"
    );
    assert!(
        !footer.contains("h:h:"),
        "footer must not contain 'h:h:', got: {footer}"
    );
    if let Some(ref handle) = handoff.transcript_handle {
        assert!(handle.starts_with("h:"));
        assert!(!handle.starts_with("h:h:"));
    }
}

#[test]
fn test_handoff_budget_200_long_goal() {
    let td = tempdir().unwrap();
    let store = Store::open(td.path()).unwrap();
    let long_goal = "This is a very long goal that is intentionally repeated to take up many tokens in the budget. ".repeat(40);
    let transcript = "A short transcript with some information.\n";

    let opts = HandoffOptions {
        session: "test-session-tight-budget",
        goal: Some(&long_goal),
        transcript: Some(&transcript),
        transcript_path: None,
        since: None,
        budget: 200,
    };

    let handoff = build_handoff(td.path(), &store, &opts).unwrap();
    assert!(
        handoff.tokens <= 200,
        "tokens {} exceeded tight budget 200",
        handoff.tokens
    );
}

#[test]
fn test_handoff_transcript_path_excluded_from_done_so_far() {
    let td = tempdir().unwrap();
    let root = td.path();
    let store = Store::open(root).unwrap();

    // Initialize a git repo in root
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(root)
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(root)
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(root)
        .output()
        .unwrap();

    // Commit a file
    let main_rs = root.join("main.rs");
    std::fs::write(&main_rs, "fn main() {}\n").unwrap();
    std::process::Command::new("git")
        .args(["add", "main.rs"])
        .current_dir(root)
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(root)
        .output()
        .unwrap();

    // Create untracked transcript file inside the repo
    let tr_path = root.join("transcript.jsonl");
    std::fs::write(
        &tr_path,
        "{\"type\":\"result\",\"result\":\"done\",\"is_error\":false}\n",
    )
    .unwrap();

    let opts = HandoffOptions {
        session: "test-session-exclude-tr",
        goal: Some("Check exclusion"),
        transcript: Some("{\"type\":\"result\",\"result\":\"done\",\"is_error\":false}"),
        transcript_path: Some("transcript.jsonl"),
        since: None,
        budget: 800,
    };

    let handoff = build_handoff(root, &store, &opts).unwrap();
    assert!(
        !handoff.markdown.contains("transcript.jsonl"),
        "Done so far must not contain the transcript file itself, got:\n{}",
        handoff.markdown
    );
}
