//! Comprehensive integration tests for Milestone 4:
//! Closed-Loop Auto-Healer, Atomic Transactional Pipeline, Ephemeral Runtime Tracer,
//! Adversarial Smoke Fuzzer, and Regression Bisector.

use scout_core::heal::{AppliedFix, HealStrategy};
use scout_core::trace::{AnomalyKind, TraceEvent, TraceTimeline};
use scout_core::tx::{PatchOp, TxRequest};
use scout_core::Lang;
use scout_shell::bisect::{binary_search_commits, parse_hunk_header, revert_single_hunk};
use scout_shell::fuzz_smoke::fuzz_in_memory;
use scout_shell::heal::{
    apply_edits_to_buffer, damerau_levenshtein, harvest_channel_1_suggestions,
    CompilerDiagnosticItem, CompilerSuggestion, SuggestionApplicability,
};
use scout_shell::trace_runner::{detect_anomalies, inject_ast_probes};
use scout_shell::tx::execute_tx_in;
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;

#[test]
fn test_tx_transactional_pipeline_atomicity_and_rollback() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let target_file = root.join("src/service.rs");
    fs::create_dir_all(target_file.parent().unwrap()).unwrap();
    let original_content = "pub fn execute_work() -> &'static str {\n    \"original\"\n}\n";
    fs::write(&target_file, original_content).unwrap();

    // 1. Transaction introducing invalid syntax should be rejected with 0 residual edits
    let bad_req = TxRequest {
        patches: vec![PatchOp::file_write(
            "src/service.rs",
            "pub fn execute_work() -> &'static str {\n    broken syntax {{{{",
        )],
        auto_format: false,
        auto_heal: false,
        run_impacted_tests: false,
        auto_trace_on_test_failure: false,
        ..Default::default()
    };

    let receipt = execute_tx_in(root, None, bad_req).unwrap();
    assert!(receipt.rolled_back);
    assert!(!receipt.outcome.is_success());
    assert_eq!(fs::read_to_string(&target_file).unwrap(), original_content);

    // 2. Clean valid transaction should be committed
    let good_req = TxRequest {
        patches: vec![PatchOp::file_write(
            "src/service.rs",
            "pub fn execute_work() -> &'static str {\n    \"updated\"\n}\n",
        )],
        auto_format: false,
        auto_heal: false,
        run_impacted_tests: false,
        auto_trace_on_test_failure: false,
        ..Default::default()
    };

    let receipt2 = execute_tx_in(root, None, good_req).unwrap();
    assert!(!receipt2.rolled_back);
    assert!(receipt2.outcome.is_success());
    assert_eq!(
        fs::read_to_string(&target_file).unwrap(),
        "pub fn execute_work() -> &'static str {\n    \"updated\"\n}\n"
    );
}

#[test]
fn test_tx_span_replace_patch() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let file_path = root.join("src/lib.rs");
    fs::create_dir_all(file_path.parent().unwrap()).unwrap();
    let initial = "const TIMEOUT: u64 = 1000;\n";
    fs::write(&file_path, initial).unwrap();

    // Replace "1000" (byte 21..25) with "5000"
    let req = TxRequest {
        patches: vec![PatchOp::span_replace("src/lib.rs", 21, 25, "5000")],
        auto_format: false,
        auto_heal: false,
        run_impacted_tests: false,
        auto_trace_on_test_failure: false,
        ..Default::default()
    };

    let receipt = execute_tx_in(root, None, req).unwrap();
    assert!(receipt.outcome.is_success());
    assert_eq!(
        fs::read_to_string(&file_path).unwrap(),
        "const TIMEOUT: u64 = 5000;\n"
    );
}

#[test]
fn test_heal_channel_1_machine_applicable_suggestions() {
    let diags = vec![CompilerDiagnosticItem {
        file: PathBuf::from("src/calc.rs"),
        line: Some(5),
        col: Some(10),
        byte_span: Some((20, 25)),
        code: Some("E0308".into()),
        severity: scout_core::Severity::Error,
        message: "mismatched types".into(),
        suggestions: vec![CompilerSuggestion {
            file: PathBuf::from("src/calc.rs"),
            byte_span: (20, 25),
            replacement: "42_u64".into(),
            applicability: SuggestionApplicability::MachineApplicable,
            message: Some("try using u64 literal".into()),
        }],
    }];

    let fixes = harvest_channel_1_suggestions(&diags);
    assert_eq!(fixes.len(), 1);
    assert_eq!(fixes[0].strategy, HealStrategy::CompilerMachineApplicable);
    assert_eq!(fixes[0].replacement, "42_u64");
}

#[test]
fn test_heal_reverse_offset_splicing_safety() {
    let mut buffer = b"alpha beta gamma delta".to_vec();
    let edits = vec![
        AppliedFix {
            file: PathBuf::from("doc.txt"),
            start_byte: 6,
            end_byte: 10, // "beta"
            replacement: "BETA_LONG".into(),
            strategy: HealStrategy::CompilerMachineApplicable,
            diagnostic_code: None,
            description: None,
        },
        AppliedFix {
            file: PathBuf::from("doc.txt"),
            start_byte: 17,
            end_byte: 22, // "delta"
            replacement: "DELTA".into(),
            strategy: HealStrategy::CompilerMachineApplicable,
            diagnostic_code: None,
            description: None,
        },
    ];

    let applied = apply_edits_to_buffer(&mut buffer, edits);
    assert_eq!(applied.len(), 2);
    assert_eq!(
        String::from_utf8(buffer).unwrap(),
        "alpha BETA_LONG gamma DELTA"
    );
}

#[test]
fn test_damerau_levenshtein_distance_metric() {
    // Exact match
    assert_eq!(damerau_levenshtein("length", "length"), 0);
    // Adjacent transposition
    assert_eq!(damerau_levenshtein("lenght", "length"), 1);
    // Substitution
    assert_eq!(damerau_levenshtein("lengtx", "length"), 1);
    // Insertion
    assert_eq!(damerau_levenshtein("lengh", "length"), 1);
    // Deletion
    assert_eq!(damerau_levenshtein("lengthh", "length"), 1);
    // Two edits
    assert_eq!(damerau_levenshtein("lnegtx", "length"), 2);
}

#[test]
fn test_trace_runner_ast_injection_all_probe_types() {
    let source = r#"
pub fn process_data(input: Vec<i32>) -> i32 {
    let mut sum = 0;
    for x in input {
        if x > 0 {
            sum = sum + x;
        } else {
            sum = sum - 1;
        }
    }
    sum
}
"#;

    let instrumented = inject_ast_probes(source, Lang::Rust, "process_data").unwrap();

    // Check presence of all 4 probe types
    for kind in ["entry", "mutation", "branch", "loop"] {
        assert!(
            instrumented.contains(&format!("\"{kind}\"")),
            "missing {kind} probe"
        );
    }
}

#[test]
fn test_trace_runner_python_end_to_end_jsonl_with_cap() {
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("m.py"),
        "def f(n):\n    t = 0\n    for i in range(n):\n        t = t + i\n    return t\n",
    )
    .unwrap();
    let opts = scout_shell::TraceOptions {
        cwd: dir.path().to_path_buf(),
        max_events: 20,
        ..Default::default()
    };
    let tl =
        scout_shell::TraceRunner::run_trace("m.py::f", "python3 -c 'import m; m.f(1000)'", &opts)
            .unwrap();
    assert!(!tl.events.is_empty(), "expected probe events");
    assert!(tl.events.len() <= 20, "in-process cap must hold");
    assert!(tl.truncated);
    // Original source restored byte-for-byte.
    let after = std::fs::read_to_string(dir.path().join("m.py")).unwrap();
    assert!(!after.contains("__rekh_trace"));
}

#[test]
fn test_trace_anomaly_detection_comprehensive() {
    let mut timeline = TraceTimeline::new("test_anomalies", "evaluate");
    // Sudden zeroing: 100 -> 0
    timeline
        .events
        .push(TraceEvent::mutation(10, "accumulator", "100.0"));
    timeline
        .events
        .push(TraceEvent::mutation(15, "accumulator", "0.0"));
    // NaN transition
    timeline
        .events
        .push(TraceEvent::mutation(20, "quotient", "NaN"));
    // Inf transition
    timeline
        .events
        .push(TraceEvent::mutation(25, "rate", "Infinity"));
    // Null transition
    timeline
        .events
        .push(TraceEvent::mutation(30, "node", "None"));

    detect_anomalies(&mut timeline);
    assert_eq!(timeline.anomalies.len(), 4);

    let kinds: Vec<AnomalyKind> = timeline.anomalies.iter().map(|a| a.kind).collect();
    assert!(kinds.contains(&AnomalyKind::SuddenZeroing));
    assert!(kinds.contains(&AnomalyKind::NanTransition));
    assert!(kinds.contains(&AnomalyKind::InfTransition));
    assert!(kinds.contains(&AnomalyKind::NullTransition));

    let md_table = timeline.to_markdown_table();
    assert!(md_table.contains("⚠️ sudden_zeroing"));
    assert!(md_table.contains("⚠️ nan_transition"));
    assert!(md_table.contains("⚠️ inf_transition"));
    assert!(md_table.contains("⚠️ null_transition"));
}

#[test]
fn test_fuzz_smoke_catches_adversarial_panics() {
    // 1. Buggy function with division by zero
    let div_zero = |s: &str| {
        if let Ok(n) = s.parse::<i64>() {
            let _ = 100 / n; // Panics on input "0" or "-0"
        }
    };
    let report1 = fuzz_in_memory("div_zero", div_zero);
    assert!(!report1.is_clean());
    assert!(report1
        .failures
        .iter()
        .any(|f| f.input_repr == "0" || f.input_repr == "-0"));

    // 2. Buggy function with unchecked index on multi-byte UTF-8
    let char_slicing = |s: &str| {
        if s.starts_with('🦀') {
            let _ = &s[0..2]; // Panics because 🦀 is 4 bytes
        }
    };
    let report2 = fuzz_in_memory("char_slicing", char_slicing);
    assert!(!report2.is_clean());
    assert!(report2.failures.iter().any(|f| f.input_repr.contains('🦀')));

    // 3. Robust function passes all 128 inputs cleanly
    let robust_fn = |s: &str| {
        let _ = s.chars().count();
        let _ = s.to_uppercase();
    };
    let report3 = fuzz_in_memory("robust_fn", robust_fn);
    assert!(report3.is_clean());
    assert_eq!(report3.passed_cases, 128);
}

#[test]
fn test_bisect_binary_search_log_complexity() {
    // 64 commits where commit 47 is the regression culprit
    let mut commits = Vec::new();
    for i in 1..=64 {
        commits.push(format!("commit_{:03}", i));
    }

    let (culprit, steps) = binary_search_commits(&commits, |rev| {
        let num: usize = rev.strip_prefix("commit_").unwrap().parse().unwrap();
        num >= 47
    });

    assert_eq!(culprit.as_deref(), Some("commit_047"));
    assert!(steps <= 7); // ceil(log2(64)) = 6 + 1
}

#[test]
fn test_bisect_hunk_header_parsing_and_reversal() {
    let hunk_str = "@@ -10,3 +10,4 @@\n context line 1\n-old buggy line\n+new line 1\n+new line 2\n context line 2\n";
    let header = parse_hunk_header(hunk_str);
    assert_eq!(header, Some((10, 3, 10, 4)));

    let tmp = tempdir().unwrap();
    let file = tmp.path().join("test.rs");
    let initial_file_lines = (1..=20)
        .map(|i| {
            if i == 11 {
                "new line 1".to_string()
            } else if i == 12 {
                "new line 2".to_string()
            } else {
                format!("line {i}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&file, initial_file_lines).unwrap();

    let reverted = revert_single_hunk(&file, hunk_str).unwrap();
    assert!(reverted.contains("old buggy line"));
    assert!(!reverted.contains("new line 1"));
    assert!(!reverted.contains("new line 2"));
}
