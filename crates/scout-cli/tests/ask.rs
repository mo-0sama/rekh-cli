use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn scout(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_scout"))
        .args(["--root", root.to_str().unwrap()])
        .args(args)
        .env("SCOUT_STORE", root.join(".scout"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn setup() -> tempfile::TempDir {
    let d = tempdir().unwrap();
    let r = d.path();
    fs::create_dir_all(r.join("src")).unwrap();
    fs::create_dir_all(r.join("tests")).unwrap();
    fs::write(
        r.join("src/lib.rs"),
        "pub fn parse_config(s: &str) -> usize {\n    s.len()\n}\n\npub fn load_all() -> usize {\n    parse_config(\"a\") + parse_config(\"b\")\n}\n\npub fn reload() -> usize {\n    parse_config(\"c\")\n}\n",
    )
    .unwrap();
    fs::write(
        r.join("tests/cfg.rs"),
        "use demo::parse_config;\n\n#[test]\nfn test_parse_config_len() {\n    let n = parse_config(\"ab\");\n    assert_eq!(n, 2);\n}\n",
    )
    .unwrap();
    let rows: Vec<String> = (0..50)
        .map(|i| {
            format!(
                "{{\"id\":{i},\"status\":\"{}\"}}",
                if i % 5 == 0 { "failed" } else { "ok" }
            )
        })
        .collect();
    fs::write(r.join("out.json"), format!("[{}]", rows.join(","))).unwrap();
    scout(r, &["index"]);
    d
}

#[test]
fn definition_questions_in_english_and_arabic() {
    let d = setup();
    for q in ["where is parse_config defined", "أين تم تعريف parse_config"] {
        let t = scout(d.path(), &["ask", q]);
        assert!(
            t.contains("src/lib.rs:1 parse_config (function)"),
            "{q}:\n{t}"
        );
    }
}

#[test]
fn caller_questions_in_english_and_arabic() {
    let d = setup();
    for (q, head) in [
        ("who calls parse_config", "4 references in 2 file(s)"),
        ("where is parse_config used", "4 references in 2 file(s)"),
        ("من يستدعي parse_config", "4 مرجع في 2 ملف"),
    ] {
        let t = scout(d.path(), &["ask", q]);
        assert!(t.contains(head), "{q}:\n{t}");
        assert!(
            t.contains("src/lib.rs:6") && t.contains("src/lib.rs:10"),
            "{q}:\n{t}"
        );
    }
}

#[test]
fn test_coverage_question() {
    let d = setup();
    let t = scout(d.path(), &["ask", "what tests cover parse_config"]);
    assert!(t.contains("tests/cfg.rs"), "{t}");
    assert!(t.contains("test file(s) reference parse_config"), "{t}");

    // An Arabic question gets the Arabic frame; paths and names are untouched.
    let ar = scout(d.path(), &["ask", "ما الاختبارات التي تغطي parse_config"]);
    assert!(ar.contains("ملف اختبار يشير إلى parse_config"), "{ar}");
    assert!(ar.contains("tests/cfg.rs"), "{ar}");
}

#[test]
fn row_count_questions_with_and_without_filter() {
    let d = setup();
    assert_eq!(
        scout(d.path(), &["ask", "how many rows in out.json"]).trim(),
        "50 rows in out.json"
    );
    let t = scout(
        d.path(),
        &["ask", "how many rows where status=failed in out.json"],
    );
    assert_eq!(t.trim(), "10 of 50 rows in out.json where status == failed");
    let ar = scout(
        d.path(),
        &["ask", "كم عدد الصفوف في out.json حيث status=ok"],
    );
    assert_eq!(ar.trim(), "40 من 50 صف في out.json حيث status == ok");
    let ar_total = scout(d.path(), &["ask", "كم عدد الصفوف في out.json"]);
    assert_eq!(ar_total.trim(), "50 صف في out.json");
    let num = scout(d.path(), &["ask", "how many rows in out.json where id=7"]);
    assert!(num.contains("1 of 50"), "{num}");
}

#[test]
fn unanswerable_questions_say_so_and_fall_back() {
    let d = setup();
    let v: serde_json::Value =
        serde_json::from_str(&scout(d.path(), &["--json", "ask", "why is the sky blue"])).unwrap();
    assert_eq!(v["deterministic"], false);
    assert_eq!(v["kind"], "fallback");
    assert!(v["text"].as_str().unwrap().starts_with("not answerable"));

    let v: serde_json::Value =
        serde_json::from_str(&scout(d.path(), &["--json", "ask", "لماذا السماء زرقاء"])).unwrap();
    assert_eq!(v["kind"], "fallback");
    assert!(
        v["text"].as_str().unwrap().starts_with("لا يمكن الإجابة"),
        "{v}"
    );

    // A recognised intent whose subject is not in the index must not be answered.
    let v: serde_json::Value = serde_json::from_str(&scout(
        d.path(),
        &["--json", "ask", "who calls nonexistent_function"],
    ))
    .unwrap();
    assert_eq!(v["deterministic"], false);
}

#[test]
fn ask_cannot_read_data_files_outside_the_workspace() {
    let d = setup();
    let t = scout(
        d.path(),
        &["--json", "ask", "how many rows in /etc/passwd.json"],
    );
    let v: serde_json::Value = serde_json::from_str(&t).unwrap();
    assert_eq!(v["deterministic"], false);
}
