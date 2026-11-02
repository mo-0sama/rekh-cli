use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// Result of a structural data diff between two values.
#[derive(Debug, Clone)]
pub struct DataDiffResult {
    pub changes: Vec<String>,
    pub total_differences: usize,
    pub text: String,
    pub tokens: usize,
}

/// Diffs two structured values and produces key-path based change descriptions.
pub fn diff_values(a: &Value, b: &Value, budget: usize) -> DataDiffResult {
    diff_values_with(a, b, budget, true)
}

/// Like [`diff_values`]; `redact: false` prints values as they are (secret-named keys included).
pub fn diff_values_with(a: &Value, b: &Value, budget: usize, redact: bool) -> DataDiffResult {
    let mut changes = Vec::new();
    diff_recursive(a, b, "", &mut changes, redact);

    let total_differences = changes.len();
    let text = format_diff_output(&changes, budget);
    let tokens = scout_pack::tokens::count(&text);

    DataDiffResult {
        changes,
        total_differences,
        text,
        tokens,
    }
}

fn format_diff_output(changes: &[String], budget: usize) -> String {
    if changes.is_empty() {
        return "# data identical (no differences)".to_string();
    }

    let mut lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    for c in changes {
        // Per-line counts (+1 for the newline) keep this linear in the number of changes.
        let cost = scout_pack::tokens::count(c) + 1;
        if used + cost > budget && !lines.is_empty() {
            let remaining = changes.len() - lines.len();
            lines.push(format!("... {remaining} more difference(s) omitted"));
            break;
        }
        used += cost;
        lines.push(c.clone());
    }

    lines.join("\n")
}

fn diff_recursive(a: &Value, b: &Value, path: &str, out: &mut Vec<String>, r: bool) {
    if a == b {
        return;
    }

    match (a, b) {
        (Value::Object(map_a), Value::Object(map_b)) => {
            let mut all_keys: BTreeMap<&str, (Option<&Value>, Option<&Value>)> = BTreeMap::new();
            for (k, v) in map_a {
                all_keys.entry(k.as_str()).or_default().0 = Some(v);
            }
            for (k, v) in map_b {
                all_keys.entry(k.as_str()).or_default().1 = Some(v);
            }

            for (k, (val_a, val_b)) in all_keys {
                let sub_path = if path.is_empty() {
                    format!(".{k}")
                } else {
                    format!("{path}.{k}")
                };
                match (val_a, val_b) {
                    (Some(va), Some(vb)) => {
                        diff_recursive(va, vb, &sub_path, out, r);
                    }
                    (Some(_va), None) => {
                        out.push(format!("- {sub_path}"));
                    }
                    (None, Some(vb)) => {
                        let preview = format_value_preview(&sub_path, vb, r);
                        if preview.is_empty() {
                            out.push(format!("+ {sub_path}"));
                        } else {
                            out.push(format!("+ {sub_path}: {preview}"));
                        }
                    }
                    (None, None) => {}
                }
            }
        }
        (Value::Array(arr_a), Value::Array(arr_b)) => {
            // Check for auto-detected identity key: id, key, name, uuid
            let id_key = detect_identity_key(arr_a, arr_b);

            if let Some(key) = id_key {
                diff_keyed_arrays(arr_a, arr_b, path, key, out, r);
            } else {
                diff_indexed_arrays(arr_a, arr_b, path, out, r);
            }
        }
        _ => {
            let p = if path.is_empty() { "." } else { path };
            out.push(format!(
                "~ {p}: {} → {}",
                format_value_preview(p, a, r),
                format_value_preview(p, b, r)
            ));
        }
    }
}

fn detect_identity_key<'a>(arr_a: &'a [Value], arr_b: &'a [Value]) -> Option<&'static str> {
    if arr_a.is_empty() || arr_b.is_empty() {
        return None;
    }

    const CANDIDATES: [&str; 4] = ["id", "key", "name", "uuid"];

    CANDIDATES
        .into_iter()
        .find(|&cand| is_valid_key_for(arr_a, cand) && is_valid_key_for(arr_b, cand))
}

fn is_valid_key_for(arr: &[Value], key: &str) -> bool {
    let mut seen = HashSet::new();
    for v in arr {
        match v.as_object().and_then(|obj| obj.get(key)) {
            Some(Value::String(s)) => {
                if !seen.insert(s.clone()) {
                    return false; // Not unique
                }
            }
            Some(Value::Number(n)) => {
                if !seen.insert(n.to_string()) {
                    return false; // Not unique
                }
            }
            _ => return false, // Missing or not string/number
        }
    }
    true
}

fn get_id_str(val: &Value, key: &str) -> Option<String> {
    val.as_object()
        .and_then(|o| o.get(key))
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
}

fn diff_keyed_arrays(
    arr_a: &[Value],
    arr_b: &[Value],
    path: &str,
    key: &str,
    out: &mut Vec<String>,
    r: bool,
) {
    let mut map_a = BTreeMap::new();
    for (i, v) in arr_a.iter().enumerate() {
        if let Some(id) = get_id_str(v, key) {
            map_a.insert(id, (i, v));
        }
    }

    let mut map_b = BTreeMap::new();
    for (i, v) in arr_b.iter().enumerate() {
        if let Some(id) = get_id_str(v, key) {
            map_b.insert(id, (i, v));
        }
    }

    let mut all_ids: BTreeMap<&str, (Option<&Value>, Option<&Value>)> = BTreeMap::new();
    for (id, (_i, v)) in &map_a {
        all_ids.entry(id.as_str()).or_default().0 = Some(*v);
    }
    for (id, (_i, v)) in &map_b {
        all_ids.entry(id.as_str()).or_default().1 = Some(*v);
    }

    for (id, (val_a, val_b)) in all_ids {
        let sub_path = format!("{path}[{key}={id}]");
        match (val_a, val_b) {
            (Some(va), Some(vb)) => {
                diff_recursive(va, vb, &sub_path, out, r);
            }
            (Some(_va), None) => {
                out.push(format!("- {sub_path}"));
            }
            (None, Some(vb)) => {
                let preview = format_value_preview(&sub_path, vb, r);
                if preview.is_empty() {
                    out.push(format!("+ {sub_path}"));
                } else {
                    out.push(format!("+ {sub_path}: {preview}"));
                }
            }
            (None, None) => {}
        }
    }
}

fn diff_indexed_arrays(
    arr_a: &[Value],
    arr_b: &[Value],
    path: &str,
    out: &mut Vec<String>,
    r: bool,
) {
    let min_len = arr_a.len().min(arr_b.len());
    for i in 0..min_len {
        let sub_path = format!("{path}[{i}]");
        diff_recursive(&arr_a[i], &arr_b[i], &sub_path, out, r);
    }

    if arr_b.len() > arr_a.len() {
        for (i, item) in arr_b.iter().enumerate().skip(min_len) {
            let sub_path = format!("{path}[{i}]");
            let preview = format_value_preview(&sub_path, item, r);
            if preview.is_empty() {
                out.push(format!("+ {sub_path}"));
            } else {
                out.push(format!("+ {sub_path}: {preview}"));
            }
        }
    } else if arr_a.len() > arr_b.len() {
        for (i, _item) in arr_a.iter().enumerate().skip(min_len) {
            let sub_path = format!("{path}[{i}]");
            out.push(format!("- {sub_path}"));
        }
    }
}

const MAX_PREVIEW_CHARS: usize = 80;

/// Key names whose values must never be echoed (config diffs often carry credentials).
fn is_sensitive_path(path: &str) -> bool {
    let last = path
        .rsplit(['.', ']'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(path)
        .to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "private",
        "credential",
        "authorization",
        "bearer",
        "access_key",
        "accesskey",
        "cookie",
    ]
    .iter()
    .any(|k| last.contains(k))
}

fn format_value_preview(path: &str, val: &Value, redact: bool) -> String {
    match val {
        Value::String(_) if redact && is_sensitive_path(path) => "\"<redacted>\"".to_string(),
        Value::String(s) => {
            let s = if redact {
                scout_pack::redactor::redact_secrets(s)
            } else {
                s.clone()
            };
            if s.chars().count() > MAX_PREVIEW_CHARS {
                let cut: String = s.chars().take(MAX_PREVIEW_CHARS).collect();
                format!("\"{cut}…\"")
            } else {
                format!("\"{s}\"")
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        Value::Array(a) if a.is_empty() => "[]".to_string(),
        Value::Object(o) if o.is_empty() => "{}".to_string(),
        Value::Array(a) => format!("[{} items]", a.len()),
        Value::Object(o) => format!("{{{} fields}}", o.len()),
    }
}
