use anyhow::Result;
use rusqlite::{params, Connection};
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeShape {
    pub name: String,
    pub kind: String,
    pub path: String,
    pub line_start: u32,
    pub line_end: u32,
    pub skeleton: String,
    pub depth: usize,
}

const COMMON_BUILTINS: &[&str] = &[
    "Option",
    "Result",
    "Vec",
    "String",
    "str",
    "bool",
    "char",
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
    "Box",
    "Arc",
    "Rc",
    "Cell",
    "RefCell",
    "Mutex",
    "RwLock",
    "HashMap",
    "HashSet",
    "BTreeMap",
    "BTreeSet",
    "None",
    "Some",
    "Ok",
    "Err",
    "Self",
    "Task",
    "List",
    "Dictionary",
    "IEnumerable",
    "IList",
    "Action",
    "Func",
    "Array",
    "Promise",
    "Record",
    "Map",
    "Set",
    "Error",
    "int",
    "string",
    "boolean",
    "number",
    "void",
    "any",
    "unknown",
    "never",
    "True",
    "False",
    "Exception",
    "Tuple",
    "int32",
    "int64",
    "float32",
    "float64",
    "byte",
];

/// Extract potential custom type identifiers referenced in a signature or code block.
pub fn extract_candidate_types(text: &str) -> Vec<String> {
    let builtins: HashSet<&'static str> = COMMON_BUILTINS.iter().copied().collect();
    let re = regex::Regex::new(r"\b[A-Z][A-Za-z0-9_]*\b").unwrap();
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    for mat in re.find_iter(text) {
        let word = mat.as_str();
        if !builtins.contains(word) && word.len() > 1 && seen.insert(word.to_string()) {
            candidates.push(word.to_string());
        }
    }
    candidates
}

/// Extract symbols that are already resolved/present in brief sections by verifying against indexed symbols.
pub fn extract_resolved_symbols_from_sections(
    conn: &Connection,
    sections: &[scout_core::Section],
) -> Vec<String> {
    let mut stmt = match conn.prepare(
        "SELECT 1 FROM symbols
         WHERE name = ?1 AND kind IN ('struct', 'enum', 'interface', 'class', 'type')
         LIMIT 1",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };

    let mut found = Vec::new();
    let mut seen = HashSet::new();

    for s in sections {
        if s.title.contains("Type Shapes") {
            continue;
        }
        for item in &s.items {
            let candidates = extract_candidate_types(&item.text);
            for c in candidates {
                if seen.insert(c.clone()) {
                    let exists = stmt.exists(params![c]).unwrap_or(false);
                    if exists {
                        found.push(c);
                    }
                }
            }
        }
    }
    found
}

/// Resolve type shapes for an explicit list of symbol names up to `max_depth` (1 or 2).
pub fn resolve_type_shapes_for_symbols(
    conn: &Connection,
    root: &Path,
    symbols: &[String],
    max_depth: usize,
) -> Result<Vec<TypeShape>> {
    if symbols.is_empty() {
        return Ok(Vec::new());
    }

    let mut resolved = Vec::new();
    let mut visited_names = HashSet::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();

    for name in symbols {
        if visited_names.insert(name.clone()) {
            queue.push_back((name.clone(), 1));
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
        if depth > max_depth {
            continue;
        }

        let row_opt = stmt
            .query_row(params![name], |r| {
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

            let type_slice = lines[start_idx..end_idx].join("\n");
            let lang = Lang::from_path(&full_path);
            let skel = crate::skeleton(&type_slice, lang);
            let compact_skel = clean_skeleton(&skel);

            // Discover nested types in this skeleton for next depth level
            if depth < max_depth {
                let nested = extract_candidate_types(&compact_skel);
                for n in nested {
                    if visited_names.insert(n.clone()) {
                        queue.push_back((n, depth + 1));
                    }
                }
            }

            resolved.push(TypeShape {
                name: sym_name,
                kind,
                path: path_str,
                line_start,
                line_end,
                skeleton: compact_skel,
                depth,
            });
        }
    }

    Ok(resolved)
}

/// Resolve type shapes for custom types referenced in `text` or for a specific symbol, up to `max_depth`.
pub fn resolve_type_shapes(
    conn: &Connection,
    root: &Path,
    source_text: &str,
    max_depth: usize,
) -> Result<Vec<TypeShape>> {
    let initial_candidates = extract_candidate_types(source_text);
    resolve_type_shapes_for_symbols(conn, root, &initial_candidates, max_depth)
}

fn clean_skeleton(skel: &str) -> String {
    // Strip empty lines and excessive whitespace, retain structural type definition
    let lines: Vec<&str> = skel
        .lines()
        .map(|l| l.trim_end())
        .filter(|l| !l.trim().is_empty())
        .collect();
    lines.join("\n")
}

/// Format resolved type shapes into a compact Markdown section.
pub fn format_type_shapes_section(shapes: &[TypeShape], depth: usize) -> String {
    if shapes.is_empty() {
        return String::new();
    }

    let mut out = format!("## Type Shapes in Scope (Auto-Resolved, Depth={depth})\n```rust\n");
    for s in shapes {
        out.push_str(&format!("// {}:{}\n", s.path, s.line_start));
        out.push_str(&s.skeleton);
        out.push('\n');
    }
    out.push_str("```\n");
    out
}

/// Build a budgeted "Type Shapes in Scope" section from symbols already resolved in the brief.
pub fn build_type_shapes_section(
    conn: &Connection,
    root: &Path,
    sections: &[scout_core::Section],
    depth: usize,
    budget: usize,
) -> Option<scout_core::Section> {
    let effective_depth = depth.clamp(1, 2);
    let resolved_symbols = extract_resolved_symbols_from_sections(conn, sections);
    if resolved_symbols.is_empty() {
        return None;
    }

    let shapes =
        resolve_type_shapes_for_symbols(conn, root, &resolved_symbols, effective_depth).ok()?;
    if shapes.is_empty() {
        return None;
    }

    let type_sec_text = format_type_shapes_section(&shapes, effective_depth);
    let token_count = scout_pack::tokens::count(&type_sec_text);
    if token_count > budget {
        // If the complete text exceeds the whole budget, attempt depth 1 fallback
        if effective_depth > 1 {
            let depth1_shapes: Vec<TypeShape> =
                shapes.into_iter().filter(|s| s.depth == 1).collect();
            if !depth1_shapes.is_empty() {
                let fallback_text = format_type_shapes_section(&depth1_shapes, 1);
                if scout_pack::tokens::count(&fallback_text) <= budget {
                    let mut section = scout_core::Section::new("Type Shapes in Scope", false);
                    section
                        .items
                        .push(scout_core::Item::new(fallback_text, 8.5));
                    return Some(section);
                }
            }
        }
        return None;
    }

    let mut section = scout_core::Section::new("Type Shapes in Scope", false);
    section
        .items
        .push(scout_core::Item::new(type_sec_text, 8.5));
    Some(section)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_candidate_types() {
        let code = "pub fn process(req: DispatchRequest) -> Result<TaskReceipt, EngineError>";
        let candidates = extract_candidate_types(code);
        assert!(candidates.contains(&"DispatchRequest".to_string()));
        assert!(candidates.contains(&"TaskReceipt".to_string()));
        assert!(candidates.contains(&"EngineError".to_string()));
        assert!(!candidates.contains(&"Result".to_string()));
    }

    #[test]
    fn test_two_level_struct_chain_resolves_both_levels_under_budget() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        let src_dir = root.join("src");
        fs::create_dir_all(&src_dir).unwrap();

        // Level 1: Order references Level 2 OrderItem
        let order_rs = r#"
pub struct Order {
    pub id: u64,
    pub item: OrderItem,
}
"#;
        fs::write(src_dir.join("order.rs"), order_rs).unwrap();

        // Level 2: OrderItem
        let item_rs = r#"
pub struct OrderItem {
    pub sku: String,
    pub quantity: u32,
}
"#;
        fs::write(src_dir.join("item.rs"), item_rs).unwrap();

        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE symbols (
                 id INTEGER PRIMARY KEY,
                 path TEXT NOT NULL,
                 name TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 line_start INTEGER NOT NULL,
                 line_end INTEGER NOT NULL,
                 signature TEXT NOT NULL
             )",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/order.rs', 'Order', 'struct', 2, 5, 'pub struct Order')",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/item.rs', 'OrderItem', 'struct', 2, 5, 'pub struct OrderItem')",
            [],
        )
        .unwrap();

        // Depth 1: should only resolve Order
        let shapes_d1 =
            resolve_type_shapes_for_symbols(&conn, root, &["Order".to_string()], 1).unwrap();
        assert_eq!(shapes_d1.len(), 1);
        assert_eq!(shapes_d1[0].name, "Order");
        assert_eq!(shapes_d1[0].depth, 1);

        // Depth 2: should resolve Order (depth 1) AND OrderItem (depth 2)
        let shapes_d2 =
            resolve_type_shapes_for_symbols(&conn, root, &["Order".to_string()], 2).unwrap();
        assert_eq!(
            shapes_d2.len(),
            2,
            "Must resolve both levels in 2-level struct chain"
        );
        assert_eq!(shapes_d2[0].name, "Order");
        assert_eq!(shapes_d2[0].depth, 1);
        assert_eq!(shapes_d2[1].name, "OrderItem");
        assert_eq!(shapes_d2[1].depth, 2);

        // Verify section formatting and budget constraint
        let section = build_type_shapes_section(
            &conn,
            root,
            &[scout_core::Section {
                title: "Diagnose".to_string(),
                stable: false,
                items: vec![scout_core::Item::new(
                    "found unmatched Order struct in handler",
                    1.0,
                )],
                handle: None,
                elided: 0,
            }],
            2,
            500,
        )
        .expect("Type shapes section should be created");

        assert_eq!(section.title, "Type Shapes in Scope");
        let content = &section.items[0].text;
        assert!(content.contains("pub struct Order"));
        assert!(content.contains("pub struct OrderItem"));
        let count = scout_pack::tokens::count(content);
        assert!(count <= 500, "Must be under budget (count={count})");
    }
}
