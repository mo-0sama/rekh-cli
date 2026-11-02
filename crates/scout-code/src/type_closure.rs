//! Type-Shape Closure: breadth-first search ($d \le 2$) over function parameter
//! and return types, polyglot primitive filtering, body-stripped type skeletons,
//! capped at a token budget cap (default 25% of brief budget).

use anyhow::Result;
use rusqlite::Connection;
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;

/// A body-stripped skeleton representation of a referenced custom type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeSkeleton {
    pub name: String,
    pub kind: String, // "struct", "enum", "interface", "class", "type"
    pub path: String, // relative file path
    pub line_start: usize,
    pub line_end: usize,
    pub skeleton: String,  // body-stripped declaration
    pub depth: usize,      // 1 (signature) or 2 (nested field type)
    pub token_cost: usize, // token count via scout_pack::tokens
}

/// Report summarizing the type-shape closure expansion and budget utilization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeClosureReport {
    pub skeletons: Vec<TypeSkeleton>,
    pub total_tokens: usize,
    pub budget_cap: usize,
    pub truncated_depth_2: bool,
}

/// Language-native primitives and common standard containers to filter out across 5 ecosystems.
pub const POLYGLOT_BUILTINS: &[&str] = &[
    // Rust primitives & standard types
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "bool",
    "char",
    "str",
    "String",
    "Option",
    "Result",
    "Vec",
    "Box",
    "Arc",
    "Rc",
    "Cell",
    "RefCell",
    "HashMap",
    "HashSet",
    "BTreeMap",
    "BTreeSet",
    "Mutex",
    "RwLock",
    "Self",
    "None",
    "Some",
    "Ok",
    "Err",
    // C# primitives & standard types
    "int",
    "uint",
    "short",
    "ushort",
    "long",
    "ulong",
    "byte",
    "sbyte",
    "float",
    "double",
    "decimal",
    "bool",
    "char",
    "string",
    "object",
    "void",
    "Task",
    "ValueTask",
    "IEnumerable",
    "ICollection",
    "IList",
    "List",
    "Dictionary",
    "IDictionary",
    "HashSet",
    "ISet",
    "Action",
    "Func",
    "Nullable",
    "Tuple",
    "ValueTuple",
    "Exception",
    // TypeScript & JavaScript primitives & runtime types
    "number",
    "string",
    "boolean",
    "any",
    "unknown",
    "never",
    "void",
    "null",
    "undefined",
    "symbol",
    "bigint",
    "Promise",
    "Array",
    "ReadonlyArray",
    "Record",
    "Map",
    "Set",
    "Object",
    "Function",
    "Error",
    // Python primitives & typing module
    "int",
    "str",
    "float",
    "bool",
    "bytes",
    "list",
    "dict",
    "set",
    "tuple",
    "Optional",
    "Union",
    "Any",
    "Callable",
    "None",
    "Coroutine",
    "Sequence",
    "Mapping",
    "Iterable",
    "Iterator",
    "Type",
    "Literal",
    // Go primitives & standard types
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "string",
    "bool",
    "byte",
    "rune",
    "error",
    "map",
    "slice",
    "chan",
];

/// Extract custom type identifiers from function parameter lists and return types.
pub fn extract_signature_types(signature: &str) -> Vec<String> {
    let builtins: HashSet<&'static str> = POLYGLOT_BUILTINS.iter().copied().collect();
    let re = regex::Regex::new(r"\b[A-Z][A-Za-z0-9_]*\b").expect("valid regex literal");
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    for mat in re.find_iter(signature) {
        let word = mat.as_str();
        if !builtins.contains(word) && word.len() > 1 && seen.insert(word.to_string()) {
            candidates.push(word.to_string());
        }
    }
    candidates
}

/// Compute type shape closure from seed symbols up to max_depth (1 or 2) under a token budget cap.
pub fn compute_type_shape_closure(
    conn: &Connection,
    root: &Path,
    seed_symbols: &[String],
    max_depth: usize,
    token_cap: usize,
) -> Result<TypeClosureReport> {
    let effective_depth = max_depth.clamp(1, 2);
    let mut resolved: Vec<TypeSkeleton> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();

    for sym in seed_symbols {
        if visited.insert(sym.clone()) {
            queue.push_back((sym.clone(), 1));
        }
    }

    let mut stmt = conn.prepare(
        "SELECT path, name, kind, line_start, line_end, signature
         FROM symbols
         WHERE name = ?1 AND kind IN ('struct', 'enum', 'interface', 'class', 'type')
         ORDER BY (path NOT LIKE '%test%') DESC, line_start ASC
         LIMIT 1",
    )?;

    while let Some((name, depth)) = queue.pop_front() {
        if depth > effective_depth {
            continue;
        }

        let row_opt = stmt
            .query_row(rusqlite::params![name], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, u32>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .ok();

        if let Some((path_str, sym_name, kind, line_start, line_end, _sig)) = row_opt {
            let full_path = root.join(&path_str);
            let content = match fs::read_to_string(&full_path) {
                Ok(c) => c,
                Err(_) => continue,
            };

            let lines: Vec<&str> = content.lines().collect();
            let start_idx = (line_start as usize).saturating_sub(1);
            let end_idx = (line_end as usize).min(lines.len());
            if start_idx >= lines.len() || start_idx >= end_idx {
                continue;
            }

            let raw_slice = lines[start_idx..end_idx].join("\n");
            let lang = Lang::from_path(&full_path);
            let body_stripped = strip_type_body(&raw_slice, lang);
            let token_cost = scout_pack::tokens::count(&body_stripped);

            // Queue depth 2 nested types
            if depth < effective_depth {
                let nested_types = extract_signature_types(&body_stripped);
                for nested in nested_types {
                    if visited.insert(nested.clone()) {
                        queue.push_back((nested, depth + 1));
                    }
                }
            }

            resolved.push(TypeSkeleton {
                name: sym_name,
                kind,
                path: path_str,
                line_start: line_start as usize,
                line_end: line_end as usize,
                skeleton: body_stripped,
                depth,
                token_cost,
            });
        }
    }

    // Token cap budget enforcement (e.g. 25% of brief budget)
    let total_tokens: usize = resolved.iter().map(|s| s.token_cost).sum();
    if total_tokens <= token_cap {
        return Ok(TypeClosureReport {
            skeletons: resolved,
            total_tokens,
            budget_cap: token_cap,
            truncated_depth_2: false,
        });
    }

    // If cap exceeded, keep depth 1 items and truncate/omit depth 2 items
    let mut budgeted_skeletons = Vec::new();
    let mut current_tokens = 0;
    let mut truncated_depth_2 = false;

    // Prioritize depth 1
    for item in resolved.iter().filter(|s| s.depth == 1) {
        if current_tokens + item.token_cost <= token_cap {
            current_tokens += item.token_cost;
            budgeted_skeletons.push(item.clone());
        }
    }

    // Pack depth 2 if room permits
    for item in resolved.iter().filter(|s| s.depth == 2) {
        if current_tokens + item.token_cost <= token_cap {
            current_tokens += item.token_cost;
            budgeted_skeletons.push(item.clone());
        } else {
            truncated_depth_2 = true;
        }
    }

    Ok(TypeClosureReport {
        skeletons: budgeted_skeletons,
        total_tokens: current_tokens,
        budget_cap: token_cap,
        truncated_depth_2,
    })
}

/// Strip implementation bodies and long comments from a type declaration,
/// preserving struct fields, enum variants + payloads, and interface methods.
pub fn strip_type_body(raw: &str, lang: Lang) -> String {
    let mut out = Vec::new();
    let mut in_long_doc = false;

    for line in raw.lines() {
        let trimmed = line.trim();

        // Strip multi-line doc comments longer than 1 line
        if (trimmed.starts_with("/**") || trimmed.starts_with("/*")) && !trimmed.ends_with("*/") {
            in_long_doc = true;
            out.push("    /// ... [doc comment elided]".to_string());
            continue;
        }
        if in_long_doc {
            if trimmed.ends_with("*/") {
                in_long_doc = false;
            }
            continue;
        }

        // Collapse empty lines
        if trimmed.is_empty() {
            continue;
        }

        out.push(line.to_string());
    }

    let joined = out.join("\n");
    // Use crate::skeleton to strip any embedded method bodies inside classes/interfaces
    crate::skeleton(&joined, lang)
}

/// Project interface contract: extract_type_closure(symbols: &[String], max_depth: usize) -> Vec<TypeSkeleton>
pub fn extract_type_closure(
    conn: &Connection,
    root: &Path,
    symbols: &[String],
    max_depth: usize,
) -> Vec<TypeSkeleton> {
    compute_type_shape_closure(conn, root, symbols, max_depth, usize::MAX)
        .map(|r| r.skeletons)
        .unwrap_or_default()
}

/// Formats the TypeClosureReport into a markdown prompt section with token budget cap.
pub fn build_type_shapes_section(
    conn: &Connection,
    root: &Path,
    sections: &[scout_core::Section],
    depth: usize,
    total_budget: usize,
) -> Option<scout_core::Section> {
    let token_cap = (total_budget * 25) / 100; // 25% budget cap
    let resolved_symbols = crate::typeshape::extract_resolved_symbols_from_sections(conn, sections);
    if resolved_symbols.is_empty() {
        return None;
    }

    let report =
        compute_type_shape_closure(conn, root, &resolved_symbols, depth, token_cap).ok()?;
    if report.skeletons.is_empty() {
        return None;
    }

    let mut text = format!(
        "## Type Shapes in Scope (Depth={}, Cap={} tokens)\n```rust\n",
        depth, token_cap
    );
    for s in &report.skeletons {
        text.push_str(&format!(
            "// {}:{} [depth {}]\n",
            s.path, s.line_start, s.depth
        ));
        text.push_str(&s.skeleton);
        text.push('\n');
    }
    text.push_str("```\n");

    let mut section = scout_core::Section::new("Type Shapes in Scope", false);
    section.items.push(scout_core::Item::new(text, 8.5));
    Some(section)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_signature_types() {
        let sig = "pub fn dispatch(req: DispatchRequest, policy: RetryPolicy) -> Result<TaskReceipt, EngineError>";
        let candidates = extract_signature_types(sig);
        assert!(candidates.contains(&"DispatchRequest".to_string()));
        assert!(candidates.contains(&"RetryPolicy".to_string()));
        assert!(candidates.contains(&"TaskReceipt".to_string()));
        assert!(candidates.contains(&"EngineError".to_string()));
        assert!(!candidates.contains(&"Result".to_string()));
    }

    #[test]
    fn test_strip_type_body() {
        let rust_struct = r#"
/**
 * Detailed documentation for Order
 * spanning multiple lines.
 */
pub struct Order {
    pub id: u64,
    pub items: Vec<OrderItem>,
}
impl Order {
    pub fn total(&self) -> u64 {
        self.items.iter().map(|i| i.price).sum()
    }
}
"#;
        let stripped = strip_type_body(rust_struct, Lang::Rust);
        assert!(stripped.contains("pub struct Order"));
        assert!(stripped.contains("pub id: u64"));
        assert!(stripped.contains("... [doc comment elided]"));
    }
}
