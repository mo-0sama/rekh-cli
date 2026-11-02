//! A small jq-style query language (a deliberate subset, no external dependency).
//!
//! Paths:   `.a.b`  `.a[0]`  `.a[]`  `.a[2:5]`  `.["odd key"]`
//! Stages:  `select(.x == 1)`  `select(.name | test("re"))`  `map(.id)`  `{id, n: .a.b}`
//!          `length`  `keys`  `first`  `last`  `reverse`  `sort_by(.f)`  `count_by(.f)`  `limit(N)`
//! Stages are chained with `|`.

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde_json::{Map, Value};
use std::cmp::Ordering;

#[derive(Clone, Debug)]
enum Seg {
    Key(String),
    Index(i64),
    Iter,
    Slice(Option<i64>, Option<i64>),
}

enum Test {
    Truthy,
    Cmp(&'static str, Value),
    Regex(Regex),
    Contains(String),
}

struct Cond {
    path: Vec<Seg>,
    test: Test,
}

enum Stage {
    Path(Vec<Seg>),
    Select(Cond),
    Map(Vec<Stage>),
    Obj(Vec<(String, Vec<Seg>)>),
    Length,
    Keys,
    First,
    Last,
    Reverse,
    SortBy(Vec<Seg>),
    CountBy(Vec<Seg>),
    Limit(usize),
}

fn split_top(s: &str, sep: char) -> Vec<String> {
    let (mut parts, mut cur) = (Vec::new(), String::new());
    let (mut depth, mut quote, mut esc) = (0i32, false, false);
    for c in s.chars() {
        if quote {
            cur.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                quote = false;
            }
            continue;
        }
        match c {
            '"' => {
                quote = true;
                cur.push(c);
            }
            '(' | '[' | '{' => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' | '}' => {
                depth -= 1;
                cur.push(c);
            }
            c if c == sep && depth == 0 => parts.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    parts.push(cur);
    parts
}

fn parse_path(s: &str) -> Result<Vec<Seg>> {
    let s = s.trim();
    if !s.starts_with('.') {
        bail!("expected a path starting with '.', got `{s}`");
    }
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut segs = Vec::new();
    while i < chars.len() {
        match chars[i] {
            '.' => {
                i += 1;
                let st = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '-')
                {
                    i += 1;
                }
                if i > st {
                    segs.push(Seg::Key(chars[st..i].iter().collect()));
                }
            }
            '[' => {
                let end = chars[i..]
                    .iter()
                    .position(|&c| c == ']')
                    .map(|p| p + i)
                    .ok_or_else(|| anyhow!("unclosed [ in `{s}`"))?;
                let inner: String = chars[i + 1..end].iter().collect();
                let inner = inner.trim();
                segs.push(if inner.is_empty() {
                    Seg::Iter
                } else if inner.starts_with('"') {
                    Seg::Key(
                        serde_json::from_str(inner).map_err(|e| anyhow!("bad key {inner}: {e}"))?,
                    )
                } else if let Some((a, b)) = inner.split_once(':') {
                    let p = |x: &str| -> Result<Option<i64>> {
                        let x = x.trim();
                        Ok(if x.is_empty() { None } else { Some(x.parse()?) })
                    };
                    Seg::Slice(p(a)?, p(b)?)
                } else {
                    Seg::Index(inner.parse().map_err(|_| anyhow!("bad index `{inner}`"))?)
                });
                i = end + 1;
            }
            c => bail!("unexpected `{c}` in path `{s}`"),
        }
    }
    Ok(segs)
}

fn call_arg<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let s = s.trim();
    s.strip_prefix(name)?
        .trim_start()
        .strip_prefix('(')?
        .strip_suffix(')')
}

fn parse_cond(inner: &str) -> Result<Cond> {
    let parts = split_top(inner, '|');
    if parts.len() == 2 {
        let path = parse_path(&parts[0])?;
        let f = parts[1].trim();
        if let Some(arg) = call_arg(f, "test") {
            let pat: String = serde_json::from_str(arg.trim())?;
            return Ok(Cond {
                path,
                test: Test::Regex(Regex::new(&pat)?),
            });
        }
        if let Some(arg) = call_arg(f, "contains") {
            return Ok(Cond {
                path,
                test: Test::Contains(serde_json::from_str(arg.trim())?),
            });
        }
        bail!("unsupported filter `{f}` in select");
    }
    for op in ["==", "!=", ">=", "<=", ">", "<"] {
        // Operators outside quotes only; literals are parsed as JSON.
        let mut quote = false;
        let b = inner.as_bytes();
        let mut i = 0;
        while i + op.len() <= b.len() {
            if b[i] == b'"' {
                quote = !quote;
            }
            if !quote && &inner[i..i + op.len()] == op {
                let lhs = parse_path(&inner[..i])?;
                let rhs: Value = serde_json::from_str(inner[i + op.len()..].trim())
                    .map_err(|e| anyhow!("bad literal in select: {e}"))?;
                let op: &'static str = match op {
                    "==" => "==",
                    "!=" => "!=",
                    ">=" => ">=",
                    "<=" => "<=",
                    ">" => ">",
                    _ => "<",
                };
                return Ok(Cond {
                    path: lhs,
                    test: Test::Cmp(op, rhs),
                });
            }
            i += 1;
        }
    }
    Ok(Cond {
        path: parse_path(inner)?,
        test: Test::Truthy,
    })
}

fn parse_stage(s: &str) -> Result<Stage> {
    let s = s.trim();
    if s.starts_with('.') {
        return Ok(Stage::Path(parse_path(s)?));
    }
    if let Some(a) = call_arg(s, "select") {
        return Ok(Stage::Select(parse_cond(a)?));
    }
    if let Some(a) = call_arg(s, "map") {
        return Ok(Stage::Map(parse_pipeline(a)?));
    }
    if let Some(a) = call_arg(s, "sort_by") {
        return Ok(Stage::SortBy(parse_path(a)?));
    }
    if let Some(a) = call_arg(s, "count_by") {
        return Ok(Stage::CountBy(parse_path(a)?));
    }
    if let Some(a) = call_arg(s, "limit") {
        return Ok(Stage::Limit(a.trim().parse()?));
    }
    if let Some(body) = s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        let mut entries = Vec::new();
        for e in split_top(body, ',') {
            let e = e.trim();
            if e.is_empty() {
                continue;
            }
            match e.split_once(':') {
                Some((k, p)) => {
                    let k = k.trim().trim_matches('"').to_string();
                    entries.push((k, parse_path(p)?));
                }
                None => {
                    let k = e.trim_matches('"').to_string();
                    entries.push((k.clone(), vec![Seg::Key(k)]));
                }
            }
        }
        return Ok(Stage::Obj(entries));
    }
    Ok(match s {
        "length" => Stage::Length,
        "keys" => Stage::Keys,
        "first" => Stage::First,
        "last" => Stage::Last,
        "reverse" => Stage::Reverse,
        _ => bail!("unsupported query stage `{s}`"),
    })
}

fn parse_pipeline(s: &str) -> Result<Vec<Stage>> {
    split_top(s, '|').iter().map(|p| parse_stage(p)).collect()
}

fn walk(v: &Value, segs: &[Seg]) -> Vec<Value> {
    let Some((head, rest)) = segs.split_first() else {
        return vec![v.clone()];
    };
    let next: Vec<Value> = match (head, v) {
        (Seg::Key(k), Value::Object(m)) => vec![m.get(k).cloned().unwrap_or(Value::Null)],
        (Seg::Key(_), _) => vec![Value::Null],
        (Seg::Index(i), Value::Array(a)) => {
            let idx = if *i < 0 { a.len() as i64 + i } else { *i };
            vec![usize::try_from(idx)
                .ok()
                .and_then(|x| a.get(x))
                .cloned()
                .unwrap_or(Value::Null)]
        }
        (Seg::Index(_), _) => vec![Value::Null],
        (Seg::Iter, Value::Array(a)) => a.clone(),
        (Seg::Iter, Value::Object(m)) => m.values().cloned().collect(),
        (Seg::Iter, _) => vec![],
        (Seg::Slice(a, b), Value::Array(arr)) => {
            let n = arr.len() as i64;
            let norm = |x: i64| (if x < 0 { n + x } else { x }).clamp(0, n) as usize;
            let (lo, hi) = (a.map_or(0, norm), b.map_or(arr.len(), norm));
            vec![Value::Array(arr[lo.min(hi)..hi].to_vec())]
        }
        (Seg::Slice(..), _) => vec![Value::Null],
    };
    next.iter().flat_map(|n| walk(n, rest)).collect()
}

fn cmp_values(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x
            .as_f64()
            .partial_cmp(&y.as_f64())
            .unwrap_or(Ordering::Equal),
        (Value::String(x), Value::String(y)) => x.cmp(y),
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Less,
        (_, Value::Null) => Ordering::Greater,
        _ => a.to_string().cmp(&b.to_string()),
    }
}

fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Null | Value::Bool(false))
}

fn holds(c: &Cond, item: &Value) -> bool {
    walk(item, &c.path).iter().any(|v| match &c.test {
        Test::Truthy => truthy(v),
        Test::Regex(r) => v.as_str().is_some_and(|s| r.is_match(s)),
        Test::Contains(needle) => match v {
            Value::String(s) => s.contains(needle.as_str()),
            Value::Array(a) => a.iter().any(|x| x.as_str() == Some(needle.as_str())),
            _ => false,
        },
        Test::Cmp(op, rhs) => {
            if matches!(*op, "==" | "!=") {
                let eq = match (v, rhs) {
                    (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
                    _ => v == rhs,
                };
                eq == (*op == "==")
            } else {
                // Ordering comparisons only between like types.
                let comparable = matches!(
                    (v, rhs),
                    (Value::Number(_), Value::Number(_)) | (Value::String(_), Value::String(_))
                );
                comparable
                    && match (*op, cmp_values(v, rhs)) {
                        (">", o) => o == Ordering::Greater,
                        ("<", o) => o == Ordering::Less,
                        (">=", o) => o != Ordering::Less,
                        ("<=", o) => o != Ordering::Greater,
                        _ => false,
                    }
            }
        }
    })
}

fn apply(stage: &Stage, items: Vec<Value>) -> Result<Vec<Value>> {
    Ok(match stage {
        Stage::Path(segs) => items.iter().flat_map(|i| walk(i, segs)).collect(),
        Stage::Select(c) => items.into_iter().filter(|i| holds(c, i)).collect(),
        Stage::Map(sub) => items
            .into_iter()
            .map(|i| {
                let elems: Vec<Value> = match i {
                    Value::Array(a) => a,
                    Value::Object(m) => m.into_values().collect(),
                    other => vec![other],
                };
                let mut cur = elems;
                for s in sub {
                    cur = apply(s, cur)?;
                }
                Ok(Value::Array(cur))
            })
            .collect::<Result<_>>()?,
        Stage::Obj(entries) => items
            .iter()
            .map(|i| {
                let mut m = Map::new();
                for (k, p) in entries {
                    m.insert(
                        k.clone(),
                        walk(i, p).into_iter().next().unwrap_or(Value::Null),
                    );
                }
                Value::Object(m)
            })
            .collect(),
        Stage::Length => items
            .iter()
            .map(|i| {
                Value::from(match i {
                    Value::Array(a) => a.len(),
                    Value::Object(m) => m.len(),
                    Value::String(s) => s.chars().count(),
                    _ => 0,
                })
            })
            .collect(),
        Stage::Keys => items
            .iter()
            .map(|i| match i {
                Value::Object(m) => Value::Array(m.keys().cloned().map(Value::String).collect()),
                _ => Value::Null,
            })
            .collect(),
        Stage::First => items
            .iter()
            .map(|i| {
                i.as_array()
                    .and_then(|a| a.first())
                    .cloned()
                    .unwrap_or(Value::Null)
            })
            .collect(),
        Stage::Last => items
            .iter()
            .map(|i| {
                i.as_array()
                    .and_then(|a| a.last())
                    .cloned()
                    .unwrap_or(Value::Null)
            })
            .collect(),
        Stage::Reverse => items
            .into_iter()
            .map(|i| match i {
                Value::Array(mut a) => {
                    a.reverse();
                    Value::Array(a)
                }
                o => o,
            })
            .collect(),
        Stage::SortBy(p) => items
            .into_iter()
            .map(|i| match i {
                Value::Array(mut a) => {
                    let key = |v: &Value| walk(v, p).into_iter().next().unwrap_or(Value::Null);
                    a.sort_by(|x, y| cmp_values(&key(x), &key(y)));
                    Value::Array(a)
                }
                o => o,
            })
            .collect(),
        Stage::CountBy(p) => items
            .iter()
            .map(|i| {
                let mut counts: Vec<(String, u64)> = Vec::new();
                for e in i.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    let v = walk(e, p).into_iter().next().unwrap_or(Value::Null);
                    let k = match v {
                        Value::String(s) => s,
                        o => o.to_string(),
                    };
                    match counts.iter_mut().find(|(n, _)| *n == k) {
                        Some((_, c)) => *c += 1,
                        None => counts.push((k, 1)),
                    }
                }
                counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                Value::Object(
                    counts
                        .into_iter()
                        .map(|(k, c)| (k, Value::from(c)))
                        .collect(),
                )
            })
            .collect(),
        Stage::Limit(n) => items
            .into_iter()
            .map(|i| match i {
                Value::Array(mut a) => {
                    a.truncate(*n);
                    Value::Array(a)
                }
                o => o,
            })
            .collect(),
    })
}

/// Run `expr` against `input`. A single result is returned as is; several become an array.
pub fn run(expr: &str, input: &Value) -> Result<Value> {
    let stages = parse_pipeline(expr)?;
    let mut items = vec![input.clone()];
    for s in &stages {
        items = apply(s, items)?;
    }
    Ok(if items.len() == 1 {
        items.pop().unwrap_or(Value::Null)
    } else {
        Value::Array(items)
    })
}
