use scout_read::{docs, lock, logs, read_path, ReadOptions};
use scout_store::Store;
use std::fs;
use std::path::Path;

fn opts(budget: usize) -> ReadOptions<'static> {
    ReadOptions {
        budget,
        query: None,
        force: false,
    }
}

fn ws() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn rd(root: &Path, name: &str, budget: usize) -> scout_read::Read {
    read_path(Path::new(name), root, None, &opts(budget)).unwrap()
}

#[test]
fn cargo_lock_is_summarised_with_local_members() {
    let mut lock_txt = String::from("version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"serde\",\n \"tokio 1.0.0\",\n]\n");
    for i in 0..120 {
        lock_txt.push_str(&format!("\n[[package]]\nname = \"dep{i}\"\nversion = \"1.{i}.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"abcdef\"\n"));
    }
    let d = ws();
    fs::write(d.path().join("Cargo.lock"), &lock_txt).unwrap();
    let r = rd(d.path(), "Cargo.lock", 200);
    assert_eq!(r.kind, "lockfile");
    assert!(
        r.text.contains("121 packages (1 local, 120 external)"),
        "{}",
        r.text
    );
    assert!(
        r.text.contains("local app 0.1.0 -> serde, tokio"),
        "{}",
        r.text
    );
    assert!(
        r.tokens <= 240 && r.tokens * 5 < r.raw_tokens,
        "{} vs {}",
        r.tokens,
        r.raw_tokens
    );
}

#[test]
fn other_lockfiles_summarise() {
    let npm = r#"{"packages":{"":{"dependencies":{"left-pad":"^1"}},"node_modules/left-pad":{"version":"1.3.0"},"node_modules/a/node_modules/b":{"version":"2.0.0"}}}"#;
    let t = lock::summarize("package-lock.json", npm, 500).unwrap();
    assert!(
        t.contains("2 packages")
            && t.contains("dependencies (1): left-pad")
            && t.contains("b@2.0.0"),
        "{t}"
    );
    let sum = "github.com/a/b v1.0.0 h1:x\ngithub.com/a/b v1.0.0/go.mod h1:y\n";
    assert!(lock::summarize("go.sum", sum, 500)
        .unwrap()
        .contains("1 module versions"));
    let yarn = "\"foo@^1.0.0\":\n  version \"1.2.3\"\n  resolved \"x\"\n";
    assert!(lock::summarize("yarn.lock", yarn, 500)
        .unwrap()
        .contains("foo@1.2.3"));
}

#[test]
fn json_file_becomes_shape_plus_rows_within_budget() {
    let rows: Vec<serde_json::Value> = (0..2000)
        .map(|i| serde_json::json!({"id": i, "status": if i == 1234 { "FAILED" } else { "ok" }, "latency_ms": 10 + i % 7}))
        .collect();
    let d = ws();
    fs::write(
        d.path().join("big.json"),
        serde_json::to_string(&rows).unwrap(),
    )
    .unwrap();
    let r = rd(d.path(), "big.json", 500);
    assert_eq!(r.kind, "data");
    assert!(r.tokens <= 520, "{}", r.tokens);
    assert!(
        r.text.contains("# shape") && r.text.contains("# data"),
        "{}",
        r.text
    );
    assert!(r.text.contains("FAILED"), "{}", r.text);
}

#[test]
fn small_json_returns_only_the_compact_form() {
    let d = ws();
    fs::write(
        d.path().join("s.json"),
        "{\n  \"a\": 1,\n  \"b\": [1, 2, 3]\n}\n",
    )
    .unwrap();
    let r = rd(d.path(), "s.json", 500);
    assert!(!r.text.contains("# shape"), "{}", r.text);
    assert!(r.tokens <= r.raw_tokens);
}

#[test]
fn binary_and_minified_files_are_refused_with_a_reason() {
    let d = ws();
    fs::write(d.path().join("a.bin"), [0u8, 1, 2, 0, 255]).unwrap();
    let r = rd(d.path(), "a.bin", 500);
    assert_eq!(r.kind, "binary");
    assert!(r.text.contains("binary file"));

    fs::write(d.path().join("m.js"), "var a=1;".repeat(1000)).unwrap();
    let err = read_path(Path::new("m.js"), d.path(), None, &opts(500))
        .err()
        .unwrap();
    assert!(err.to_string().contains("minified"), "{err}");
    let forced = read_path(
        Path::new("m.js"),
        d.path(),
        None,
        &ReadOptions {
            force: true,
            ..opts(500)
        },
    );
    assert!(forced.is_ok());
}

#[test]
fn code_is_outlined() {
    let d = ws();
    let body: String = (0..40).map(|i| format!("    let x{i} = {i};\n")).collect();
    fs::write(
        d.path().join("lib.rs"),
        format!("pub fn big() {{\n{body}}}\n"),
    )
    .unwrap();
    let r = rd(d.path(), "lib.rs", 80);
    assert_eq!(r.kind, "code");
    assert!(r.text.contains("pub fn big"), "{}", r.text);
    assert!(r.tokens < r.raw_tokens);
}

#[test]
fn markdown_becomes_a_heading_tree_with_leads() {
    let mut md = String::from("# Project\n\nA tool for things. It does more.\n\n## Install\n\nRun the installer. Then restart.\n\n```sh\ncurl x | sh\n```\n\n## Usage\n\n### Flags\n\nUse --help to see flags.\n");
    for i in 0..60 {
        md.push_str(&format!(
            "\n## Section {i}\n\nSome filler paragraph number {i} with several words in it.\n"
        ));
    }
    let d = ws();
    fs::write(d.path().join("README.md"), &md).unwrap();
    let r = rd(d.path(), "README.md", 300);
    assert_eq!(r.kind, "doc");
    assert!(
        r.text.contains("# Project — A tool for things."),
        "{}",
        r.text
    );
    assert!(
        r.text.contains("## Install — Run the installer."),
        "{}",
        r.text
    );
    assert!(
        !r.text.contains("curl x | sh"),
        "code fences are not summarised"
    );
    assert!(r.tokens <= 320, "{}", r.tokens);
}

#[test]
fn arabic_first_sentence_splits_on_arabic_marks() {
    assert_eq!(
        docs::first_sentence("هل يعمل هذا؟ نعم يعمل. تمام", 100),
        "هل يعمل هذا؟"
    );
    assert_eq!(
        docs::first_sentence("جملة أولى. جملة ثانية", 100),
        "جملة أولى."
    );
    let md =
        "# المشروع\n\nأداة للبحث في الشيفرة. تعمل دون اتصال.\n\n## التثبيت\n\nشغّل المثبّت أولاً.\n";
    let t = docs::outline_markdown(md, 100).unwrap();
    assert!(t.contains("# المشروع — أداة للبحث في الشيفرة."), "{t}");
}

#[test]
fn stack_traces_drop_framework_frames_and_repeats() {
    let trace = "java.lang.IllegalStateException: boom\n\tat com.acme.Service.run(Service.java:42)\n\tat org.springframework.aop.A.invoke(A.java:1)\n\tat org.springframework.aop.B.invoke(B.java:2)\n\tat org.springframework.aop.C.invoke(C.java:3)\n\tat java.base/java.lang.Thread.run(Thread.java:833)\n";
    let text = format!("{trace}retrying\n{trace}");
    let out = logs::collapse_stack_traces(&text);
    assert!(out.contains("com.acme.Service.run"), "{out}");
    assert!(out.contains("… 4 library frames"), "{out}");
    assert!(out.contains("same stack trace as above"), "{out}");
    assert!(!out.contains("springframework"), "{out}");
}

#[test]
fn python_traceback_keeps_project_frames() {
    let tb = "Traceback (most recent call last):\n  File \"/app/main.py\", line 10, in <module>\n    run()\n  File \"/usr/lib/python3/site-packages/x/a.py\", line 5, in a\n    b()\n  File \"/usr/lib/python3/site-packages/x/b.py\", line 6, in b\n    c()\nValueError: bad\n";
    let out = logs::collapse_stack_traces(tb);
    assert!(
        out.contains("main.py") && out.contains("ValueError: bad"),
        "{out}"
    );
    assert!(!out.contains("x/a.py"), "{out}");
}

#[test]
fn long_logs_are_templated() {
    let log: String = (0..400)
        .map(|i| {
            format!(
                "2026-10-30 12:00:{:02} INFO request {} served in {}ms\n",
                i % 60,
                i,
                20 + i % 9
            )
        })
        .chain(std::iter::once(
            "2026-10-30 12:05:00 ERROR database connection refused\n".to_string(),
        ))
        .collect();
    let d = ws();
    fs::write(d.path().join("app.log"), &log).unwrap();
    let r = rd(d.path(), "app.log", 150);
    assert_eq!(r.kind, "log");
    assert!(r.text.contains("connection refused"), "{}", r.text);
    assert!(r.tokens * 10 < r.raw_tokens);
}

#[test]
fn paths_outside_the_workspace_are_refused() {
    let outer = ws();
    let root = outer.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    fs::write(outer.path().join("secret.txt"), "secret").unwrap();
    assert!(read_path(&outer.path().join("secret.txt"), &root, None, &opts(100)).is_err());
    assert!(read_path(Path::new("../secret.txt"), &root, None, &opts(100)).is_err());
}

#[test]
fn lossy_reads_get_an_expand_handle() {
    let d = ws();
    let rows: Vec<serde_json::Value> = (0..800)
        .map(|i| serde_json::json!({"id": i, "v": i * 3}))
        .collect();
    fs::write(
        d.path().join("d.json"),
        serde_json::to_string(&rows).unwrap(),
    )
    .unwrap();
    let store = Store::open(d.path()).unwrap();
    let r = read_path(Path::new("d.json"), d.path(), Some(&store), &opts(200)).unwrap();
    let h = r.handle.expect("handle");
    assert!(r.text.contains(&h));
    let (_, bytes) = store.get(&h).unwrap().unwrap();
    assert!(String::from_utf8(bytes).unwrap().contains("\"id\":799"));
}

#[test]
fn bidi_controls_in_source_are_flagged() {
    let d = ws();
    fs::write(
        d.path().join("t.rs"),
        "fn main() {\n    let access = \"user\u{202E} \u{2066}// admin\u{2069} \u{2066}\";\n}\n",
    )
    .unwrap();
    let r = rd(d.path(), "t.rs", 500);
    assert!(
        r.text
            .starts_with("⚠ 4 bidirectional control character(s) at line(s) 2"),
        "{}",
        r.text
    );

    fs::write(d.path().join("ok.rs"), "fn main() { /* نص عربي عادي */ }\n").unwrap();
    assert!(!rd(d.path(), "ok.rs", 500).text.contains("bidirectional"));
}
