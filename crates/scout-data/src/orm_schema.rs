//! Schema extraction from ORM artefacts that migrations alone do not describe:
//! Prisma `schema.prisma`, Diesel `schema.rs` (`table!` / `joinable!`) and Entity Framework
//! `*ModelSnapshot.cs`. Parsing is deliberately pragmatic (line/regex based): it recovers
//! tables, columns, primary keys, foreign keys and indexes, which is what the audits need.

use crate::db::{ForeignKey, IndexSchema, TableSchema};
use regex::Regex;
use std::collections::HashMap;

fn new_table(name: &str) -> TableSchema {
    TableSchema {
        name: name.to_string(),
        columns: Vec::new(),
        primary_key: Vec::new(),
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
    }
}

fn list_items(s: &str) -> Vec<String> {
    s.split(',')
        .map(|x| {
            x.trim()
                .trim_matches(|c| c == '"' || c == '[' || c == ']')
                .to_string()
        })
        .filter(|x| !x.is_empty())
        .collect()
}

/// Prisma models. Scalar fields become columns; `@relation(fields: [a], references: [b])`
/// creates a foreign key to the related model's table (`@@map` honoured).
pub fn parse_prisma(src: &str) -> Vec<TableSchema> {
    let model_re = Regex::new(r"(?m)^\s*model\s+(\w+)\s*\{").expect("valid regex literal");
    let rel_re =
        Regex::new(r"@relation\([^)]*fields:\s*\[([^\]]+)\][^)]*references:\s*\[([^\]]+)\]")
            .expect("valid regex literal");
    let mut models: Vec<(String, String)> = Vec::new(); // (name, body)
    for m in model_re.captures_iter(src) {
        let start = m.get(0).unwrap().end();
        let mut depth = 1;
        let mut end = src.len();
        for (i, ch) in src[start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        models.push((m[1].to_string(), src[start..end].to_string()));
    }

    // Table-name map (@@map("x")).
    let map_re = Regex::new(r#"@@map\("([^"]+)"\)"#).expect("valid regex literal");
    let table_name: HashMap<String, String> = models
        .iter()
        .map(|(n, body)| {
            let t = map_re
                .captures(body)
                .map(|c| c[1].to_string())
                .unwrap_or_else(|| n.clone());
            (n.clone(), t)
        })
        .collect();

    let scalar = [
        "String", "Int", "BigInt", "Float", "Decimal", "Boolean", "DateTime", "Json", "Bytes",
    ];
    let mut out = Vec::new();
    for (name, body) in &models {
        let mut t = new_table(&table_name[name]);
        for line in body.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            if let Some(rest) = line.strip_prefix("@@id") {
                if let (Some(a), Some(b)) = (rest.find('['), rest.find(']')) {
                    t.primary_key.extend(list_items(&rest[a..=b]));
                }
                continue;
            }
            if let Some(rest) = line
                .strip_prefix("@@index")
                .or_else(|| line.strip_prefix("@@unique"))
            {
                if let (Some(a), Some(b)) = (rest.find('['), rest.find(']')) {
                    t.indexes.push(IndexSchema {
                        name: format!("idx_{}", t.indexes.len()),
                        columns: list_items(&rest[a..=b]),
                        unique: line.starts_with("@@unique"),
                    });
                }
                continue;
            }
            if line.starts_with("@@") {
                continue;
            }
            let mut parts = line.split_whitespace();
            let (Some(field), Some(ty)) = (parts.next(), parts.next()) else {
                continue;
            };
            let base = ty.trim_end_matches('?').trim_end_matches("[]");
            if let Some(c) = rel_re.captures(line) {
                let target = table_name
                    .get(base)
                    .cloned()
                    .unwrap_or_else(|| base.to_string());
                let (cols, refs) = (list_items(&c[1]), list_items(&c[2]));
                for (col, r) in cols.into_iter().zip(refs) {
                    t.foreign_keys.push(ForeignKey {
                        column: col,
                        target_table: target.clone(),
                        target_column: r,
                    });
                }
                continue;
            }
            // Relation back-references (model-typed or list fields) are not columns.
            if ty.ends_with("[]") || (!scalar.contains(&base) && table_name.contains_key(base)) {
                continue;
            }
            t.columns.push(field.to_string());
            if line.contains("@id") {
                t.primary_key.push(field.to_string());
            }
            if line.contains("@unique") {
                t.indexes.push(IndexSchema {
                    name: format!("uniq_{field}"),
                    columns: vec![field.to_string()],
                    unique: true,
                });
            }
        }
        out.push(t);
    }
    out
}

/// Diesel `table! { name (pk) { col -> Type, ... } }` plus `joinable!(child -> parent (fk))`.
pub fn parse_diesel(src: &str) -> Vec<TableSchema> {
    let table_re = Regex::new(r"table!\s*\{\s*(\w+)\s*\(([^)]*)\)\s*\{([^}]*)\}")
        .expect("valid regex literal");
    let join_re = Regex::new(r"joinable!\s*\(\s*(\w+)\s*->\s*(\w+)\s*\(\s*(\w+)\s*\)\s*\)")
        .expect("valid regex literal");
    let mut tables: HashMap<String, TableSchema> = HashMap::new();
    for c in table_re.captures_iter(src) {
        let mut t = new_table(&c[1]);
        t.primary_key = list_items(&c[2]);
        for line in c[3].lines() {
            if let Some((col, _)) = line.trim().split_once("->") {
                let col = col.trim().trim_start_matches("#[sql_name").trim();
                if !col.is_empty() && !col.starts_with('#') {
                    t.columns.push(col.to_string());
                }
            }
        }
        tables.insert(t.name.clone(), t);
    }
    for j in join_re.captures_iter(src) {
        if let Some(child) = tables.get_mut(&j[1]) {
            child.foreign_keys.push(ForeignKey {
                column: j[3].to_string(),
                target_table: j[2].to_string(),
                target_column: "id".to_string(),
            });
        }
    }
    tables.into_values().collect()
}

/// EF Core `*ModelSnapshot.cs`: entities, properties, keys, indexes, `ToTable` and FKs.
pub fn parse_ef_snapshot(src: &str) -> Vec<TableSchema> {
    let entity_re =
        Regex::new(r#"modelBuilder\.Entity\("([^"]+)",\s*b\s*=>"#).expect("valid regex literal");
    let starts: Vec<(usize, String)> = entity_re
        .captures_iter(src)
        .map(|c| (c.get(0).unwrap().start(), c[1].to_string()))
        .collect();
    let prop_re = Regex::new(r#"b\.Property<[^>]+>\("([^"]+)"\)"#).expect("valid regex literal");
    let key_re = Regex::new(r#"b\.HasKey\(([^)]*)\)"#).expect("valid regex literal");
    let idx_re =
        Regex::new(r#"b\.HasIndex\(([^)]*)\)(\.IsUnique\(\))?"#).expect("valid regex literal");
    let table_re = Regex::new(r#"b\.ToTable\("([^"]+)"\)"#).expect("valid regex literal");
    let fk_re = Regex::new(r#"b\.HasOne\("([^"]+)"[^;]*?\.HasForeignKey\("([^"]+)"\)"#)
        .expect("valid regex literal");

    let mut entity_table: HashMap<String, String> = HashMap::new();
    let mut bodies: Vec<(String, &str)> = Vec::new();
    for (i, (start, ent)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map(|s| s.0).unwrap_or(src.len());
        let body = &src[*start..end];
        let short = ent.rsplit('.').next().unwrap_or(ent);
        let table = table_re
            .captures(body)
            .map(|c| c[1].to_string())
            .unwrap_or_else(|| short.to_string());
        entity_table.insert(ent.clone(), table);
        bodies.push((ent.clone(), body));
    }

    let mut out = Vec::new();
    for (ent, body) in bodies {
        let mut t = new_table(&entity_table[&ent]);
        for c in prop_re.captures_iter(body) {
            t.columns.push(c[1].to_string());
        }
        if let Some(c) = key_re.captures(body) {
            t.primary_key = list_items(&c[1]);
        }
        for c in idx_re.captures_iter(body) {
            t.indexes.push(IndexSchema {
                name: format!("ix_{}", t.indexes.len()),
                columns: list_items(&c[1]),
                unique: c.get(2).is_some(),
            });
        }
        for c in fk_re.captures_iter(body) {
            let target = entity_table
                .get(&c[1])
                .cloned()
                .unwrap_or_else(|| c[1].rsplit('.').next().unwrap_or(&c[1]).to_string());
            t.foreign_keys.push(ForeignKey {
                column: c[2].to_string(),
                target_table: target,
                target_column: "Id".to_string(),
            });
        }
        out.push(t);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prisma_models_relations_and_indexes() {
        let src = r#"
model User {
  id    Int    @id
  email String @unique
  posts Post[]
}
model Post {
  id       Int  @id
  authorId Int
  author   User @relation(fields: [authorId], references: [id])
  @@index([authorId])
}
"#;
        let t = parse_prisma(src);
        let post = t.iter().find(|x| x.name == "Post").unwrap();
        assert_eq!(post.foreign_keys.len(), 1);
        assert_eq!(post.foreign_keys[0].target_table, "User");
        assert_eq!(post.indexes[0].columns, vec!["authorId"]);
        assert!(post.columns.contains(&"authorId".to_string()));
        assert!(!post.columns.contains(&"author".to_string()));
        let user = t.iter().find(|x| x.name == "User").unwrap();
        assert!(!user.columns.contains(&"posts".to_string()));
        assert_eq!(user.primary_key, vec!["id"]);
    }

    #[test]
    fn diesel_tables_and_joinables() {
        let src = r#"
diesel::table! {
    users (id) {
        id -> Int4,
        name -> Text,
    }
}
diesel::table! {
    posts (id) {
        id -> Int4,
        user_id -> Int4,
    }
}
diesel::joinable!(posts -> users (user_id));
"#;
        let t = parse_diesel(src);
        let posts = t.iter().find(|x| x.name == "posts").unwrap();
        assert_eq!(posts.foreign_keys[0].column, "user_id");
        assert_eq!(posts.foreign_keys[0].target_table, "users");
        assert_eq!(posts.columns, vec!["id", "user_id"]);
    }

    #[test]
    fn ef_snapshot_entities() {
        let src = r#"
modelBuilder.Entity("App.Customer", b =>
{
    b.Property<int>("Id");
    b.HasKey("Id");
    b.ToTable("Customers");
});
modelBuilder.Entity("App.Order", b =>
{
    b.Property<int>("Id");
    b.Property<int>("CustomerId");
    b.HasKey("Id");
    b.HasIndex("CustomerId");
    b.ToTable("Orders");
    b.HasOne("App.Customer", null).WithMany().HasForeignKey("CustomerId");
});
"#;
        let t = parse_ef_snapshot(src);
        let o = t.iter().find(|x| x.name == "Orders").unwrap();
        assert_eq!(o.foreign_keys[0].target_table, "Customers");
        assert_eq!(o.indexes[0].columns, vec!["CustomerId"]);
        assert_eq!(o.columns.len(), 2);
    }
}
