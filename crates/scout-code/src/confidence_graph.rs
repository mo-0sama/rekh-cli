//! 6-tier confidence call graph over the symbol/ref index, plus Louvain architectural clusters.
//!
//! The index stores definitions (`symbols`) and bare identifier references (`refs`: path, name,
//! line). A reference carries no resolved target, so this module resolves each one to candidate
//! definitions and assigns an [`EdgeConfidenceTier`]:
//!
//! | tier | meaning | weight |
//! |------|---------|--------|
//! | 0 | LSP-verified (caller supplies the verified pairs) | 1.00 |
//! | 1 | name is imported in the caller file from a module matching the definition's path | 0.95 |
//! | 2 | definition is in the same file (or is the only match in the same directory) | 0.90 |
//! | 3 | the call is qualified (`pack::celf::pack`) and the qualifier matches parent/module | 0.85 |
//! | 4 | unqualified, exactly one definition of the name in the workspace | 0.75 |
//! | 5 | ambiguous name, N > 1 definitions | `0.15 / ln(1 + N)` clamped to `[0.05, 0.15]` |
//!
//! Ambiguous weight: the spec prose says `0.15 / ln(1 + N)` while its sample code used
//! `0.30 / ln(1 + N)` clamped to `[0.05, 0.30]`. `0.15` is canonical here (and in
//! `scout_core::research::EdgeConfidenceTier::weight`, the DDL comment and the tests): an
//! ambiguous call fans out to N targets, so the per-edge weight must stay well under the
//! unique-match tier (0.75) for the total fan-out mass not to dominate PageRank and Louvain.
//!
//! Within one reference only the best (lowest-numbered) tier among its candidates is kept; the
//! rest are discarded as resolved-away. All iteration is over sorted collections, so output is
//! deterministic.

use crate::graph::RefGraph;
use crate::louvain::{detect_louvain, WeightedEdge};
use anyhow::Result;
use rusqlite::{params, Connection};
use scout_core::EdgeConfidenceTier;
use std::collections::{BTreeMap, BTreeSet};

/// A definition row from the `symbols` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolRow {
    pub id: i64,
    pub path: String,
    pub name: String,
    pub kind: String,
    pub line_start: u32,
    pub line_end: u32,
    pub parent: Option<String>,
}

/// A reference row from the `refs` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefRow {
    pub path: String,
    pub name: String,
    pub line: u32,
}

/// One resolved, confidence-weighted call/reference edge between two symbols.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfidenceEdge {
    pub caller: i64,
    pub callee: i64,
    pub tier: EdgeConfidenceTier,
    pub weight: f64,
    /// `"call"` for function/method callees, `"reference"` for type-like callees.
    pub kind: &'static str,
}

/// A persisted architectural cluster.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolCluster {
    pub cluster_id: usize,
    pub label: String,
    pub symbol_ids: Vec<i64>,
    pub internal_weight: f64,
    pub total_degree: f64,
}

/// Outcome of [`build_and_persist`].
#[derive(Debug, Clone)]
pub struct ConfidenceGraphReport {
    pub edges: Vec<ConfidenceEdge>,
    pub clusters: Vec<SymbolCluster>,
    pub modularity: f64,
    /// Edge count per tier (index = tier number).
    pub tier_counts: [usize; 6],
}

const STEM_IS_DIR: [&str; 5] = ["mod", "index", "lib", "main", "__init__"];
const IMPORT_PREFIXES: [&str; 8] = [
    "use ", "pub use ", "import ", "from ", "using ", "#include", "require", "const ",
];

fn is_test_path(p: &str) -> bool {
    p.contains("/tests/") || p.contains("/fixtures/") || p.starts_with("tests/")
}

fn tier_from_number(n: i64) -> EdgeConfidenceTier {
    match n {
        0 => EdgeConfidenceTier::LspVerified,
        1 => EdgeConfidenceTier::ExplicitImportResolved,
        2 => EdgeConfidenceTier::IntraModule,
        3 => EdgeConfidenceTier::PathSuffixMatch,
        4 => EdgeConfidenceTier::WorkspaceUnique,
        _ => EdgeConfidenceTier::AmbiguousGlobal,
    }
}

fn is_callable(kind: &str) -> bool {
    kind == "function" || kind == "method"
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// Module names a definition's file can be imported/qualified as: the file stem (or the parent
/// directory for `mod.rs`/`index.js`/`__init__.py`-style files).
fn module_hints(path: &str) -> Vec<String> {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = file.split('.').next().unwrap_or(file);
    let dir_name = dir.rsplit('/').next().unwrap_or("");
    let mut out = Vec::new();
    if STEM_IS_DIR.contains(&stem) {
        if !dir_name.is_empty() {
            out.push(dir_name.to_string());
        }
    } else {
        out.push(stem.to_string());
    }
    out
}

fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
}

/// Token sets of the import statements in a source file (multi-line statements are joined).
fn import_statements(src: &str) -> Vec<BTreeSet<String>> {
    let mut out = Vec::new();
    let mut lines = src.lines();
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        if !IMPORT_PREFIXES.iter().any(|p| t.starts_with(p)) {
            continue;
        }
        if t.starts_with("const ") && !t.contains("require") {
            continue;
        }
        let mut stmt = t.to_string();
        let mut extra = 0;
        let depth = |s: &str| {
            s.chars().fold(0i32, |d, c| match c {
                '{' | '(' | '[' => d + 1,
                '}' | ')' | ']' => d - 1,
                _ => d,
            })
        };
        while depth(&stmt) > 0 && extra < 40 {
            match lines.next() {
                Some(l) => {
                    stmt.push(' ');
                    stmt.push_str(l.trim());
                    extra += 1;
                }
                None => break,
            }
        }
        out.push(tokens(&stmt).map(str::to_string).collect());
    }
    out
}

/// The identifier immediately qualifying the first whole-token occurrence of `name` on `line`
/// (`pack::celf::pack` -> `celf`, `self.repo.save()` -> `repo`).
fn qualifier_before(line: &str, name: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    // The last whole-token occurrence is the call target (earlier ones are path qualifiers).
    let start = line.rmatch_indices(name).map(|(i, _)| i).find(|&i| {
        let end = i + name.len();
        let before = i > 0 && is_word(bytes[i - 1]);
        let after = end < bytes.len() && is_word(bytes[end]);
        !before && !after
    })?;
    let head = line[..start].trim_end();
    let rest = ["::", "->", ".", "\\"]
        .iter()
        .find_map(|sep| head.strip_suffix(sep))?
        .trim_end();
    let q: String = rest
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if q.is_empty() {
        None
    } else {
        Some(q)
    }
}

/// Read all symbols and refs from the index (sorted for determinism), skipping test/fixture paths.
pub fn load_index_rows(conn: &Connection) -> Result<(Vec<SymbolRow>, Vec<RefRow>)> {
    let mut stmt = conn.prepare(
        "SELECT id, path, name, kind, line_start, line_end, parent FROM symbols ORDER BY id",
    )?;
    let symbols = stmt
        .query_map([], |r| {
            Ok(SymbolRow {
                id: r.get(0)?,
                path: r.get(1)?,
                name: r.get(2)?,
                kind: r.get(3)?,
                line_start: r.get::<_, i64>(4)? as u32,
                line_end: r.get::<_, i64>(5)? as u32,
                parent: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|s| !is_test_path(&s.path))
        .collect();
    let mut stmt = conn.prepare("SELECT path, name, line FROM refs ORDER BY path, line, name")?;
    let refs = stmt
        .query_map([], |r| {
            Ok(RefRow {
                path: r.get(0)?,
                name: r.get(1)?,
                line: r.get::<_, i64>(2)? as u32,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|r| !is_test_path(&r.path))
        .collect();
    Ok((symbols, refs))
}

/// Resolve references to confidence-weighted symbol edges.
///
/// `read_source(path)` returns a file's text (used for Tier 1 imports and Tier 3 qualifiers); if
/// it returns `None` those tiers are simply unavailable for that file. `lsp_verified` holds
/// `(caller_id, callee_id)` pairs confirmed by a language server (Tier 0).
pub fn build_confidence_edges(
    symbols: &[SymbolRow],
    refs: &[RefRow],
    read_source: &dyn Fn(&str) -> Option<String>,
    lsp_verified: &BTreeSet<(i64, i64)>,
) -> Vec<ConfidenceEdge> {
    let mut by_name: BTreeMap<&str, Vec<&SymbolRow>> = BTreeMap::new();
    let mut by_path: BTreeMap<&str, Vec<&SymbolRow>> = BTreeMap::new();
    for s in symbols {
        by_name.entry(&s.name).or_default().push(s);
        if s.kind != "module" {
            by_path.entry(&s.path).or_default().push(s);
        }
    }
    for v in by_name.values_mut().chain(by_path.values_mut()) {
        v.sort_by_key(|s| s.id);
    }

    struct FileCtx {
        lines: Vec<String>,
        imports: Vec<BTreeSet<String>>,
    }
    let mut files: BTreeMap<&str, Option<FileCtx>> = BTreeMap::new();

    let mut best: BTreeMap<(i64, i64, &'static str), (EdgeConfidenceTier, f64)> = BTreeMap::new();

    for r in refs {
        let Some(defs) = by_name.get(r.name.as_str()) else {
            continue;
        };
        // Innermost enclosing symbol (callables preferred over type containers).
        let Some(caller) = by_path.get(r.path.as_str()).and_then(|v| {
            v.iter()
                .filter(|s| s.line_start <= r.line && r.line <= s.line_end)
                .min_by_key(|s| (!is_callable(&s.kind), s.line_end - s.line_start, s.id))
        }) else {
            continue;
        };

        let ctx = files.entry(r.path.as_str()).or_insert_with(|| {
            read_source(&r.path).map(|src| FileCtx {
                lines: src.lines().map(str::to_string).collect(),
                imports: import_statements(&src),
            })
        });
        let qualifier = ctx
            .as_ref()
            .and_then(|c| c.lines.get((r.line as usize).wrapping_sub(1)))
            .and_then(|l| qualifier_before(l, &r.name));
        let import_stmts: Vec<&BTreeSet<String>> = ctx
            .as_ref()
            .map(|c| c.imports.iter().filter(|s| s.contains(&r.name)).collect())
            .unwrap_or_default();

        let cands: Vec<&SymbolRow> = defs.iter().copied().filter(|d| d.id != caller.id).collect();
        let n_defs = defs.len();
        let same_dir_cnt = cands
            .iter()
            .filter(|d| dir_of(&d.path) == dir_of(&caller.path))
            .count();

        let tier_of = |d: &SymbolRow| -> Option<EdgeConfidenceTier> {
            if lsp_verified.contains(&(caller.id, d.id)) {
                return Some(EdgeConfidenceTier::LspVerified);
            }
            let hints = module_hints(&d.path);
            if d.path != caller.path
                && import_stmts
                    .iter()
                    .any(|stmt| hints.iter().any(|h| stmt.contains(h)))
            {
                return Some(EdgeConfidenceTier::ExplicitImportResolved);
            }
            if d.path == caller.path {
                return Some(EdgeConfidenceTier::IntraModule);
            }
            if same_dir_cnt == 1 && dir_of(&d.path) == dir_of(&caller.path) {
                return Some(EdgeConfidenceTier::IntraModule);
            }
            if let Some(q) = &qualifier {
                if d.parent.as_deref() == Some(q.as_str()) || hints.iter().any(|h| h == q) {
                    return Some(EdgeConfidenceTier::PathSuffixMatch);
                }
            }
            None
        };

        let mut resolved: Vec<(&SymbolRow, EdgeConfidenceTier)> = cands
            .iter()
            .filter_map(|d| tier_of(d).map(|t| (*d, t)))
            .collect();
        if let Some(min_tier) = resolved.iter().map(|(_, t)| *t as i32).min() {
            resolved.retain(|(_, t)| *t as i32 == min_tier);
            // A same-file hit can still be ambiguous (two `new`s); a qualifier narrows it.
            if resolved.len() > 1 {
                if let Some(q) = &qualifier {
                    let narrowed: Vec<_> = resolved
                        .iter()
                        .filter(|(d, _)| d.parent.as_deref() == Some(q.as_str()))
                        .cloned()
                        .collect();
                    if !narrowed.is_empty() {
                        resolved = narrowed;
                    }
                }
            }
        } else if n_defs == 1 {
            resolved = cands
                .iter()
                .map(|d| (*d, EdgeConfidenceTier::WorkspaceUnique))
                .collect();
        } else {
            resolved = cands
                .iter()
                .map(|d| (*d, EdgeConfidenceTier::AmbiguousGlobal))
                .collect();
        }

        for (d, tier) in resolved {
            let kind = if is_callable(&d.kind) {
                "call"
            } else {
                "reference"
            };
            let w = tier.weight(n_defs);
            let slot = best.entry((caller.id, d.id, kind)).or_insert((tier, w));
            if w > slot.1 {
                *slot = (tier, w);
            }
        }
    }

    best.into_iter()
        .map(|((caller, callee, kind), (tier, weight))| ConfidenceEdge {
            caller,
            callee,
            tier,
            weight,
            kind,
        })
        .collect()
}

/// Replace the contents of `call_edge_confidence` with `edges`.
pub fn persist_call_edges(conn: &Connection, edges: &[ConfidenceEdge]) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM call_edge_confidence", [])?;
    {
        let mut ins = tx.prepare(
            "INSERT OR REPLACE INTO call_edge_confidence
             (caller_symbol_id, callee_symbol_id, confidence_tier, confidence_weight, edge_kind)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for e in edges {
            ins.execute(params![e.caller, e.callee, e.tier as i64, e.weight, e.kind])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Load persisted edges, ordered by (caller, callee, kind).
pub fn load_call_edges(conn: &Connection) -> Result<Vec<ConfidenceEdge>> {
    let mut stmt = conn.prepare(
        "SELECT caller_symbol_id, callee_symbol_id, confidence_tier, confidence_weight, edge_kind
         FROM call_edge_confidence ORDER BY caller_symbol_id, callee_symbol_id, edge_kind",
    )?;
    let rows = stmt
        .query_map([], |r| {
            let kind: String = r.get(4)?;
            Ok(ConfidenceEdge {
                caller: r.get(0)?,
                callee: r.get(1)?,
                tier: tier_from_number(r.get(2)?),
                weight: r.get(3)?,
                kind: if kind == "call" { "call" } else { "reference" },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Cluster the symbols that participate in `edges` with Louvain. Symbols without edges are not
/// clustered. Returned clusters are ordered by total degree (cluster 0 is the heaviest), and the
/// second value is the per-symbol modularity contribution.
pub fn cluster_symbols(
    symbols: &[SymbolRow],
    edges: &[ConfidenceEdge],
    max_passes: usize,
) -> (Vec<SymbolCluster>, BTreeMap<i64, f64>, f64) {
    let names: BTreeMap<i64, &str> = symbols.iter().map(|s| (s.id, s.name.as_str())).collect();
    let ids: BTreeSet<i64> = edges.iter().flat_map(|e| [e.caller, e.callee]).collect();
    let ids: Vec<i64> = ids.into_iter().collect();
    let index: BTreeMap<i64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let wedges: Vec<WeightedEdge> = edges
        .iter()
        .map(|e| WeightedEdge {
            u: index[&e.caller],
            v: index[&e.callee],
            weight: e.weight,
        })
        .collect();
    let node_names: Vec<String> = ids
        .iter()
        .map(|id| {
            names
                .get(id)
                .map_or_else(|| format!("symbol_{id}"), |n| (*n).to_string())
        })
        .collect();
    let res = detect_louvain(ids.len(), &wedges, &node_names, max_passes);
    let clusters = res
        .clusters
        .into_iter()
        .map(|c| SymbolCluster {
            cluster_id: c.cluster_id,
            label: c.label,
            symbol_ids: c.node_ids.iter().map(|&i| ids[i]).collect(),
            internal_weight: c.internal_weight,
            total_degree: c.total_degree,
        })
        .collect();
    let contrib = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, res.node_modularity[i]))
        .collect();
    (clusters, contrib, res.modularity)
}

/// Replace the contents of `symbol_clusters`.
pub fn persist_clusters(
    conn: &Connection,
    clusters: &[SymbolCluster],
    contribution: &BTreeMap<i64, f64>,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM symbol_clusters", [])?;
    {
        let mut ins = tx.prepare(
            "INSERT OR REPLACE INTO symbol_clusters
             (symbol_id, cluster_id, cluster_label, modularity_contribution)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for c in clusters {
            for &sid in &c.symbol_ids {
                let q = contribution.get(&sid).copied().unwrap_or(0.0);
                ins.execute(params![sid, c.cluster_id as i64, c.label, q])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Load persisted clusters grouped by cluster id (heaviest cluster first as stored: id order).
pub fn load_clusters(conn: &Connection) -> Result<Vec<SymbolCluster>> {
    let mut stmt = conn.prepare(
        "SELECT cluster_id, cluster_label, symbol_id FROM symbol_clusters
         ORDER BY cluster_id, symbol_id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out: Vec<SymbolCluster> = Vec::new();
    for (cid, label, sid) in rows {
        match out.last_mut() {
            Some(c) if c.cluster_id == cid as usize => c.symbol_ids.push(sid),
            _ => out.push(SymbolCluster {
                cluster_id: cid as usize,
                label,
                symbol_ids: vec![sid],
                internal_weight: 0.0,
                total_degree: 0.0,
            }),
        }
    }
    Ok(out)
}

/// Confidence-weighted personalized PageRank over symbols (spec 2.1 update equation), reusing
/// the file-level [`crate::map::pagerank`] on a symbol graph. Returns `(symbol_id, score)` for
/// every symbol in `edges`, ordered by symbol id. `personalization` maps symbol id to teleport
/// mass (missing ids get 0; empty map means uniform).
pub fn confidence_pagerank(
    edges: &[ConfidenceEdge],
    personalization: &BTreeMap<i64, f64>,
) -> Vec<(i64, f64)> {
    let ids: Vec<i64> = edges
        .iter()
        .flat_map(|e| [e.caller, e.callee])
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let index: BTreeMap<i64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let mut acc: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); ids.len()];
    for e in edges {
        *acc[index[&e.caller]].entry(index[&e.callee]).or_insert(0.0) += e.weight;
    }
    let graph = RefGraph {
        files: ids.iter().map(i64::to_string).collect(),
        file_indices: Default::default(),
        adj: acc.into_iter().map(|m| m.into_iter().collect()).collect(),
    };
    let pers: Vec<f64> = ids
        .iter()
        .map(|id| personalization.get(id).copied().unwrap_or(0.0))
        .collect();
    let scores = crate::map::pagerank(
        &graph,
        if personalization.is_empty() {
            None
        } else {
            Some(&pers)
        },
    );
    ids.into_iter().zip(scores).collect()
}

/// End to end: read the index, resolve edges, cluster, and persist both tables.
pub fn build_and_persist(
    conn: &Connection,
    read_source: &dyn Fn(&str) -> Option<String>,
    lsp_verified: &BTreeSet<(i64, i64)>,
) -> Result<ConfidenceGraphReport> {
    let (symbols, refs) = load_index_rows(conn)?;
    let edges = build_confidence_edges(&symbols, &refs, read_source, lsp_verified);
    let (clusters, contribution, modularity) = cluster_symbols(&symbols, &edges, 20);
    persist_call_edges(conn, &edges)?;
    persist_clusters(conn, &clusters, &contribution)?;
    let mut tier_counts = [0usize; 6];
    for e in &edges {
        tier_counts[e.tier as usize] += 1;
    }
    Ok(ConfidenceGraphReport {
        edges,
        clusters,
        modularity,
        tier_counts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use scout_store::Store;

    fn sym(
        id: i64,
        path: &str,
        name: &str,
        kind: &str,
        a: u32,
        b: u32,
        parent: Option<&str>,
    ) -> SymbolRow {
        SymbolRow {
            id,
            path: path.into(),
            name: name.into(),
            kind: kind.into(),
            line_start: a,
            line_end: b,
            parent: parent.map(str::to_string),
        }
    }

    fn rf(path: &str, name: &str, line: u32) -> RefRow {
        RefRow {
            path: path.into(),
            name: name.into(),
            line,
        }
    }

    fn no_src(_: &str) -> Option<String> {
        None
    }

    fn tier_of_only(
        edges: &[ConfidenceEdge],
        caller: i64,
        callee: i64,
    ) -> Option<EdgeConfidenceTier> {
        edges
            .iter()
            .find(|e| e.caller == caller && e.callee == callee)
            .map(|e| e.tier)
    }

    #[test]
    fn ambiguous_weight_matches_prose_formula() {
        let w = EdgeConfidenceTier::AmbiguousGlobal.weight(9);
        assert!((w - 0.15 / 10f64.ln()).abs() < 1e-12);
        assert!(w < EdgeConfidenceTier::WorkspaceUnique.weight(1));
    }

    #[test]
    fn unique_name_is_tier4_and_ambiguous_is_tier5_with_all_targets() {
        let symbols = vec![
            sym(1, "a/x.rs", "caller", "function", 1, 10, None),
            sym(2, "b/y.rs", "unique_fn", "function", 1, 5, None),
            sym(3, "c/z.rs", "new", "function", 1, 5, None),
            sym(4, "d/w.rs", "new", "function", 1, 5, None),
            sym(5, "e/v.rs", "new", "function", 1, 5, None),
        ];
        let refs = vec![rf("a/x.rs", "unique_fn", 3), rf("a/x.rs", "new", 4)];
        let edges = build_confidence_edges(&symbols, &refs, &no_src, &BTreeSet::new());
        assert_eq!(
            tier_of_only(&edges, 1, 2),
            Some(EdgeConfidenceTier::WorkspaceUnique)
        );
        for callee in [3, 4, 5] {
            let e = edges.iter().find(|e| e.callee == callee).unwrap();
            assert_eq!(e.tier, EdgeConfidenceTier::AmbiguousGlobal);
            assert!((e.weight - 0.15 / 4f64.ln()).abs() < 1e-12);
        }
    }

    #[test]
    fn same_file_beats_ambiguity_and_drops_other_candidates() {
        let symbols = vec![
            sym(1, "a/x.rs", "caller", "function", 1, 10, None),
            sym(2, "a/x.rs", "run", "function", 12, 15, None),
            sym(3, "b/y.rs", "run", "function", 1, 5, None),
        ];
        let refs = vec![rf("a/x.rs", "run", 3)];
        let edges = build_confidence_edges(&symbols, &refs, &no_src, &BTreeSet::new());
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].callee, 2);
        assert_eq!(edges[0].tier, EdgeConfidenceTier::IntraModule);
    }

    #[test]
    fn import_and_qualifier_tiers_use_source() {
        let symbols = vec![
            sym(1, "app/main_flow.rs", "go", "function", 1, 20, None),
            sym(2, "pack/celf.rs", "pack", "function", 1, 5, None),
            sym(3, "other/misc.rs", "pack", "function", 1, 5, None),
            sym(4, "svc/repo.rs", "save", "method", 1, 5, Some("Repo")),
            sym(5, "svc/cache.rs", "save", "method", 1, 5, Some("Cache")),
        ];
        let src = "use crate::pack::celf::pack;\nfn go() {\n    pack(1);\n    Repo::save();\n}\n";
        let read = |p: &str| (p == "app/main_flow.rs").then(|| src.to_string());
        let refs = vec![
            rf("app/main_flow.rs", "pack", 3),
            rf("app/main_flow.rs", "save", 4),
        ];
        let edges = build_confidence_edges(&symbols, &refs, &read, &BTreeSet::new());
        assert_eq!(
            tier_of_only(&edges, 1, 2),
            Some(EdgeConfidenceTier::ExplicitImportResolved)
        );
        assert_eq!(tier_of_only(&edges, 1, 3), None);
        assert_eq!(
            tier_of_only(&edges, 1, 4),
            Some(EdgeConfidenceTier::PathSuffixMatch)
        );
        assert_eq!(tier_of_only(&edges, 1, 5), None);
    }

    #[test]
    fn lsp_verified_is_tier0() {
        let symbols = vec![
            sym(1, "a/x.rs", "caller", "function", 1, 10, None),
            sym(2, "b/y.rs", "run", "function", 1, 5, None),
            sym(3, "c/z.rs", "run", "function", 1, 5, None),
        ];
        let lsp: BTreeSet<_> = [(1, 3)].into_iter().collect();
        let edges = build_confidence_edges(&symbols, &[rf("a/x.rs", "run", 2)], &no_src, &lsp);
        assert_eq!(edges.len(), 1);
        assert_eq!(
            (edges[0].callee, edges[0].tier),
            (3, EdgeConfidenceTier::LspVerified)
        );
        assert_eq!(edges[0].weight, 1.0);
    }

    #[test]
    fn qualifier_extraction() {
        assert_eq!(
            qualifier_before("x = pack::celf::pack(1)", "pack").as_deref(),
            Some("celf")
        );
        assert_eq!(
            qualifier_before("self.repo.save()", "save").as_deref(),
            Some("repo")
        );
        assert_eq!(qualifier_before("save()", "save"), None);
        assert_eq!(qualifier_before("a.unsaved(); save()", "save"), None);
    }

    #[test]
    fn persists_edges_and_clusters_and_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let conn = store.conn();
        // Two modules of three functions, each fully calling within, one weak ambiguous bridge.
        let mut id = 0;
        for (path, names) in [
            ("m1/a.rs", ["a1", "a2", "a3"]),
            ("m2/b.rs", ["b1", "b2", "b3"]),
        ] {
            for (i, n) in names.iter().enumerate() {
                id += 1;
                let l = (i as i64) * 10 + 1;
                conn.execute(
                    "INSERT INTO symbols (id, path, name, kind, line_start, line_end, signature)
                     VALUES (?1, ?2, ?3, 'function', ?4, ?5, '')",
                    params![id, path, n, l, l + 9],
                )
                .unwrap();
            }
        }
        let r = |p: &str, n: &str, l: i64| {
            conn.execute(
                "INSERT INTO refs (path, name, line) VALUES (?1, ?2, ?3)",
                params![p, n, l],
            )
            .unwrap();
        };
        r("m1/a.rs", "a2", 2);
        r("m1/a.rs", "a3", 3);
        r("m1/a.rs", "a3", 12);
        r("m2/b.rs", "b2", 2);
        r("m2/b.rs", "b3", 3);
        r("m2/b.rs", "b3", 12);
        r("m1/a.rs", "b1", 22);

        let first = build_and_persist(conn, &no_src, &BTreeSet::new()).unwrap();
        let second = build_and_persist(conn, &no_src, &BTreeSet::new()).unwrap();
        assert_eq!(first.edges, second.edges);
        assert_eq!(first.clusters, second.clusters);
        assert_eq!(first.modularity.to_bits(), second.modularity.to_bits());

        let stored = load_call_edges(conn).unwrap();
        assert_eq!(stored, first.edges);
        assert_eq!(first.tier_counts.iter().sum::<usize>(), first.edges.len());

        assert_eq!(first.clusters.len(), 2);
        let loaded = load_clusters(conn).unwrap();
        assert_eq!(loaded.len(), 2);
        let m1: Vec<i64> = vec![1, 2, 3];
        assert!(loaded.iter().any(|c| c.symbol_ids == m1));
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbol_clusters", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 6);

        let pr = confidence_pagerank(&stored, &BTreeMap::new());
        let total: f64 = pr.iter().map(|(_, s)| s).sum();
        assert!((total - 1.0).abs() < 1e-3, "total {total}");
    }
}
