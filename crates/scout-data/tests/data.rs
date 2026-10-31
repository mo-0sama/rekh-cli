use scout_data::{process, query, shape, toon, Encoding, Format, Options};
use serde_json::{json, Value};

fn opts(budget: usize) -> Options {
    Options {
        budget,
        ..Options::default()
    }
}

fn users(n: usize) -> Value {
    Value::Array(
        (0..n)
            .map(|i| {
                json!({
                    "id": i,
                    "name": format!("user{i}"),
                    "role": if i % 10 == 0 { "admin" } else { "member" },
                    "active": i % 7 != 0,
                })
            })
            .collect(),
    )
}

#[test]
fn toon_uniform_array_is_tabular() {
    let v = json!([{"id":1,"name":"Ada"},{"id":2,"name":"Bob"}]);
    assert_eq!(toon::to_toon(&v), "[2]{id,name}:\n  1,Ada\n  2,Bob");
}

#[test]
fn toon_nested_object_and_primitive_arrays() {
    let v = json!({"user":{"id":7,"tags":["a","b"]},"ok":true,"none":null});
    assert_eq!(
        toon::to_toon(&v),
        "none: null\nok: true\nuser:\n  id: 7\n  tags[2]: a,b"
    );
}

#[test]
fn toon_quotes_ambiguous_strings() {
    let v = json!({"a":"1","b":"true","c":"x,y","d":"","e":"plain text"});
    assert_eq!(
        toon::to_toon(&v),
        "a: \"1\"\nb: \"true\"\nc: \"x,y\"\nd: \"\"\ne: plain text"
    );
}

#[test]
fn toon_mixed_array_uses_list_items() {
    let v = json!({"items":[{"id":1,"extra":{"x":1}},{"id":2}]});
    let t = toon::to_toon(&v);
    assert!(t.starts_with("items[2]:\n  - extra:"), "{t}");
    assert!(t.contains("  - id: 2"), "{t}");
}

#[test]
fn csv_encoding_quotes_cells() {
    let v = json!([{"a":"x,y","b":2},{"a":"say \"hi\"","b":3}]);
    assert_eq!(
        toon::to_csv(&v).unwrap(),
        "a,b\n\"x,y\",2\n\"say \"\"hi\"\"\",3"
    );
    assert!(toon::to_csv(&json!({"a":1})).is_none());
}

#[test]
fn auto_encoding_beats_pretty_json_on_uniform_arrays() {
    let raw = serde_json::to_string_pretty(&users(40)).unwrap();
    let out = process(&raw, &opts(100_000)).unwrap();
    assert_eq!(out.detected, Format::Json);
    assert!(
        out.encoding == "toon" || out.encoding == "csv",
        "{}",
        out.encoding
    );
    assert!(
        out.tokens * 2 < out.raw_tokens,
        "expected >50% saving, got {} -> {}",
        out.raw_tokens,
        out.tokens
    );
}

#[test]
fn auto_picks_the_cheapest_candidate() {
    let v = json!({"a":{"b":{"c":1}}});
    let raw = v.to_string();
    let out = process(&raw, &opts(1000)).unwrap();
    let toon_t = scout_pack::tokens::count(&toon::to_toon(&v));
    let json_t = scout_pack::tokens::count(&v.to_string());
    assert_eq!(out.tokens, toon_t.min(json_t));
}

#[test]
fn minified_blob_is_never_lost() {
    // The old line-based compressor returned nothing for one huge line.
    let raw = serde_json::to_string(&users(3000)).unwrap();
    assert!(!raw.contains('\n'));
    let out = process(&raw, &opts(400)).unwrap();
    assert!(out.tokens <= 400, "{} tokens", out.tokens);
    assert!(out.omitted_rows > 0);
    assert!(out.text.contains("rows omitted"), "{}", out.text);
    assert!(out.text.contains("user0"), "head row must survive");
    assert!(out.text.contains("user2999"), "tail row must survive");
}

#[test]
fn sampling_keeps_the_anomalous_row() {
    let mut rows: Vec<Value> = (0..500)
        .map(|i| json!({"id": i, "status": "ok", "ms": 20 + (i % 5)}))
        .collect();
    rows[317] = json!({"id": 317, "status": "FAILED", "ms": 9000});
    let raw = Value::Array(rows).to_string();
    let out = process(&raw, &opts(250)).unwrap();
    assert!(out.omitted_rows > 0);
    assert!(
        out.text.contains("FAILED"),
        "anomaly dropped:\n{}",
        out.text
    );
}

#[test]
fn sampling_envelope_object_keeps_other_fields() {
    let v = json!({"meta":{"total":900},"data": users(900)});
    let out = process(&v.to_string(), &opts(300)).unwrap();
    assert!(out.text.contains("total: 900"), "{}", out.text);
    assert!(out.omitted_rows > 0);
}

#[test]
fn fixed_sample_count() {
    let out = process(
        &users(100).to_string(),
        &Options {
            sample: Some(4),
            ..opts(10_000)
        },
    )
    .unwrap();
    assert_eq!(out.omitted_rows, 96);
}

#[test]
fn ndjson_is_detected_and_tabulated() {
    let raw: String = (0..30)
        .map(|i| {
            let junk = if i % 10 == 0 { "not json\n" } else { "" };
            format!("{{\"ts\":{i},\"level\":\"info\",\"msg\":\"m{i}\"}}\n{junk}")
        })
        .collect();
    let out = process(&raw, &opts(10_000)).unwrap();
    assert_eq!(out.detected, Format::Ndjson);
    assert!(
        out.text.contains("[30]{") || out.text.starts_with("level,msg,ts\n"),
        "{}",
        out.text
    );
}

#[test]
fn csv_and_tsv_detection_with_type_inference() {
    let out = process("id,name,score\n1,Ada,9.5\n2,\"Bob, Jr\",7\n", &opts(1000)).unwrap();
    assert_eq!(out.detected, Format::Csv);
    assert!(out.text.contains("Bob, Jr") || out.text.contains("\"Bob, Jr\""));

    let tsv = process("a\tb\n1\t2\n3\t4\n", &opts(1000)).unwrap();
    assert_eq!(tsv.detected, Format::Tsv);

    // Leading zeros survive: not a number.
    let z = process("code,n\n007,1\n008,2\n", &opts(1000)).unwrap();
    assert!(z.text.contains("007"), "{}", z.text);
}

#[test]
fn prose_is_not_mistaken_for_data() {
    assert!(process(
        "Hello, world. This is text.\nSecond line, more text.\n",
        &opts(500)
    )
    .is_err());
    assert!(process("", &opts(500)).is_err());
}

#[test]
fn shape_summarises_without_values() {
    let out = process(
        &users(200).to_string(),
        &Options {
            shape: true,
            ..opts(500)
        },
    )
    .unwrap();
    assert!(out.text.contains("root: array [200]"), "{}", out.text);
    assert!(
        out.text.contains("role: string enum{member:"),
        "{}",
        out.text
    );
    assert!(out.text.contains("id: int 0..199"), "{}", out.text);
    assert!(out.tokens < out.raw_tokens / 5);
}

#[test]
fn shape_marks_optional_fields() {
    let v = json!([{"a":1,"b":"x"},{"a":2},{"a":3},{"a":4}]);
    let s = shape::infer(&v);
    assert!(s.contains("b: string (25%)"), "{s}");
}

#[test]
fn shape_depth_shrinks_to_fit() {
    let v = json!({"a":{"b":{"c":{"d":{"e":{"f":1}}}}},"x":[{"p":1,"q":{"r":2}}]});
    let tiny = shape::render_shape(&v, 12);
    let full = shape::render_shape(&v, 10_000);
    assert!(tiny.len() < full.len());
}

#[test]
fn query_paths_filters_and_projection() {
    let v = json!({"data": users(20)});
    let ids = query::run(".data[] | select(.role == \"admin\") | .id", &v).unwrap();
    assert_eq!(ids, json!([0, 10]));

    let proj = query::run(".data | map({id, name}) | limit(2)", &v).unwrap();
    assert_eq!(
        proj,
        json!([{"id":0,"name":"user0"},{"id":1,"name":"user1"}])
    );

    assert_eq!(query::run(".data | length", &v).unwrap(), json!(20));
    assert_eq!(query::run(".data[-1].id", &v).unwrap(), json!(19));
    assert_eq!(
        query::run(".data[2:4] | map(.id)", &v).unwrap(),
        json!([2, 3])
    );
    assert_eq!(
        query::run(".data | count_by(.role)", &v).unwrap(),
        json!({"admin":2,"member":18})
    );
    let regex = query::run(".data[] | select(.name | test(\"^user1[0-1]$\")) | .id", &v).unwrap();
    assert_eq!(regex, json!([10, 11]));
    let gt = query::run(".data[] | select(.id >= 18) | .id", &v).unwrap();
    assert_eq!(gt, json!([18, 19]));
}

#[test]
fn query_errors_are_clear() {
    let v = json!({});
    assert!(query::run("frobnicate", &v).is_err());
    assert!(query::run(".a[", &v).is_err());
}

#[test]
fn query_result_goes_through_the_encoder() {
    let v = json!({"data": users(300)});
    let out = process(
        &v.to_string(),
        &Options {
            query: Some(".data[] | select(.role == \"admin\") | {id, name}".into()),
            encoding: Encoding::Toon,
            ..opts(2000)
        },
    )
    .unwrap();
    assert!(out.text.contains("[30]{id,name}:"), "{}", out.text);
}

#[test]
fn repeated_long_strings_are_deduplicated() {
    let long = "https://example.com/a/very/long/repeated/url/path";
    let rows: Vec<Value> = (0..40)
        .map(|i| json!({"id": i, "url": long, "n": i}))
        .collect();
    let raw = Value::Array(rows).to_string();
    let out = process(&raw, &opts(100_000)).unwrap();
    assert!(out.text.contains("# refs"), "{}", out.text);
    assert_eq!(out.text.matches(long).count(), 1);
}

#[test]
fn secrets_are_redacted_before_encoding() {
    let raw = json!([{"k":"AKIAIOSFODNN7EXAMPLE","v":1},{"k":"x","v":2}]).to_string();
    let out = process(&raw, &opts(1000)).unwrap();
    assert!(!out.text.contains("AKIAIOSFODNN7EXAMPLE"), "{}", out.text);
}

#[test]
fn forced_formats() {
    let raw = users(5).to_string();
    for (enc, marker) in [
        (Encoding::Json, "[{"),
        (Encoding::Toon, "[5]{"),
        (Encoding::Csv, "id,"),
    ] {
        let out = process(
            &raw,
            &Options {
                encoding: enc,
                ..opts(10_000)
            },
        )
        .unwrap();
        assert!(
            out.text.contains(marker) || out.text.starts_with(marker),
            "{enc:?}: {}",
            out.text
        );
    }
}
