//! Content sniffing and parsing. Detection looks at the bytes, never the file extension.

use serde::Serialize;
use serde_json::{Map, Number, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Json,
    Ndjson,
    Csv,
    Tsv,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Ndjson => "ndjson",
            Format::Csv => "csv",
            Format::Tsv => "tsv",
        }
    }
}

pub struct Parsed {
    pub format: Format,
    pub value: Value,
    /// NDJSON lines that were not valid JSON and were left out.
    pub skipped_lines: usize,
}

pub fn parse(raw: &str) -> Option<Parsed> {
    let text = raw.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with('{') || text.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<Value>(text) {
            return Some(Parsed {
                format: Format::Json,
                value,
                skipped_lines: 0,
            });
        }
        if let Some(p) = parse_ndjson(text) {
            return Some(p);
        }
        return None;
    }
    parse_delimited_table(text)
}

fn parse_ndjson(text: &str) -> Option<Parsed> {
    let mut rows = Vec::new();
    let mut skipped = 0usize;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match serde_json::from_str::<Value>(line) {
            Ok(v) => rows.push(v),
            Err(_) => skipped += 1,
        }
    }
    // Require a clear majority of valid lines so pretty-printed broken JSON is not mistaken for it.
    if rows.len() >= 2 && rows.len() >= skipped * 4 {
        Some(Parsed {
            format: Format::Ndjson,
            value: Value::Array(rows),
            skipped_lines: skipped,
        })
    } else {
        None
    }
}

/// Parse RFC-4180-style delimited text (quotes, doubled quotes, CRLF).
pub fn split_records(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cell.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                cell.push(c);
            }
        } else if c == '"' && cell.is_empty() {
            in_quotes = true;
        } else if c == delim {
            row.push(std::mem::take(&mut cell));
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut cell));
            rows.push(std::mem::take(&mut row));
        } else {
            cell.push(c);
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|r| !(r.len() == 1 && r[0].trim().is_empty()));
    rows
}

fn parse_delimited_table(text: &str) -> Option<Parsed> {
    for (delim, format) in [
        (',', Format::Csv),
        ('\t', Format::Tsv),
        (';', Format::Csv),
        ('|', Format::Csv),
    ] {
        let rows = split_records(text, delim);
        if rows.len() < 2 {
            continue;
        }
        let width = rows[0].len();
        if width < 2 || rows.iter().any(|r| r.len() != width) {
            continue;
        }
        let header: Vec<String> = rows[0].iter().map(|h| h.trim().to_string()).collect();
        // Header cells are short labels, not sentences.
        let label = |h: &String| {
            !h.is_empty()
                && h.chars().count() <= 48
                && h.split_whitespace().count() <= 4
                && !h.ends_with(['.', '!', '?'])
        };
        if !header.iter().all(label) {
            continue;
        }
        let mut seen = std::collections::HashSet::new();
        if !header.iter().all(|h| seen.insert(h.clone())) {
            continue;
        }
        let records = rows[1..]
            .iter()
            .map(|r| {
                let mut m = Map::new();
                for (k, v) in header.iter().zip(r) {
                    m.insert(k.clone(), infer_cell(v));
                }
                Value::Object(m)
            })
            .collect();
        return Some(Parsed {
            format,
            value: Value::Array(records),
            skipped_lines: 0,
        });
    }
    None
}

/// Typed inference that never changes the text: `007` and `1.50` stay strings.
fn infer_cell(s: &str) -> Value {
    if s.is_empty() {
        return Value::Null;
    }
    match s {
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        _ => {}
    }
    if let Ok(i) = s.parse::<i64>() {
        if i.to_string() == s {
            return Value::Number(i.into());
        }
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() && s.contains('.') && format!("{f}") == s {
            if let Some(n) = Number::from_f64(f) {
                return Value::Number(n);
            }
        }
    }
    Value::String(s.to_string())
}
