use anyhow::Result;
use petgraph::algo::{condensation, tarjan_scc, toposort};
use petgraph::graph::{DiGraph, NodeIndex};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SccReport {
    pub total_nodes: usize,
    pub total_edges: usize,
    pub total_sccs: usize,
    pub cycles: Vec<Vec<String>>,
    pub topological_order: Vec<Vec<String>>,
}

/// Analyze the code dependency graph using Tarjan's algorithm to detect circular dependencies
/// and compute a topological ordering of files/modules.
pub fn analyze_scc(conn: &Connection) -> Result<SccReport> {
    // 1. Load files
    let mut files = Vec::new();
    let mut file_to_node: HashMap<String, NodeIndex> = HashMap::new();
    let mut graph = DiGraph::<String, f64>::new();

    let mut stmt = conn.prepare("SELECT DISTINCT path FROM files ORDER BY path")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for r in rows {
        let path = r?;
        let node = graph.add_node(path.clone());
        file_to_node.insert(path.clone(), node);
        files.push(path);
    }

    // 2. Load symbols and refs to construct edges
    // Map symbol name -> files that define it
    let mut def_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut def_stmt = conn.prepare("SELECT DISTINCT name, path FROM symbols")?;
    let def_rows =
        def_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for r in def_rows {
        let (name, path) = r?;
        def_map.entry(name).or_default().push(path);
    }

    // References: (from_path, name) -> count
    let mut ref_stmt = conn.prepare("SELECT path, name, count(*) FROM refs GROUP BY path, name")?;
    let ref_rows = ref_stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)? as usize,
        ))
    })?;

    for r in ref_rows {
        let (from_path, name, count) = r?;
        let from_node = match file_to_node.get(&from_path) {
            Some(&n) => n,
            None => continue,
        };

        if let Some(target_paths) = def_map.get(&name) {
            for to_path in target_paths {
                if to_path != &from_path {
                    if let Some(&to_node) = file_to_node.get(to_path) {
                        // from depends on to
                        graph.add_edge(from_node, to_node, count as f64);
                    }
                }
            }
        }
    }

    let total_nodes = graph.node_count();
    let total_edges = graph.edge_count();

    // 3. Tarjan's SCC
    let sccs = tarjan_scc(&graph);
    let total_sccs = sccs.len();

    let mut cycles = Vec::new();
    for scc in &sccs {
        if scc.len() > 1 {
            let cycle_files: Vec<String> = scc.iter().map(|&idx| graph[idx].clone()).collect();
            cycles.push(cycle_files);
        }
    }

    // 4. Condensation & Topological Sort
    let condensed = condensation(graph.clone(), true);
    let topo_order = match toposort(&condensed, None) {
        Ok(order) => order
            .into_iter()
            .map(|condensed_idx| condensed[condensed_idx].clone())
            .collect(),
        Err(_) => {
            // Fallback: reverse SCCs
            sccs.iter()
                .rev()
                .map(|scc| scc.iter().map(|&idx| graph[idx].clone()).collect())
                .collect()
        }
    };

    Ok(SccReport {
        total_nodes,
        total_edges,
        total_sccs,
        cycles,
        topological_order: topo_order,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scc_cycle_detection() {
        let mut g = DiGraph::<String, f64>::new();
        let a = g.add_node("A".to_string());
        let b = g.add_node("B".to_string());
        let c = g.add_node("C".to_string());
        let d = g.add_node("D".to_string());

        // Cycle: A -> B -> C -> A
        g.add_edge(a, b, 1.0);
        g.add_edge(b, c, 1.0);
        g.add_edge(c, a, 1.0);
        // Independent: D -> A
        g.add_edge(d, a, 1.0);

        let sccs = tarjan_scc(&g);
        let cycle: Vec<_> = sccs.iter().filter(|s| s.len() > 1).collect();
        assert_eq!(cycle.len(), 1);
        assert_eq!(cycle[0].len(), 3);
    }
}
