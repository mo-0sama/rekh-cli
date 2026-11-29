//! Structured-data token reduction.
//!
//! `process` detects JSON / NDJSON / CSV / TSV by content, optionally runs a jq-style query, then
//! picks the encoding with the fewest o200k tokens (TOON, compact JSON or CSV). When the result
//! still exceeds the budget it keeps the most informative rows and says how many were left out.

pub mod db;
pub mod diff;
pub mod env;
pub mod hotspot;
pub mod orm_schema;
pub mod parse;
pub mod query;
pub mod sample;
pub mod shape;
pub mod toon;

use anyhow::{anyhow, Result};
use rekh_pack::tokens::count;
use serde::Serialize;
use serde_json::Value;

pub use db::{
    audit_database, introspect_schema, DbAuditReport, ForeignKey, IndexSchema, NPlusOneFinding,
    TableSchema, UnindexedFkIssue,
};
pub use diff::{diff_values, diff_values_with, DataDiffResult};
pub use env::{check_env_drift, EnvDriftReport, EnvRead};
pub use hotspot::{
    build_hotspot_report, check_missing_cochanges, compute_cognitive_complexity, compute_hotspots,
    compute_hotspots_since, mine_cochange_edges, query_git_commit_counts,
    query_git_commit_counts_180d, CochangeAlert, HotspotEntry, HotspotReport,
};
pub use parse::{parse, parse_toml, parse_with_hint, parse_yaml, Format, Parsed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Auto,
    Toon,
    Json,
    Csv,
}

impl std::str::FromStr for Encoding {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "auto" => Ok(Self::Auto),
            "toon" => Ok(Self::Toon),
            "json" => Ok(Self::Json),
            "csv" => Ok(Self::Csv),
            other => Err(anyhow!("unknown format `{other}` (auto, toon, json, csv)")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub budget: usize,
    pub encoding: Encoding,
    pub query: Option<String>,
    pub shape: bool,
    /// Fixed number of rows instead of fitting the budget.
    pub sample: Option<usize>,
    pub redact: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            budget: 1500,
            encoding: Encoding::Auto,
            query: None,
            shape: false,
            sample: None,
            redact: true,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Output {
    pub text: String,
    pub detected: Format,
    pub encoding: &'static str,
    pub raw_tokens: usize,
    pub tokens: usize,
    pub total_rows: usize,
    pub omitted_rows: usize,
}

/// True when `raw` parses as structured data worth routing through [`process`].
pub fn looks_structured(raw: &str) -> bool {
    parse::parse(raw).is_some()
}

fn compact_json(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

fn encode_one(v: &Value, enc: Encoding) -> Option<(String, &'static str)> {
    match enc {
        Encoding::Toon => Some((toon::to_toon(v), "toon")),
        Encoding::Json => Some((compact_json(v), "json")),
        Encoding::Csv => toon::to_csv(v).map(|s| (s, "csv")),
        Encoding::Auto => None,
    }
}

fn encode_plain(v: &Value, enc: Encoding) -> (String, &'static str) {
    if let Some(r) = encode_one(v, enc) {
        return r;
    }
    if enc == Encoding::Csv {
        return (toon::to_toon(v), "toon");
    }
    let mut cands = vec![(toon::to_toon(v), "toon"), (compact_json(v), "json")];
    if let Some(c) = toon::to_csv(v) {
        cands.push((c, "csv"));
    }
    cands
        .into_iter()
        .min_by_key(|(t, _)| count(t))
        .expect("at least two candidates")
}

/// Replace long strings that repeat with `$n` references and list them once.
fn dedup_strings(v: &Value) -> Option<(Value, String)> {
    fn tally(v: &Value, m: &mut std::collections::HashMap<String, usize>) {
        match v {
            Value::String(s) if s.chars().count() >= 20 => *m.entry(s.clone()).or_insert(0) += 1,
            Value::Array(a) => a.iter().for_each(|x| tally(x, m)),
            Value::Object(o) => o.values().for_each(|x| tally(x, m)),
            _ => {}
        }
    }
    fn has_dollar(v: &Value) -> bool {
        match v {
            Value::String(s) => s.starts_with('$'),
            Value::Array(a) => a.iter().any(has_dollar),
            Value::Object(o) => o.values().any(has_dollar),
            _ => false,
        }
    }
    fn sub(v: &Value, ids: &std::collections::HashMap<String, usize>) -> Value {
        match v {
            Value::String(s) => ids
                .get(s)
                .map_or_else(|| v.clone(), |i| Value::String(format!("${i}"))),
            Value::Array(a) => Value::Array(a.iter().map(|x| sub(x, ids)).collect()),
            Value::Object(o) => {
                Value::Object(o.iter().map(|(k, x)| (k.clone(), sub(x, ids))).collect())
            }
            _ => v.clone(),
        }
    }
    if has_dollar(v) {
        return None;
    }
    let mut counts = std::collections::HashMap::new();
    tally(v, &mut counts);
    let mut repeated: Vec<(String, usize)> = counts.into_iter().filter(|(_, c)| *c >= 3).collect();
    if repeated.is_empty() {
        return None;
    }
    repeated.sort_by(|a, b| {
        (b.0.len() * b.1)
            .cmp(&(a.0.len() * a.1))
            .then(a.0.cmp(&b.0))
    });
    repeated.truncate(40);
    let ids: std::collections::HashMap<String, usize> = repeated
        .iter()
        .enumerate()
        .map(|(i, (s, _))| (s.clone(), i + 1))
        .collect();
    let legend = repeated
        .iter()
        .enumerate()
        .map(|(i, (s, _))| {
            format!(
                "${} = {}",
                i + 1,
                serde_json::to_string(s).unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some((sub(v, &ids), legend))
}

fn encode_best(v: &Value, enc: Encoding) -> (String, &'static str) {
    let (plain, name) = encode_plain(v, enc);
    if let Some((dv, legend)) = dedup_strings(v) {
        let (text, n2) = encode_plain(&dv, enc);
        let with_legend = format!("{text}\n# refs\n{legend}");
        if count(&with_legend) < count(&plain) {
            return (with_legend, n2);
        }
    }
    (plain, name)
}

fn truncate_strings(v: &Value, max: usize) -> Value {
    match v {
        Value::String(s) if s.chars().count() > max => {
            Value::String(format!("{}…", s.chars().take(max).collect::<String>()))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| truncate_strings(x, max)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), truncate_strings(x, max)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Collapse everything deeper than `depth` into a size placeholder.
fn prune_depth(v: &Value, depth: usize) -> Value {
    match v {
        Value::Array(a) if depth == 0 => Value::String(format!("[…{} items]", a.len())),
        Value::Object(o) if depth == 0 => Value::String(format!("{{…{} keys}}", o.len())),
        Value::Array(a) => Value::Array(a.iter().map(|x| prune_depth(x, depth - 1)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), prune_depth(x, depth - 1)))
                .collect(),
        ),
        other => other.clone(),
    }
}

struct Fitted {
    text: String,
    encoding: &'static str,
    total_rows: usize,
    omitted: usize,
}

fn footer(omitted: usize, total: usize) -> String {
    format!("\n… {omitted} of {total} rows omitted (most informative kept)")
}

fn pick_rows(rows: &[Value], order: &[usize], k: usize) -> Vec<Value> {
    let mut idx: Vec<usize> = order[..k].to_vec();
    idx.sort_unstable();
    idx.into_iter().map(|i| rows[i].clone()).collect()
}

fn fit(value: &Value, budget: usize, enc: Encoding, fixed_rows: Option<usize>) -> Fitted {
    let (full, name) = encode_best(value, enc);
    let located = sample::locate(value);
    let total = located.as_ref().map_or(0, |(_, r)| r.len());
    if fixed_rows.is_none() && count(&full) <= budget {
        return Fitted {
            text: full,
            encoding: name,
            total_rows: total,
            omitted: 0,
        };
    }

    if let Some((at, rows)) = located {
        let order = sample::prioritize(rows);
        let render = |k: usize, max_str: Option<usize>| {
            let mut v = sample::with_rows(value, &at, pick_rows(rows, &order, k));
            if let Some(m) = max_str {
                v = truncate_strings(&v, m);
            }
            let (mut text, n) = encode_best(&v, enc);
            if k < rows.len() {
                text.push_str(&footer(rows.len() - k, rows.len()));
            }
            (text, n)
        };
        if let Some(k) = fixed_rows {
            let k = k.min(rows.len());
            let (text, n) = render(k, None);
            return Fitted {
                text,
                encoding: n,
                total_rows: total,
                omitted: rows.len() - k,
            };
        }
        for max_str in [None, Some(120), Some(60), Some(30)] {
            // Estimate an upper bound from the average row cost so huge arrays stay cheap.
            let probe = rows.len().min(20);
            let probe_tokens =
                count(&encode_plain(&Value::Array(rows[..probe].to_vec()), enc).0).max(1);
            let per_row = (probe_tokens as f64 / probe as f64).max(1.0);
            let mut hi = ((budget as f64 / per_row) * 3.0) as usize + 8;
            hi = hi.min(rows.len());
            let (mut lo, mut best) = (0usize, 0usize);
            while lo <= hi {
                let mid = (lo + hi) / 2;
                if mid == 0 {
                    break;
                }
                if count(&render(mid, max_str).0) <= budget {
                    best = mid;
                    lo = mid + 1;
                } else {
                    hi = mid - 1;
                }
            }
            let enough = best >= rows.len().min(5);
            if best > 0 && (enough || max_str == Some(30)) {
                let (text, n) = render(best, max_str);
                return Fitted {
                    text,
                    encoding: n,
                    total_rows: total,
                    omitted: rows.len() - best,
                };
            }
        }
        let (text, n) = render(1, Some(30));
        return Fitted {
            text,
            encoding: n,
            total_rows: total,
            omitted: rows.len() - 1,
        };
    }

    // No array to sample: shorten strings, then prune depth until it fits.
    for max_str in [None, Some(200), Some(80), Some(40)] {
        for depth in [usize::MAX, 6, 4, 3, 2, 1] {
            let mut v = value.clone();
            if depth != usize::MAX {
                v = prune_depth(&v, depth);
            }
            if let Some(m) = max_str {
                v = truncate_strings(&v, m);
            }
            let (text, n) = encode_best(&v, enc);
            if count(&text) <= budget || (max_str == Some(40) && depth == 1) {
                return Fitted {
                    text,
                    encoding: n,
                    total_rows: 0,
                    omitted: 0,
                };
            }
        }
    }
    unreachable!()
}

pub fn process(raw: &str, opts: &Options) -> Result<Output> {
    let raw_tokens = count(raw);
    let redacted;
    let text = if opts.redact {
        redacted = rekh_pack::redact_secrets(raw);
        redacted.as_str()
    } else {
        raw
    };
    let parsed =
        parse::parse(text).ok_or_else(|| anyhow!("input is not JSON, NDJSON, CSV or TSV"))?;
    let mut value = parsed.value;
    if let Some(q) = &opts.query {
        value = query::run(q, &value)?;
    }

    let detected = parsed.format;
    if opts.shape {
        let mut shape_text = shape::render_shape(&value, opts.budget);
        if parsed.skipped_lines > 0 {
            shape_text.push_str(&format!(
                "\n# {} non-JSON lines skipped",
                parsed.skipped_lines
            ));
        }
        return Ok(Output {
            tokens: count(&shape_text),
            text: shape_text,
            detected,
            encoding: "shape",
            raw_tokens,
            total_rows: 0,
            omitted_rows: 0,
        });
    }

    let f = fit(&value, opts.budget, opts.encoding, opts.sample);
    Ok(Output {
        tokens: count(&f.text),
        text: f.text,
        detected,
        encoding: f.encoding,
        raw_tokens,
        total_rows: f.total_rows,
        omitted_rows: f.omitted,
    })
}
