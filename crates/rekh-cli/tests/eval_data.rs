//! Reproducible token-reduction benchmark for the data/read/changes features.
//! Run with `cargo test -p rekh-cli --test eval_data -- --nocapture` to print the table.

use rekh_pack::tokens::count;
use rekh_read::{read_path, ReadOptions};
use std::fs;
use std::path::Path;

struct Case {
    name: &'static str,
    raw: usize,
    out: usize,
    fact: bool,
    /// The same budget through the old line-based compressor (`rekh pack` before this work).
    baseline_fact: bool,
}

fn case(
    name: &'static str,
    raw: &str,
    budget: usize,
    out_tokens: usize,
    out_text: &str,
    pred: &dyn Fn(&str) -> bool,
) -> Case {
    Case {
        name,
        raw: count(raw),
        out: out_tokens,
        fact: pred(out_text),
        baseline_fact: pred(&rekh_pack::compress::compress(raw, budget).text),
    }
}

fn read(root: &Path, file: &str, budget: usize) -> rekh_read::Read {
    read_path(
        Path::new(file),
        root,
        None,
        &ReadOptions {
            budget,
            query: None,
            force: false,
        },
    )
    .unwrap()
}

fn pretty_api_json(n: usize) -> String {
    let rows: Vec<serde_json::Value> = (0..n)
        .map(|i| {
            serde_json::json!({
                "id": i,
                "user": {"name": format!("user{i}"), "email": format!("user{i}@example.com")},
                "status": if i == 1337 { "FAILED" } else { "ok" },
                "latency_ms": 20 + i % 13,
                "tags": ["a", "b"],
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({"data": rows, "meta": {"total": n}})).unwrap()
}

#[test]
fn data_read_benchmark() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let mut cases: Vec<Case> = Vec::new();

    // 1. pretty-printed API response with an envelope
    let api = pretty_api_json(2500);
    fs::write(r.join("api.json"), &api).unwrap();
    let out = read(r, "api.json", 1200);
    cases.push(case(
        "api.json (2500 records, pretty)",
        &api,
        1200,
        out.tokens,
        &out.text,
        &|t| t.contains("FAILED") && t.contains("2500"),
    ));

    // 2. minified one-line blob
    let blob: String =
        serde_json::to_string(&serde_json::from_str::<serde_json::Value>(&api).unwrap()).unwrap();
    fs::write(r.join("blob.json"), &blob).unwrap();
    let out = read(r, "blob.json", 1200);
    cases.push(case(
        "blob.json (same data, minified)",
        &blob,
        1200,
        out.tokens,
        &out.text,
        &|t| t.contains("FAILED"),
    ));

    // 3. NDJSON logs with one error
    let nd: String = (0..4000)
        .map(|i| {
            if i == 2999 {
                "{\"ts\":2999,\"level\":\"error\",\"msg\":\"connection refused\",\"svc\":\"db\"}\n".to_string()
            } else {
                format!("{{\"ts\":{i},\"level\":\"info\",\"msg\":\"request served\",\"svc\":\"web\",\"ms\":{}}}\n", 10 + i % 7)
            }
        })
        .collect();
    fs::write(r.join("events.ndjson"), &nd).unwrap();
    let out = read(r, "events.ndjson", 800);
    cases.push(case(
        "events.ndjson (4000 lines)",
        &nd,
        800,
        out.tokens,
        &out.text,
        &|t| t.contains("connection refused"),
    ));

    // 4. CSV export
    let csv: String = std::iter::once("id,region,amount,state\n".to_string())
        .chain((0..6000).map(|i| {
            format!(
                "{i},{},{}.{:02},{}\n",
                ["eu", "us", "ap"][i % 3],
                10 + i % 90,
                i % 100,
                if i == 4242 { "REFUNDED" } else { "paid" }
            )
        }))
        .collect();
    fs::write(r.join("sales.csv"), &csv).unwrap();
    let out = read(r, "sales.csv", 800);
    cases.push(case(
        "sales.csv (6000 rows)",
        &csv,
        800,
        out.tokens,
        &out.text,
        &|t| t.contains("REFUNDED"),
    ));

    // 5. lockfile
    let mut lock = String::from("version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"serde\",\n]\n");
    for i in 0..400 {
        lock.push_str(&format!("\n[[package]]\nname = \"dep{i}\"\nversion = \"1.{i}.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{:064x}\"\ndependencies = [\n \"serde\",\n]\n", i * 7919));
    }
    fs::write(r.join("Cargo.lock"), &lock).unwrap();
    let out = read(r, "Cargo.lock", 300);
    cases.push(case(
        "Cargo.lock (401 packages)",
        &lock,
        300,
        out.tokens,
        &out.text,
        &|t| t.contains("401 packages"),
    ));

    // 6. Arabic README
    let mut md = String::from(
        "# دليل المشروع\n\nأداة للبحث في الشيفرة دون اتصال بالإنترنت. تعمل على الأجهزة المحلية.\n",
    );
    for i in 0..80 {
        md.push_str(&format!("\n## القسم {i}\n\nهذه فقرة طويلة توضح تفاصيل القسم رقم {i} وكيفية استخدام الميزات المتاحة فيه بشكل كامل. تحتوي الفقرة على شرح إضافي وأمثلة عملية متعددة.\n\n```sh\nrekh run {i}\n```\n"));
    }
    fs::write(r.join("README.ar.md"), &md).unwrap();
    let out = read(r, "README.ar.md", 400);
    cases.push(case(
        "README.ar.md (81 sections, Arabic)",
        &md,
        400,
        out.tokens,
        &out.text,
        &|t| t.contains("# دليل المشروع — أداة للبحث في الشيفرة دون اتصال بالإنترنت."),
    ));

    // 7. Java stack-trace log
    let trace = "java.lang.IllegalStateException: pool exhausted\n\tat com.acme.Pool.take(Pool.java:88)\n\tat org.springframework.aop.A.invoke(A.java:1)\n\tat org.springframework.aop.B.invoke(B.java:2)\n\tat org.springframework.aop.C.invoke(C.java:3)\n\tat org.apache.catalina.D.run(D.java:4)\n\tat java.base/java.lang.Thread.run(Thread.java:833)\n";
    let log: String = (0..120)
        .map(|i| {
            format!(
                "2026-10-30 12:00:{:02} ERROR worker-{} failed\n{trace}",
                i % 60,
                i % 4
            )
        })
        .collect();
    fs::write(r.join("app.log"), &log).unwrap();
    let out = read(r, "app.log", 300);
    cases.push(case(
        "app.log (120 Java traces)",
        &log,
        300,
        out.tokens,
        &out.text,
        &|t| t.contains("com.acme.Pool.take"),
    ));

    // 8. plain `rekh data --shape` on the API response
    let shape = rekh_data::process(
        &api,
        &rekh_data::Options {
            budget: 400,
            shape: true,
            ..Default::default()
        },
    )
    .unwrap();
    cases.push(case(
        "api.json --shape",
        &api,
        400,
        shape.tokens,
        &shape.text,
        &|t| t.contains("status: string") && t.contains("latency_ms"),
    ));

    // 9. session handoff: long transcript with noise and repeated error
    let store = rekh_store::Store::open(r).unwrap();
    let mut transcript_raw = String::new();
    for i in 0..60 {
        transcript_raw.push_str(&format!(
            "{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"tool_use\",\"id\":\"call_{i}\",\"name\":\"Bash\",\"input\":{{\"command\":\"cargo build --bin service\"}}}}]}}}}\n\
             {{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"call_{i}\",\"is_error\":true,\"content\":\"error[E0425]: cannot find value 'CRITICAL_ROOT_CAUSE' in this scope (iter {i})\"}}]}}}}\n\
             {{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"Investigating service error {i}\"}}]}}}}\n"
        ));
    }
    let handoff_opts = rekh_read::handoff::HandoffOptions {
        session: "eval-handoff-sess",
        goal: Some("Fix critical service compilation"),
        transcript: Some(&transcript_raw),
        transcript_path: None,
        since: None,
        budget: 400,
    };
    let handoff = rekh_read::handoff::build_handoff(r, &store, &handoff_opts).unwrap();
    cases.push(case(
        "session transcript handoff",
        &transcript_raw,
        400,
        handoff.tokens,
        &handoff.markdown,
        &|t| t.contains("CRITICAL_ROOT_CAUSE") && t.contains("×60"),
    ));

    println!("\n| case | raw tokens | rekh tokens | reduction | key fact kept | old line compressor keeps it |\n|---|---:|---:|---:|---|---|");
    let mut reductions = Vec::new();
    for c in &cases {
        let red = 100.0 * (1.0 - c.out as f64 / c.raw as f64);
        reductions.push(red);
        println!(
            "| {} | {} | {} | {:.1}% | {} | {} |",
            c.name,
            c.raw,
            c.out,
            red,
            if c.fact { "yes" } else { "NO" },
            if c.baseline_fact { "yes" } else { "no" }
        );
    }
    reductions.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = reductions[reductions.len() / 2];
    println!(
        "| **median** | | | **{median:.1}%** | {}/{} | {}/{} |",
        cases.iter().filter(|c| c.fact).count(),
        cases.len(),
        cases.iter().filter(|c| c.baseline_fact).count(),
        cases.len()
    );

    for c in &cases {
        assert!(c.fact, "key fact lost in {}", c.name);
    }
    assert!(median >= 90.0, "median reduction {median:.1}% < 90%");
}
