//! Helpers that pick which indexed type names a brief already mentions. The closure
//! walk itself lives in [`crate::type_closure`].

use rusqlite::{params, Connection};
use std::collections::HashSet;

/// Extract potential custom type identifiers referenced in a signature or code block.
pub fn extract_candidate_types(text: &str) -> Vec<String> {
    let builtins: HashSet<&'static str> = crate::type_closure::POLYGLOT_BUILTINS
        .iter()
        .copied()
        .collect();
    let re = regex::Regex::new(r"\b[A-Z][A-Za-z0-9_]*\b").expect("valid regex literal");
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
            crate::compute_type_shape_closure(&conn, root, &["Order".to_string()], 1, usize::MAX)
                .unwrap()
                .skeletons;
        assert_eq!(shapes_d1.len(), 1);
        assert_eq!(shapes_d1[0].name, "Order");
        assert_eq!(shapes_d1[0].depth, 1);

        // Depth 2: should resolve Order (depth 1) AND OrderItem (depth 2)
        let shapes_d2 =
            crate::compute_type_shape_closure(&conn, root, &["Order".to_string()], 2, usize::MAX)
                .unwrap()
                .skeletons;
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
        let section = crate::build_type_shapes_section(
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
            2000,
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
