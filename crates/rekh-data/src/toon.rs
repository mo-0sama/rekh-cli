//! TOON (Token-Oriented Object Notation) and CSV encoders.
//!
//! Uniform arrays of flat objects become a header plus one row per element, so field names are
//! paid for once instead of once per element.

use serde_json::Value;
use std::collections::BTreeSet;

fn is_primitive(v: &Value) -> bool {
    !matches!(v, Value::Array(_) | Value::Object(_))
}

fn needs_quotes(s: &str) -> bool {
    if s.is_empty() || s != s.trim() {
        return true;
    }
    if matches!(s, "true" | "false" | "null") || s.starts_with('-') {
        return true;
    }
    if s.parse::<f64>().is_ok() {
        return true;
    }
    s.chars().any(|c| {
        matches!(
            c,
            ',' | ':' | '"' | '\\' | '[' | ']' | '{' | '}' | '\n' | '\r' | '\t'
        )
    })
}

fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn scalar(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            if needs_quotes(s) {
                quote(s)
            } else {
                s.clone()
            }
        }
        _ => String::new(),
    }
}

fn key(k: &str) -> String {
    let ok = !k.is_empty()
        && k.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && k.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    if ok {
        k.to_string()
    } else {
        quote(k)
    }
}

/// The shared field list when `arr` is a non-empty array of flat objects with identical keys.
pub fn tabular_fields(arr: &[Value]) -> Option<Vec<String>> {
    let first = arr.first()?.as_object()?;
    let keys: BTreeSet<&String> = first.keys().collect();
    if keys.is_empty() {
        return None;
    }
    for v in arr {
        let o = v.as_object()?;
        if o.len() != keys.len()
            || !o.keys().all(|k| keys.contains(k))
            || !o.values().all(is_primitive)
        {
            return None;
        }
    }
    Some(first.keys().cloned().collect())
}

pub fn to_toon(v: &Value) -> String {
    let mut out = Vec::new();
    match v {
        Value::Object(_) => write_object(v, 0, &mut out),
        Value::Array(a) => write_array("", a, 0, &mut out),
        other => out.push(scalar(other)),
    }
    out.join("\n")
}

fn pad(n: usize) -> String {
    " ".repeat(n * 2)
}

fn write_object(v: &Value, depth: usize, out: &mut Vec<String>) {
    let Some(map) = v.as_object() else { return };
    for (k, val) in map {
        write_field(&key(k), val, depth, out);
    }
}

fn write_field(k: &str, val: &Value, depth: usize, out: &mut Vec<String>) {
    match val {
        Value::Object(m) => {
            out.push(format!("{}{k}:", pad(depth)));
            if !m.is_empty() {
                write_object(val, depth + 1, out);
            }
        }
        Value::Array(a) => write_array(k, a, depth, out),
        other => out.push(format!("{}{k}: {}", pad(depth), scalar(other))),
    }
}

fn write_array(k: &str, a: &[Value], depth: usize, out: &mut Vec<String>) {
    let p = pad(depth);
    if a.iter().all(is_primitive) {
        let items: Vec<String> = a.iter().map(scalar).collect();
        out.push(
            format!("{p}{k}[{}]: {}", a.len(), items.join(","))
                .trim_end()
                .to_string(),
        );
        return;
    }
    if let Some(fields) = tabular_fields(a) {
        let header: Vec<String> = fields.iter().map(|f| key(f)).collect();
        out.push(format!("{p}{k}[{}]{{{}}}:", a.len(), header.join(",")));
        for row in a {
            let o = row.as_object().expect("tabular rows are objects");
            let cells: Vec<String> = fields.iter().map(|f| scalar(&o[f])).collect();
            out.push(format!("{}{}", pad(depth + 1), cells.join(",")));
        }
        return;
    }
    out.push(format!("{p}{k}[{}]:", a.len()));
    for item in a {
        write_list_item(item, depth + 1, out);
    }
}

fn write_list_item(item: &Value, depth: usize, out: &mut Vec<String>) {
    let p = pad(depth);
    match item {
        Value::Object(m) if !m.is_empty() => {
            // First field rides on the hyphen line; the rest align under it.
            let mut lines = Vec::new();
            write_object(item, depth + 1, &mut lines);
            let inner = pad(depth + 1);
            for (i, l) in lines.into_iter().enumerate() {
                if i == 0 {
                    out.push(format!("{p}- {}", l.strip_prefix(&inner).unwrap_or(&l)));
                } else {
                    out.push(l);
                }
            }
        }
        Value::Object(_) => out.push(format!("{p}-")),
        Value::Array(a) => {
            let mut lines = Vec::new();
            write_array("", a, depth + 1, &mut lines);
            let inner = pad(depth + 1);
            for (i, l) in lines.into_iter().enumerate() {
                if i == 0 {
                    out.push(format!("{p}- {}", l.strip_prefix(&inner).unwrap_or(&l)));
                } else {
                    out.push(l);
                }
            }
        }
        other => out.push(format!("{p}- {}", scalar(other))),
    }
}

fn csv_cell(v: &Value) -> String {
    let s = match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if s.contains([',', '"', '\n', '\r']) || s != s.trim() {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// CSV for a uniform array of flat objects; `None` for any other shape.
pub fn to_csv(v: &Value) -> Option<String> {
    let arr = v.as_array()?;
    let fields = tabular_fields(arr)?;
    let mut lines = vec![fields
        .iter()
        .map(|f| csv_cell(&Value::String(f.clone())))
        .collect::<Vec<_>>()
        .join(",")];
    for row in arr {
        let o = row.as_object()?;
        lines.push(
            fields
                .iter()
                .map(|f| csv_cell(&o[f]))
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    Some(lines.join("\n"))
}
