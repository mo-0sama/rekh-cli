//! Zero-token database migration introspector.
//!
//! Replays SQL/Prisma migrations in an in-memory database, audits for unindexed foreign keys,
//! and detects static AST $N+1$ query loop anti-patterns.

use anyhow::Result;
use ignore::WalkBuilder;
use rusqlite::Connection;
use scout_core::Lang;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeignKey {
    pub column: String,
    pub target_table: String,
    pub target_column: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexSchema {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableSchema {
    pub name: String,
    pub columns: Vec<String>,
    pub primary_key: Vec<String>,
    pub foreign_keys: Vec<ForeignKey>,
    pub indexes: Vec<IndexSchema>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnindexedFkIssue {
    pub table: String,
    pub column: String,
    pub target_table: String,
    pub target_column: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NPlusOneFinding {
    pub file: String,
    pub line: usize,
    pub query_snippet: String,
    pub loop_kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DbAuditReport {
    pub unindexed_fks: Vec<UnindexedFkIssue>,
    pub n_plus_one_findings: Vec<NPlusOneFinding>,
    pub tables_introspected: usize,
}

impl DbAuditReport {
    pub fn render(&self, budget: usize) -> String {
        if self.unindexed_fks.is_empty() && self.n_plus_one_findings.is_empty() {
            return format!(
                "✅ Database Audit: {} table(s) introspected. No unindexed FKs or N+1 query loops detected.",
                self.tables_introspected
            );
        }

        let mut lines = Vec::new();
        lines.push(format!(
            "## 🗄️ Database & Migration Audit ({} tables, {} unindexed FKs, {} N+1 queries)",
            self.tables_introspected,
            self.unindexed_fks.len(),
            self.n_plus_one_findings.len()
        ));

        let mut rem_budget = budget.saturating_sub(40);
        for fk in &self.unindexed_fks {
            let item = format!(
                "- ⚠️ Unindexed FK: `{}.{}` references `{}.{}` (Missing index leads to table scans on JOINs/DELETEs)",
                fk.table, fk.column, fk.target_table, fk.target_column
            );
            let cost = scout_pack::tokens::count(&item) + 2;
            if cost > rem_budget {
                lines.push("  ... [additional issues truncated]".to_string());
                break;
            }
            rem_budget = rem_budget.saturating_sub(cost);
            lines.push(item);
        }

        for n1 in &self.n_plus_one_findings {
            let item = format!(
                "- ⚠️ N+1 Query in {}: `{}:{}` executes query `{}` inside loop",
                n1.loop_kind, n1.file, n1.line, n1.query_snippet
            );
            let cost = scout_pack::tokens::count(&item) + 2;
            if cost > rem_budget {
                break;
            }
            rem_budget = rem_budget.saturating_sub(cost);
            lines.push(item);
        }

        lines.join("\n")
    }
}

/// Discovers migration files and replays them into in-memory SQLite to introspect schema.
pub fn introspect_schema(root: &Path) -> Result<HashMap<String, TableSchema>> {
    let conn = Connection::open_in_memory()?;

    // 1. Locate migration files: migrations/*.sql, sql/*.sql, db/migrations/*.sql
    let mut migration_files = Vec::new();
    let mut orm_tables: Vec<TableSchema> = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            let fname = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
            if fname == "schema.prisma" {
                if let Ok(src) = fs::read_to_string(path) {
                    orm_tables.extend(crate::orm_schema::parse_prisma(&src));
                }
            } else if fname == "schema.rs" {
                if let Ok(src) = fs::read_to_string(path) {
                    if src.contains("table!") {
                        orm_tables.extend(crate::orm_schema::parse_diesel(&src));
                    }
                }
            } else if fname.ends_with("ModelSnapshot.cs") {
                if let Ok(src) = fs::read_to_string(path) {
                    orm_tables.extend(crate::orm_schema::parse_ef_snapshot(&src));
                }
            }
        }
        if path.is_file() && path.extension().is_some_and(|e| e == "sql") {
            let path_str = path.to_string_lossy().to_ascii_lowercase();
            if path_str.contains("migration")
                || path_str.contains("/sql/")
                || path_str.contains("/schema")
            {
                migration_files.push(path.to_path_buf());
            }
        }
    }

    migration_files.sort();

    // 2. Replay DDL in order
    for mig_path in migration_files {
        if let Ok(sql_content) = fs::read_to_string(&mig_path) {
            let sanitized = sanitize_sql_for_sqlite(&sql_content);
            for stmt in sanitized.split(';') {
                let trimmed = stmt.trim();
                if !trimmed.is_empty() {
                    let _ = conn.execute(trimmed, []);
                }
            }
        }
    }

    // 3. Introspect schema from SQLite catalog
    let mut tables = HashMap::new();
    let mut table_stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )?;
    let table_names: Vec<String> = table_stmt.query_map([], |r| r.get(0))?.flatten().collect();

    for tbl in table_names {
        let mut columns = Vec::new();
        let mut pks = Vec::new();

        // Columns
        let mut col_stmt = conn.prepare(&format!("PRAGMA table_info(\"{}\")", tbl))?;
        let col_rows = col_stmt.query_map([], |r| {
            let col_name: String = r.get(1)?;
            let pk: i32 = r.get(5)?;
            Ok((col_name, pk))
        })?;

        for row in col_rows.flatten() {
            columns.push(row.0.clone());
            if row.1 > 0 {
                pks.push(row.0);
            }
        }

        // Foreign keys
        let mut fks = Vec::new();
        let mut fk_stmt = conn.prepare(&format!("PRAGMA foreign_key_list(\"{}\")", tbl))?;
        let fk_rows = fk_stmt.query_map([], |r| {
            let target_table: String = r.get(2)?;
            let from_col: String = r.get(3)?;
            let to_col: String = r.get(4)?;
            Ok(ForeignKey {
                column: from_col,
                target_table,
                target_column: to_col,
            })
        })?;
        for fk in fk_rows.flatten() {
            fks.push(fk);
        }

        // Indexes
        let mut indexes = Vec::new();
        let mut idx_stmt = conn.prepare(&format!("PRAGMA index_list(\"{}\")", tbl))?;
        let idx_rows = idx_stmt.query_map([], |r| {
            let idx_name: String = r.get(1)?;
            let unique: i32 = r.get(2)?;
            Ok((idx_name, unique > 0))
        })?;

        for (idx_name, unique) in idx_rows.flatten() {
            let mut idx_cols = Vec::new();
            if let Ok(mut info_stmt) = conn.prepare(&format!("PRAGMA index_info(\"{}\")", idx_name))
            {
                let col_names = info_stmt.query_map([], |r| r.get::<_, String>(2))?;
                for c in col_names.flatten() {
                    idx_cols.push(c);
                }
            }
            indexes.push(IndexSchema {
                name: idx_name,
                columns: idx_cols,
                unique,
            });
        }

        tables.insert(
            tbl.clone(),
            TableSchema {
                name: tbl,
                columns,
                primary_key: pks,
                foreign_keys: fks,
                indexes,
            },
        );
    }

    // 4. Merge ORM-declared schemas; SQL migrations win when both describe a table.
    for t in orm_tables {
        tables.entry(t.name.clone()).or_insert(t);
    }

    Ok(tables)
}

/// Renders the schema as a token-budgeted summary, largest tables first.
pub fn render_schema(tables: &HashMap<String, TableSchema>, budget: usize) -> String {
    let mut names: Vec<&String> = tables.keys().collect();
    names.sort_by(|a, b| {
        tables[*b]
            .columns
            .len()
            .cmp(&tables[*a].columns.len())
            .then_with(|| a.cmp(b))
    });
    let mut lines = vec![format!("### Database Schema ({} tables)", tables.len())];
    let mut used = scout_pack::tokens::count(&lines[0]);
    for (i, name) in names.iter().enumerate() {
        let t = &tables[*name];
        let fks: Vec<String> = t
            .foreign_keys
            .iter()
            .map(|f| format!("{}->{}.{}", f.column, f.target_table, f.target_column))
            .collect();
        let line = format!(
            "- **`{}`** ({} cols{}){}",
            t.name,
            t.columns.len(),
            if t.primary_key.is_empty() {
                String::new()
            } else {
                format!(", pk: {}", t.primary_key.join("+"))
            },
            if fks.is_empty() {
                String::new()
            } else {
                format!(", fk: {}", fks.join(", "))
            }
        );
        let cost = scout_pack::tokens::count(&line) + 1;
        if used + cost > budget {
            lines.push(format!("- ... [{} more tables elided]", names.len() - i));
            break;
        }
        used += cost;
        lines.push(line);
    }
    lines.join("\n")
}

/// Normalizes Postgres/MySQL dialects to standard SQLite compatible DDL.
fn sanitize_sql_for_sqlite(sql: &str) -> String {
    let mut cleaned = String::new();
    for line in sql.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("--") || trimmed.starts_with("/*") {
            continue;
        }
        let line_clean = trimmed
            .replace("BIGSERIAL", "INTEGER PRIMARY KEY AUTOINCREMENT")
            .replace("SERIAL", "INTEGER PRIMARY KEY AUTOINCREMENT")
            .replace("TIMESTAMPTZ", "TEXT")
            .replace("TIMESTAMP WITH TIME ZONE", "TEXT")
            .replace("BOOLEAN", "INTEGER")
            .replace("JSONB", "TEXT")
            .replace("UUID", "TEXT");
        cleaned.push_str(&line_clean);
        cleaned.push(' ');
    }
    cleaned
}

/// Audit database migrations and AST code for unindexed FKs and N+1 query loops.
pub fn audit_database(root: &Path) -> Result<DbAuditReport> {
    let tables = introspect_schema(root).unwrap_or_default();
    let mut unindexed_fks = Vec::new();

    for (tbl_name, tbl) in &tables {
        // 1. Check declared foreign keys
        for fk in &tbl.foreign_keys {
            let is_indexed = tbl
                .indexes
                .iter()
                .any(|idx| idx.columns.first() == Some(&fk.column));
            if !is_indexed && !tbl.primary_key.contains(&fk.column) {
                unindexed_fks.push(UnindexedFkIssue {
                    table: tbl_name.clone(),
                    column: fk.column.clone(),
                    target_table: fk.target_table.clone(),
                    target_column: fk.target_column.clone(),
                });
            }
        }

        // 2. Check naming convention heuristic (_id / Id)
        for col in &tbl.columns {
            if (col.ends_with("_id") || col.ends_with("Id")) && !tbl.primary_key.contains(col) {
                let has_declared_fk = tbl.foreign_keys.iter().any(|fk| fk.column == *col);
                let is_indexed = tbl
                    .indexes
                    .iter()
                    .any(|idx| idx.columns.first() == Some(col));
                if !has_declared_fk && !is_indexed {
                    let target_candidate = col.trim_end_matches("_id").trim_end_matches("Id");
                    let target_plural = format!("{}s", target_candidate);
                    let valid_target = if tables.contains_key(target_candidate) {
                        Some(target_candidate.to_string())
                    } else if tables.contains_key(&target_plural) {
                        Some(target_plural)
                    } else {
                        None
                    };

                    if let Some(target_table) = valid_target {
                        unindexed_fks.push(UnindexedFkIssue {
                            table: tbl_name.clone(),
                            column: col.clone(),
                            target_table,
                            target_column: "id".to_string(),
                        });
                    }
                }
            }
        }
    }

    // 3. Scan ASTs for N+1 query patterns
    let mut n1_findings = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file() {
            let lang = Lang::from_path(path);
            if scout_code::get_language(lang).is_some() {
                if let Ok(content) = fs::read_to_string(path) {
                    let rel_path = path
                        .strip_prefix(root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .to_string();
                    check_n_plus_one_ast(&content, lang, &rel_path, &mut n1_findings);
                }
            }
        }
    }

    Ok(DbAuditReport {
        tables_introspected: tables.len(),
        unindexed_fks,
        n_plus_one_findings: n1_findings,
    })
}

fn check_n_plus_one_ast(
    content: &str,
    lang: Lang,
    file_path: &str,
    findings: &mut Vec<NPlusOneFinding>,
) {
    let language = match scout_code::get_language(lang) {
        Some(l) => l,
        None => return,
    };

    let mut parser = Parser::new();
    if parser.set_language(&language).is_err() {
        return;
    }

    let tree = match parser.parse(content, None) {
        Some(t) => t,
        None => return,
    };

    let bytes = content.as_bytes();
    walk_n_plus_one(tree.root_node(), bytes, file_path, 0, findings);
}

fn walk_n_plus_one(
    node: Node,
    bytes: &[u8],
    file: &str,
    mut loop_depth: usize,
    findings: &mut Vec<NPlusOneFinding>,
) {
    let kind = node.kind();
    let is_loop = kind.contains("for_") || kind.contains("while_") || kind == "loop_expression";
    if is_loop {
        loop_depth += 1;
    }

    if loop_depth > 0 && (kind == "call_expression" || kind == "method_invocation") {
        let text = node.utf8_text(bytes).unwrap_or("");
        let is_query = text.contains("query(")
            || text.contains("execute(")
            || text.contains(".findUnique(")
            || text.contains(".findMany(")
            || text.contains(".FirstOrDefaultAsync(")
            || text.contains(".ToListAsync(")
            || text.contains("session.query(")
            || text.contains("sqlx::query");

        if is_query {
            let snippet = text
                .lines()
                .next()
                .unwrap_or(text)
                .chars()
                .take(80)
                .collect::<String>();
            findings.push(NPlusOneFinding {
                file: file.to_string(),
                line: node.start_position().row + 1,
                query_snippet: snippet,
                loop_kind: format!("loop_depth_{}", loop_depth),
            });
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_n_plus_one(child, bytes, file, loop_depth, findings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unindexed_foreign_key_detection() {
        let dir = tempfile::tempdir().unwrap();
        let mig_dir = dir.path().join("migrations");
        fs::create_dir_all(&mig_dir).unwrap();

        let sql = r#"
CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT);
CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id));
"#;
        fs::write(mig_dir.join("001_init.sql"), sql).unwrap();

        let report = audit_database(dir.path()).expect("audit_database failed");
        assert_eq!(report.tables_introspected, 2);
        assert_eq!(report.unindexed_fks.len(), 1);
        assert_eq!(report.unindexed_fks[0].table, "orders");
        assert_eq!(report.unindexed_fks[0].column, "customer_id");
        assert_eq!(report.unindexed_fks[0].target_table, "customers");
    }
}
