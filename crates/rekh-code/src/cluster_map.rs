//! Louvain architectural cluster map (`rekh map --clusters`).
//!
//! Wires [`confidence_graph::build_and_persist`] to the workspace: sources are read from disk
//! for the import/qualifier tiers, the full graph is persisted to `call_edge_confidence` and
//! `symbol_clusters`, and the rendered map is clustered over edges at or above the requested
//! confidence. Zero LLM; output is trimmed to the token budget with `scout_pack`.

use crate::confidence_graph::{
    build_and_persist, cluster_symbols, load_index_rows, ConfidenceEdge, SymbolRow,
};
use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Members listed per cluster before the remainder is summarised.
const TOP_MEMBERS: usize = 5;

#[derive(Debug, Clone, Serialize)]
pub struct ClusterSummary {
    pub cluster_id: usize,
    pub label: String,
    pub symbols: usize,
    pub files: Vec<String>,
    pub top_members: Vec<String>,
    pub internal_weight: f64,
    pub total_degree: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClusterMapReport {
    pub min_confidence: f64,
    pub modularity: f64,
    pub edges_total: usize,
    pub edges_kept: usize,
    /// Edge count per confidence tier over all resolved edges (index = tier).
    pub tier_counts: [usize; 6],
    pub clusters: Vec<ClusterSummary>,
    pub text: String,
}

/// Builds, persists and renders the cluster map. `min_confidence` filters edges by weight
/// before the displayed clustering; the persisted graph always keeps every edge.
pub fn build_cluster_map(
    conn: &Connection,
    root: &Path,
    min_confidence: f64,
    budget: usize,
) -> Result<ClusterMapReport> {
    let read_source = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    let full = build_and_persist(conn, &read_source, &BTreeSet::new())?;
    let (symbols, _) = load_index_rows(conn)?;

    let kept: Vec<ConfidenceEdge> = full
        .edges
        .iter()
        .filter(|e| e.weight >= min_confidence)
        .cloned()
        .collect();
    let (clusters, modularity) = if kept.len() == full.edges.len() {
        (full.clusters.clone(), full.modularity)
    } else {
        let (c, _, q) = cluster_symbols(&symbols, &kept, 20);
        (c, q)
    };

    let by_id: BTreeMap<i64, &SymbolRow> = symbols.iter().map(|s| (s.id, s)).collect();
    let mut degree: BTreeMap<i64, f64> = BTreeMap::new();
    for e in &kept {
        *degree.entry(e.caller).or_insert(0.0) += e.weight;
        *degree.entry(e.callee).or_insert(0.0) += e.weight;
    }

    let summaries: Vec<ClusterSummary> = clusters
        .iter()
        .map(|c| {
            let mut members: Vec<&SymbolRow> = c
                .symbol_ids
                .iter()
                .filter_map(|id| by_id.get(id).copied())
                .collect();
            members.sort_by(|a, b| {
                let da = degree.get(&a.id).copied().unwrap_or(0.0);
                let db = degree.get(&b.id).copied().unwrap_or(0.0);
                db.total_cmp(&da).then_with(|| a.id.cmp(&b.id))
            });
            let files: BTreeSet<String> = members.iter().map(|m| m.path.clone()).collect();
            ClusterSummary {
                cluster_id: c.cluster_id,
                label: c.label.clone(),
                symbols: c.symbol_ids.len(),
                files: files.into_iter().collect(),
                top_members: members
                    .iter()
                    .take(TOP_MEMBERS)
                    .map(|m| format!("{} ({})", m.name, m.path))
                    .collect(),
                internal_weight: c.internal_weight,
                total_degree: c.total_degree,
            }
        })
        .collect();

    let mut lines = vec![format!(
        "## Architectural clusters ({} clusters, modularity Q={:.3}, {}/{} edges with confidence >= {:.2})",
        summaries.len(),
        modularity,
        kept.len(),
        full.edges.len(),
        min_confidence
    )];
    lines.push(format!(
        "edge tiers 0-5: {}",
        full.tier_counts
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("/")
    ));
    for s in &summaries {
        let shown_files: Vec<&str> = s.files.iter().take(3).map(String::as_str).collect();
        let more_files = s.files.len().saturating_sub(shown_files.len());
        lines.push(format!(
            "- C{} {} ({} symbols, {} file(s): {}{})",
            s.cluster_id,
            s.label,
            s.symbols,
            s.files.len(),
            shown_files.join(", "),
            if more_files > 0 {
                format!(", +{more_files}")
            } else {
                String::new()
            }
        ));
        if !s.top_members.is_empty() {
            lines.push(format!("  key: {}", s.top_members.join(", ")));
        }
    }
    if summaries.is_empty() {
        lines.push("(no resolved call edges; run `rekh index` or lower --min-confidence)".into());
    }
    let text = scout_pack::budget::fit_lines(&lines, budget);

    Ok(ClusterMapReport {
        min_confidence,
        modularity,
        edges_total: full.edges.len(),
        edges_kept: kept.len(),
        tier_counts: full.tier_counts,
        clusters: summaries,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use scout_store::Store;

    #[test]
    fn clusters_a_small_workspace_and_persists_graph() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let c = store.conn();
        for (id, path, name) in [
            (1, "a/x.rs", "alpha"),
            (2, "a/x.rs", "beta"),
            (3, "b/y.rs", "gamma"),
        ] {
            c.execute(
                "INSERT INTO symbols (id, path, name, kind, line_start, line_end, signature, parent)
                 VALUES (?1, ?2, ?3, 'function', ?4, ?5, '', NULL)",
                rusqlite::params![id, path, name, id * 10, id * 10 + 5],
            )
            .unwrap();
        }
        c.execute(
            "INSERT INTO refs (path, name, line) VALUES ('a/x.rs', 'beta', 12), ('a/x.rs', 'gamma', 13)",
            [],
        )
        .unwrap();
        let rep = build_cluster_map(c, dir.path(), 0.0, 500).unwrap();
        assert_eq!(rep.edges_total, 2);
        assert!(rep.text.contains("Architectural clusters"));
        assert!(scout_pack::tokens::count(&rep.text) <= 500);
        let persisted: i64 = c
            .query_row("SELECT count(*) FROM call_edge_confidence", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(persisted, 2);
        let strict = build_cluster_map(c, dir.path(), 0.99, 500).unwrap();
        assert_eq!(strict.edges_kept, 0);
    }
}
