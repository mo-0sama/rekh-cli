use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct RefGraph {
    pub files: Vec<String>,
    pub file_indices: HashMap<String, usize>,
    /// Outgoing edges: from_file_index -> Vec<(to_file_index, weight)>
    pub adj: Vec<Vec<(usize, f64)>>,
}

impl RefGraph {
    pub fn build(conn: &Connection) -> Result<Self> {
        // 1. Gather all files
        let mut file_set = Vec::new();
        let mut file_indices = HashMap::new();

        let mut stmt = conn.prepare("SELECT DISTINCT path FROM files ORDER BY path")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows {
            let path = r?;
            let idx = file_set.len();
            file_indices.insert(path.clone(), idx);
            file_set.push(path);
        }

        // Also add any paths from symbols or refs if missing
        let mut sym_stmt = conn.prepare("SELECT DISTINCT path FROM symbols")?;
        let sym_rows = sym_stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in sym_rows {
            let path = r?;
            if !file_indices.contains_key(&path) {
                let idx = file_set.len();
                file_indices.insert(path.clone(), idx);
                file_set.push(path);
            }
        }

        let num_files = file_set.len();
        if num_files == 0 {
            return Ok(Self::default());
        }

        // 2. Map name -> defining file indices
        let mut name_defs: HashMap<String, Vec<usize>> = HashMap::new();
        let mut def_stmt = conn.prepare("SELECT DISTINCT name, path FROM symbols")?;
        let def_rows =
            def_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for r in def_rows {
            let (name, path) = r?;
            if let Some(&idx) = file_indices.get(&path) {
                name_defs.entry(name).or_default().push(idx);
            }
        }

        // 3. Count references (from_file, name) -> count
        let mut ref_stmt =
            conn.prepare("SELECT path, name, count(*) FROM refs GROUP BY path, name")?;
        let ref_rows = ref_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as usize,
            ))
        })?;

        let mut edge_map: HashMap<(usize, usize), f64> = HashMap::new();

        for r in ref_rows {
            let (path, name, count) = r?;
            if path.contains("/tests/") || path.contains("/fixtures/") || path.starts_with("tests/")
            {
                continue;
            }
            let from_idx = match file_indices.get(&path) {
                Some(&i) => i,
                None => continue,
            };

            // Collect target definitions, including interface <-> class bridging (e.g. IFoo <-> Foo)
            let mut target_defs = Vec::new();
            if let Some(defs) = name_defs.get(&name) {
                target_defs.extend(defs.iter().copied());
            }
            if name.starts_with('I')
                && name.len() > 1
                && name.chars().nth(1).is_some_and(|c| c.is_uppercase())
            {
                let stripped = &name[1..];
                if let Some(defs) = name_defs.get(stripped) {
                    target_defs.extend(defs.iter().copied());
                }
            } else {
                let iface = format!("I{}", name);
                if let Some(defs) = name_defs.get(&iface) {
                    target_defs.extend(defs.iter().copied());
                }
            }

            if !target_defs.is_empty() {
                target_defs.sort_unstable();
                target_defs.dedup();
                let num_defs = target_defs.len();
                let factor = if num_defs > 5 {
                    1.0 / (num_defs as f64)
                } else {
                    1.0
                };
                let w = (count as f64) * factor;

                for to_idx in target_defs {
                    if from_idx != to_idx {
                        let to_path = &file_set[to_idx];
                        if to_path.contains("/fixtures/")
                            || to_path.contains("/tests/")
                            || to_path.starts_with("tests/")
                        {
                            continue;
                        }
                        *edge_map.entry((from_idx, to_idx)).or_default() += w;
                        // Bidirectional coupling: callers and callees are architecturally related
                        let from_path = &file_set[from_idx];
                        if !from_path.contains("/tests/")
                            && !from_path.contains("/fixtures/")
                            && !from_path.starts_with("tests/")
                        {
                            *edge_map.entry((to_idx, from_idx)).or_default() += w * 0.4;
                        }
                    }
                }
            }
        }

        // 4. Connect interface-implementation pairs (e.g. IFoo and Foo) directly
        for (name, iface_indices) in &name_defs {
            if name.starts_with('I')
                && name.len() > 1
                && name.chars().nth(1).is_some_and(|c| c.is_uppercase())
            {
                let impl_name = &name[1..];
                if let Some(impl_indices) = name_defs.get(impl_name) {
                    for &i_idx in iface_indices {
                        for &m_idx in impl_indices {
                            if i_idx != m_idx {
                                *edge_map.entry((i_idx, m_idx)).or_default() += 10.0;
                                *edge_map.entry((m_idx, i_idx)).or_default() += 10.0;
                            }
                        }
                    }
                }
            }
        }

        // 5. Build adjacency lists
        let mut adj = vec![Vec::new(); num_files];
        for ((from, to), weight) in edge_map {
            adj[from].push((to, weight));
        }

        Ok(Self {
            files: file_set,
            file_indices,
            adj,
        })
    }
}
