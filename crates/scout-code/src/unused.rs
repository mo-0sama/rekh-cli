use anyhow::Result;
use rusqlite::params;
use scout_store::Store;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct UnusedSymbol {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub line: usize,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnusedReport {
    pub candidates: Vec<UnusedSymbol>,
}

impl UnusedReport {
    pub fn render(&self, budget: usize) -> String {
        if self.candidates.is_empty() {
            return "No unused exported symbols found (candidates with zero external references)."
                .to_string();
        }

        let mut out = Vec::new();
        out.push(format!(
            "Unused symbol candidates (name-based analysis; verify before removal) - {} found:",
            self.candidates.len()
        ));

        let mut current_budget = budget.saturating_sub(25);
        for s in &self.candidates {
            let line = format!("  {}:{} {} {}", s.path, s.line, s.kind, s.name);
            let cost = scout_pack::tokens::count(&line) + 1;
            if cost > current_budget {
                out.push("  ... remaining candidates omitted".to_string());
                break;
            }
            current_budget = current_budget.saturating_sub(cost);
            out.push(line);
        }

        out.join("\n")
    }
}

pub fn find_unused_symbols(root: &Path, store: &Store) -> Result<UnusedReport> {
    // Ensure files and code symbols are indexed
    if let Ok(index) = scout_index::Index::open(root) {
        let _ = index.refresh();
    }
    let _ = crate::index_code(store, root);

    let conn = store.conn();

    // Collect exported / public symbols
    let mut stmt = conn.prepare(
        "SELECT path, name, kind, line_start, line_end, signature, parent
         FROM symbols
         WHERE (signature LIKE 'pub %' OR signature LIKE 'export %' OR kind IN ('function', 'method', 'struct', 'class', 'enum', 'trait'))
         ORDER BY path, line_start",
    )?;

    let symbol_rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, usize>(3)?,
            row.get::<_, usize>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?;

    let mut candidates = Vec::new();

    let mut ref_check = conn.prepare(
        "SELECT count(*) FROM refs
         WHERE name = ?1
           AND NOT (path = ?2 AND line >= ?3 AND line <= ?4)",
    )?;

    for r in symbol_rows.flatten() {
        let (path, name, kind, line_start, line_end, signature, parent) = r;

        // Exclusion 1: main, tests
        if name == "main"
            || name.starts_with("test_")
            || name.ends_with("_test")
            || path.contains("test")
            || path.contains("tests/")
        {
            continue;
        }

        // Exclusion 2: #[test] or #[no_mangle]
        if signature.contains("#[test]") || signature.contains("#[no_mangle]") {
            continue;
        }

        // Exclusion 3: Trait implementations
        if let Some(ref p) = parent {
            if p.contains(" for ") || p.starts_with("impl ") {
                continue;
            }
        }
        if signature.contains(" for ") {
            continue;
        }

        // Exclusion 4: Root re-exports / library entry points
        if path.ends_with("lib.rs") || path.ends_with("index.ts") || path.ends_with("index.js") {
            continue;
        }

        // Check references outside defining range
        let count: i64 = ref_check
            .query_row(params![name, path, line_start, line_end], |row| row.get(0))
            .unwrap_or(0);

        if count == 0 {
            candidates.push(UnusedSymbol {
                path,
                name,
                kind,
                line: line_start,
                signature,
            });
        }
    }

    Ok(UnusedReport { candidates })
}
