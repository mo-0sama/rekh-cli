use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn scout(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_scout"))
        .args(["--root", root.to_str().unwrap()])
        .args(args)
        .env("SCOUT_STORE", root.join(".scout"))
        .output()
        .unwrap()
}

fn setup() -> tempfile::TempDir {
    let d = tempdir().unwrap();
    fs::create_dir_all(d.path().join("src")).unwrap();
    fs::create_dir_all(d.path().join("docs")).unwrap();
    fs::write(
        d.path().join("src/loader.rs"),
        "pub fn load_all() -> usize {\n    // تحميل المكتبات الخارجية عند بدء التشغيل\n    3\n}\n",
    )
    .unwrap();
    fs::write(
        d.path().join("src/other.rs"),
        "pub fn other() -> usize {\n    // unrelated helper\n    1\n}\n",
    )
    .unwrap();
    fs::write(
        d.path().join("docs/guide.md"),
        "# دليل المستخدم\n\nيشرح هذا الدليل كيفية الإعداد.\n\n## التثبيت\n\nشغّل الأمر التالي.\n",
    )
    .unwrap();
    assert!(scout(d.path(), &["index"]).status.success());
    d
}

#[test]
fn arabic_comments_are_searchable_across_inflections() {
    let d = setup();
    for query in ["مكتبة", "المكتبات", "مُكْتَبَات"] {
        let out = scout(d.path(), &["search", query, "--budget", "800"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("src/loader.rs"), "query {query}:\n{text}");
        assert!(!text.contains("src/other.rs"), "query {query}:\n{text}");
    }
}

#[test]
fn arabic_markdown_is_searchable_and_readable() {
    let d = setup();
    let out = scout(d.path(), &["search", "الإعداد", "--budget", "800"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("docs/guide.md"), "{text}");

    let out = scout(d.path(), &["read", "docs/guide.md", "--budget", "40"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("# دليل المستخدم"), "{text}");
}

#[test]
fn stale_tokenizer_marker_triggers_reindex() {
    let d = setup();
    let marker = d.path().join(".scout/tantivy/tokenizer.version");
    assert!(
        marker.exists(),
        "build_index must record the tokenizer version"
    );
    fs::write(&marker, "0-old").unwrap();
    // Nothing else changed on disk; the stale marker alone must force a rebuild.
    assert!(scout(d.path(), &["index"]).status.success());
    assert_ne!(fs::read_to_string(&marker).unwrap().trim(), "0-old");
}
