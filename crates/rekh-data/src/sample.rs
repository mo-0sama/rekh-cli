//! Budgeted row selection: keep the rows an LLM most needs, in their original order.
//!
//! Priority: head and tail rows, then anomalies (rare values, missing keys, numeric outliers),
//! then one representative per near-duplicate cluster, then an even stride through the rest.

use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub enum RowsAt {
    Root,
    Field(String),
}

/// The array worth sampling: the root array, or the largest array field of a root object.
pub fn locate(v: &Value) -> Option<(RowsAt, &Vec<Value>)> {
    match v {
        Value::Array(a) if a.len() >= 2 => Some((RowsAt::Root, a)),
        Value::Object(m) => m
            .iter()
            .filter_map(|(k, f)| f.as_array().map(|a| (k, a)))
            .filter(|(_, a)| a.len() >= 2)
            .max_by_key(|(_, a)| a.len())
            .map(|(k, a)| (RowsAt::Field(k.clone()), a)),
        _ => None,
    }
}

pub fn with_rows(v: &Value, at: &RowsAt, rows: Vec<Value>) -> Value {
    match (at, v) {
        (RowsAt::Root, _) => Value::Array(rows),
        (RowsAt::Field(k), Value::Object(m)) => {
            let mut m = m.clone();
            m.insert(k.clone(), Value::Array(rows));
            Value::Object(m)
        }
        _ => v.clone(),
    }
}

fn signature(v: &Value, distinct_ok: bool) -> Option<String> {
    match v {
        Value::String(s) if distinct_ok => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => Some("null".to_string()),
        _ => None,
    }
}

/// Anomaly score per row; higher means rarer.
fn anomaly_scores(rows: &[Value]) -> Vec<f64> {
    let mut distinct: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut present: HashMap<&str, usize> = HashMap::new();
    for r in rows {
        if let Some(o) = r.as_object() {
            for (k, v) in o {
                *present.entry(k).or_insert(0) += 1;
                if let Value::String(s) = v {
                    let set = distinct.entry(k).or_default();
                    if set.len() <= 32 {
                        set.insert(s);
                    }
                }
            }
        }
    }
    let mut freq: HashMap<(&str, String), usize> = HashMap::new();
    let mut nums: HashMap<&str, Vec<f64>> = HashMap::new();
    for r in rows {
        if let Some(o) = r.as_object() {
            for (k, v) in o {
                let low_card = distinct.get(k.as_str()).is_some_and(|s| s.len() <= 32);
                if let Some(sig) = signature(v, low_card) {
                    *freq.entry((k, sig)).or_insert(0) += 1;
                }
                if let Some(f) = v.as_f64() {
                    nums.entry(k).or_default().push(f);
                }
            }
        }
    }
    let stats: HashMap<&str, (f64, f64)> = nums
        .iter()
        .filter(|(_, xs)| xs.len() >= 8)
        .map(|(k, xs)| {
            let n = xs.len() as f64;
            let mean = xs.iter().sum::<f64>() / n;
            let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n;
            (*k, (mean, var.sqrt()))
        })
        .collect();
    let total = rows.len();
    rows.iter()
        .map(|r| {
            let Some(o) = r.as_object() else { return 0.0 };
            let mut score = 0.0;
            for (k, v) in o {
                let low_card = distinct.get(k.as_str()).is_some_and(|s| s.len() <= 32);
                if let Some(sig) = signature(v, low_card) {
                    let f = freq.get(&(k.as_str(), sig)).copied().unwrap_or(1);
                    // A value shared by almost every row carries no signal.
                    if f * 2 < total {
                        score += 1.0 / f as f64;
                    }
                }
                if let Some((mean, sd)) = stats.get(k.as_str()) {
                    if let Some(x) = v.as_f64() {
                        if *sd > 0.0 && (x - mean).abs() > 3.0 * sd {
                            score += 1.0;
                        }
                    }
                }
            }
            for (k, c) in &present {
                if !o.contains_key(*k) && c * 2 < total * 2 && *c < total {
                    score += 1.0 / (total - c) as f64;
                }
            }
            score
        })
        .collect()
}

/// All row indices, most important first.
pub fn prioritize(rows: &[Value]) -> Vec<usize> {
    let n = rows.len();
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut push = |i: usize, order: &mut Vec<usize>| {
        if i < n && !seen[i] {
            seen[i] = true;
            order.push(i);
        }
    };
    for i in [0, n.saturating_sub(1), 1, n.saturating_sub(2), 2] {
        push(i, &mut order);
    }

    let scores = anomaly_scores(rows);
    let mut anomalous: Vec<usize> = (0..n).filter(|&i| scores[i] > 0.0).collect();
    anomalous.sort_by(|&a, &b| {
        scores[b]
            .partial_cmp(&scores[a])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });

    // Cluster representatives; bounded so a huge array stays cheap.
    let probe = n.min(2000);
    let texts: Vec<String> = rows[..probe].iter().map(|r| r.to_string()).collect();
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let reps: Vec<usize> = scout_pack::simhash::group(&refs, 6)
        .into_iter()
        .map(|(i, _)| i)
        .collect();

    let (mut a, mut b) = (anomalous.into_iter(), reps.into_iter());
    loop {
        let (x, y) = (a.next(), b.next());
        if x.is_none() && y.is_none() {
            break;
        }
        if let Some(i) = x {
            push(i, &mut order);
        }
        if let Some(i) = y {
            push(i, &mut order);
        }
    }
    // Even stride through whatever is left.
    let rest: Vec<usize> = (0..n).filter(|&i| !seen[i]).collect();
    let mut stride_order = Vec::with_capacity(rest.len());
    let mut step = rest.len().max(1);
    let mut taken = vec![false; rest.len()];
    while stride_order.len() < rest.len() {
        let mut i = 0;
        while i < rest.len() {
            if !taken[i] {
                taken[i] = true;
                stride_order.push(rest[i]);
            }
            i += step;
        }
        step = (step / 2).max(1);
    }
    order.extend(stride_order);
    order
}
