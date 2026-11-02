//! Schema inference: what is in this document, in a few hundred tokens.

use serde_json::Value;
use std::collections::BTreeMap;

const MAX_ENUM: usize = 8;
const ENUM_TRACK: usize = 24;

#[derive(Default)]
struct Node {
    seen: usize,
    types: BTreeMap<&'static str, usize>,
    obj_seen: usize,
    fields: BTreeMap<String, Node>,
    items: Option<Box<Node>>,
    arr_len: Option<(usize, usize)>,
    num: Option<(f64, f64)>,
    strlen: Option<(usize, usize)>,
    enums: BTreeMap<String, usize>,
    enum_overflow: bool,
    example: Option<String>,
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_i64() || n.is_u64() => "int",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn span<T: PartialOrd + Copy>(cur: Option<(T, T)>, x: T) -> Option<(T, T)> {
    Some(match cur {
        None => (x, x),
        Some((lo, hi)) => (if x < lo { x } else { lo }, if x > hi { x } else { hi }),
    })
}

impl Node {
    fn observe(&mut self, v: &Value) {
        self.seen += 1;
        *self.types.entry(type_name(v)).or_insert(0) += 1;
        match v {
            Value::Object(m) => {
                self.obj_seen += 1;
                for (k, child) in m {
                    self.fields.entry(k.clone()).or_default().observe(child);
                }
            }
            Value::Array(a) => {
                let n = a.len();
                self.arr_len = span(self.arr_len, n);
                let items = self.items.get_or_insert_with(Default::default);
                for it in a {
                    items.observe(it);
                }
            }
            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    self.num = span(self.num, f);
                }
                self.example.get_or_insert_with(|| n.to_string());
            }
            Value::String(s) => {
                self.strlen = span(self.strlen, s.chars().count());
                if s.chars().count() <= 40 && !self.enum_overflow {
                    if self.enums.len() >= ENUM_TRACK && !self.enums.contains_key(s) {
                        self.enum_overflow = true;
                        self.enums.clear();
                    } else {
                        *self.enums.entry(s.clone()).or_insert(0) += 1;
                    }
                } else {
                    self.enum_overflow = true;
                    self.enums.clear();
                }
                self.example
                    .get_or_insert_with(|| s.chars().take(40).collect());
            }
            Value::Bool(b) => {
                self.example.get_or_insert_with(|| b.to_string());
            }
            Value::Null => {}
        }
    }

    fn type_label(&self) -> String {
        let mut t: Vec<(&&str, &usize)> = self.types.iter().collect();
        t.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        t.iter().map(|(n, _)| **n).collect::<Vec<_>>().join("|")
    }
}

fn detail(n: &Node, string_total: usize) -> String {
    let mut parts = Vec::new();
    let strings = n.types.get("string").copied().unwrap_or(0);
    if strings > 0 {
        if !n.enum_overflow
            && !n.enums.is_empty()
            && n.enums.len() <= MAX_ENUM
            && strings >= 5
            && n.enums.len() * 2 <= strings
        {
            let mut e: Vec<(&String, &usize)> = n.enums.iter().collect();
            e.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let list: Vec<String> = e.iter().map(|(k, c)| format!("{k}:{c}")).collect();
            parts.push(format!("enum{{{}}}", list.join(",")));
        } else if let Some((lo, hi)) = n.strlen {
            let ex = n.example.clone().unwrap_or_default();
            parts.push(format!(
                "len {lo}..{hi} e.g. {}",
                serde_json::to_string(&ex).unwrap_or_default()
            ));
        }
        let _ = string_total;
    }
    if let Some((lo, hi)) = n.num {
        if lo == hi {
            parts.push(format!("= {lo}"));
        } else {
            parts.push(format!("{lo}..{hi}"));
        }
    }
    if n.types.contains_key("bool") && strings == 0 && n.num.is_none() {
        if let Some(ex) = &n.example {
            parts.push(format!("e.g. {ex}"));
        }
    }
    parts.join(" ")
}

fn render(
    n: &Node,
    name: &str,
    indent: usize,
    parent_objs: usize,
    max_depth: usize,
    out: &mut Vec<String>,
) {
    let pad = "  ".repeat(indent);
    let mut line = format!("{pad}{name}: {}", n.type_label());
    if parent_objs > 0 && n.seen < parent_objs {
        line.push_str(&format!(" ({}%)", n.seen * 100 / parent_objs));
    }
    if let Some((lo, hi)) = n.arr_len {
        if lo == hi {
            line.push_str(&format!(" [{lo}]"));
        } else {
            line.push_str(&format!(" [{lo}..{hi}]"));
        }
    }
    let d = detail(n, 0);
    if !d.is_empty() {
        line.push(' ');
        line.push_str(&d);
    }
    out.push(line);

    if indent + 1 >= max_depth {
        let hidden = n.fields.len() + n.items.as_ref().map_or(0, |i| i.fields.len());
        if hidden > 0 {
            out.push(format!("{pad}  … {hidden} nested fields"));
        }
        return;
    }
    for (k, child) in &n.fields {
        render(child, k, indent + 1, n.obj_seen, max_depth, out);
    }
    if let Some(items) = &n.items {
        if !items.fields.is_empty() {
            render(items, "[]", indent + 1, 0, max_depth, out);
        } else if items.seen > 0 {
            let d = detail(items, 0);
            out.push(
                format!("{pad}  []: {} {d}", items.type_label())
                    .trim_end()
                    .to_string(),
            );
        }
    }
}

pub fn infer(v: &Value) -> String {
    render_with_depth(v, 64)
}

fn render_with_depth(v: &Value, depth: usize) -> String {
    let mut root = Node::default();
    root.observe(v);
    let mut out = Vec::new();
    render(&root, "root", 0, 0, depth, &mut out);
    out.join("\n")
}

/// The most detailed shape that fits the token budget.
pub fn render_shape(v: &Value, budget: usize) -> String {
    for depth in (1..=16).rev() {
        let text = render_with_depth(v, depth);
        if scout_pack::tokens::count(&text) <= budget || depth == 1 {
            return text;
        }
    }
    unreachable!()
}
