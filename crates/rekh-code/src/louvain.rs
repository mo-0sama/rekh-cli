//! Deterministic Louvain community detection over the confidence-weighted symbol graph.
//!
//! Two-phase Louvain: local moving (phase 1) followed by community aggregation (phase 2),
//! repeated until modularity stops improving. Every iteration is over index-ordered `Vec`s or
//! `BTreeMap`s, so the result is bit-for-bit reproducible (no hash-order dependence, no RNG).

use std::collections::BTreeMap;

const EPS: f64 = 1e-9;
/// Maximum number of aggregation levels (a safety cap; real graphs converge in a handful).
const MAX_LEVELS: usize = 16;

#[derive(Debug, Clone)]
pub struct WeightedEdge {
    pub u: usize,
    pub v: usize,
    pub weight: f64,
}

#[derive(Debug, Clone)]
pub struct ArchitecturalCluster {
    pub cluster_id: usize,
    pub label: String,
    pub node_ids: Vec<usize>,
    pub internal_weight: f64,
    pub total_degree: f64,
}

/// Result of [`detect_louvain`]: clusters plus per-node modularity contributions.
#[derive(Debug, Clone)]
pub struct LouvainResult {
    pub clusters: Vec<ArchitecturalCluster>,
    /// Per-node share of the final modularity `Q`; sums to `Q`. Indexed by node id.
    pub node_modularity: Vec<f64>,
    /// Final Newman-Girvan modularity `Q`.
    pub modularity: f64,
}

/// Symmetric weighted graph. `adj[i][j] = A_ij`; self loops hold `A_ii` (twice the internal
/// edge weight, so `degree[i] = sum_j A_ij` stays consistent after aggregation).
struct Level {
    adj: Vec<BTreeMap<usize, f64>>,
    degree: Vec<f64>,
}

impl Level {
    fn n(&self) -> usize {
        self.adj.len()
    }
}

/// Phase 1: greedy local moving. Returns the community of each node (raw ids) and whether any
/// node moved.
fn local_moving(level: &Level, two_m: f64, max_passes: usize) -> (Vec<usize>, bool) {
    let n = level.n();
    let mut comm: Vec<usize> = (0..n).collect();
    let mut tot: Vec<f64> = level.degree.clone();
    let mut any_move = false;

    for _ in 0..max_passes.max(1) {
        let mut moved = false;
        for i in 0..n {
            let k_i = level.degree[i];
            if k_i <= EPS {
                continue;
            }
            let old_c = comm[i];
            let mut to_comm: BTreeMap<usize, f64> = BTreeMap::new();
            for (&j, &w) in &level.adj[i] {
                if j != i {
                    *to_comm.entry(comm[j]).or_insert(0.0) += w;
                }
            }
            tot[old_c] -= k_i;

            let mut best_c = old_c;
            let mut best_gain =
                to_comm.get(&old_c).copied().unwrap_or(0.0) - tot[old_c] * k_i / two_m;
            // BTreeMap order: ties resolve to the smallest community id.
            for (&c, &k_in) in &to_comm {
                let gain = k_in - tot[c] * k_i / two_m;
                if gain > best_gain + EPS {
                    best_gain = gain;
                    best_c = c;
                }
            }
            tot[best_c] += k_i;
            if best_c != old_c {
                comm[i] = best_c;
                moved = true;
                any_move = true;
            }
        }
        if !moved {
            break;
        }
    }
    (comm, any_move)
}

/// Renumber communities `0..k` by order of first appearance (smallest member node first).
fn renumber(comm: &[usize]) -> (Vec<usize>, usize) {
    let mut map: BTreeMap<usize, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(comm.len());
    for &c in comm {
        let next = map.len();
        out.push(*map.entry(c).or_insert(next));
    }
    (out, map.len())
}

/// Phase 2: collapse each community into a super-node.
fn aggregate(level: &Level, comm: &[usize], k: usize) -> Level {
    let mut adj: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); k];
    let mut degree = vec![0.0f64; k];
    for (i, row) in level.adj.iter().enumerate() {
        let ci = comm[i];
        degree[ci] += level.degree[i];
        for (&j, &w) in row {
            *adj[ci].entry(comm[j]).or_insert(0.0) += w;
        }
    }
    Level { adj, degree }
}

/// Runs deterministic Louvain community detection over the confidence-weighted symbol graph.
///
/// `max_passes` bounds the local-moving sweeps per level. Edges with non-positive weight,
/// self loops and out-of-range endpoints are ignored. Clusters are returned sorted by total
/// degree (descending, ties by smallest member id) with `cluster_id` equal to the position.
pub fn detect_louvain(
    num_nodes: usize,
    edges: &[WeightedEdge],
    node_names: &[String],
    max_passes: usize,
) -> LouvainResult {
    if num_nodes == 0 {
        return LouvainResult {
            clusters: Vec::new(),
            node_modularity: Vec::new(),
            modularity: 0.0,
        };
    }

    let mut adj: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); num_nodes];
    let mut degree = vec![0.0f64; num_nodes];
    for e in edges {
        if e.u < num_nodes
            && e.v < num_nodes
            && e.u != e.v
            && e.weight > 0.0
            && e.weight.is_finite()
        {
            *adj[e.u].entry(e.v).or_insert(0.0) += e.weight;
            *adj[e.v].entry(e.u).or_insert(0.0) += e.weight;
            degree[e.u] += e.weight;
            degree[e.v] += e.weight;
        }
    }
    // Sum in index order (not edge order) so the float result is order-independent.
    let two_m: f64 = degree.iter().sum();

    if two_m <= EPS {
        return LouvainResult {
            clusters: vec![ArchitecturalCluster {
                cluster_id: 0,
                label: "workspace".to_string(),
                node_ids: (0..num_nodes).collect(),
                internal_weight: 0.0,
                total_degree: 0.0,
            }],
            node_modularity: vec![0.0; num_nodes],
            modularity: 0.0,
        };
    }

    // membership[node] = community at the current aggregation level.
    let mut membership: Vec<usize> = (0..num_nodes).collect();
    let mut level = Level {
        adj: adj.clone(),
        degree: degree.clone(),
    };

    for _ in 0..MAX_LEVELS {
        let (comm, moved) = local_moving(&level, two_m, max_passes);
        if !moved {
            break;
        }
        let (comm, k) = renumber(&comm);
        for m in membership.iter_mut() {
            *m = comm[*m];
        }
        if k == level.n() {
            break;
        }
        level = aggregate(&level, &comm, k);
    }

    let (membership, k) = renumber(&membership);
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); k];
    for (node, &c) in membership.iter().enumerate() {
        groups[c].push(node);
    }

    // Per-community stats and modularity.
    let mut comm_tot = vec![0.0f64; k];
    for (node, &c) in membership.iter().enumerate() {
        comm_tot[c] += degree[node];
    }
    let mut node_mod = vec![0.0f64; num_nodes];
    let mut q = 0.0;
    let mut clusters = Vec::with_capacity(k);
    for (c, members) in groups.into_iter().enumerate() {
        let mut int_w = 0.0;
        let mut hub = members[0];
        for &u in &members {
            if degree[u] > degree[hub] + EPS {
                hub = u;
            }
            let mut k_in = 0.0;
            for (&v, &w) in &adj[u] {
                if membership[v] == c {
                    k_in += w;
                }
            }
            int_w += k_in;
            let contrib = k_in / two_m - degree[u] * comm_tot[c] / (two_m * two_m);
            node_mod[u] = contrib;
            q += contrib;
        }
        let label = node_names
            .get(hub)
            .cloned()
            .unwrap_or_else(|| format!("cluster_{c}"));
        clusters.push(ArchitecturalCluster {
            cluster_id: c,
            label,
            node_ids: members,
            internal_weight: int_w * 0.5,
            total_degree: comm_tot[c],
        });
    }

    clusters.sort_by(|a, b| {
        b.total_degree
            .total_cmp(&a.total_degree)
            .then_with(|| a.node_ids[0].cmp(&b.node_ids[0]))
    });
    for (i, c) in clusters.iter_mut().enumerate() {
        c.cluster_id = i;
    }
    LouvainResult {
        clusters,
        node_modularity: node_mod,
        modularity: q,
    }
}

/// Spec-compatible entry point returning only the clusters. See [`detect_louvain`].
pub fn detect_louvain_clusters(
    num_nodes: usize,
    edges: &[WeightedEdge],
    node_names: &[String],
    max_passes: usize,
) -> Vec<ArchitecturalCluster> {
    detect_louvain(num_nodes, edges, node_names, max_passes).clusters
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(u: usize, v: usize, weight: f64) -> WeightedEdge {
        WeightedEdge { u, v, weight }
    }

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("Sym{i}")).collect()
    }

    fn two_cliques() -> Vec<WeightedEdge> {
        vec![
            e(0, 1, 10.0),
            e(1, 2, 10.0),
            e(0, 2, 10.0),
            e(2, 3, 0.15),
            e(3, 4, 10.0),
            e(4, 5, 10.0),
            e(3, 5, 10.0),
        ]
    }

    #[test]
    fn test_louvain_separates_two_dense_cliques_connected_by_weak_bridge() {
        let clusters = detect_louvain_clusters(6, &two_cliques(), &names(6), 10);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].node_ids.len(), 3);
        assert_eq!(clusters[1].node_ids.len(), 3);
        assert_eq!(clusters[0].node_ids, vec![0, 1, 2]);
        assert_eq!(clusters[1].node_ids, vec![3, 4, 5]);
        assert_eq!(clusters[0].cluster_id, 0);
    }

    #[test]
    fn test_louvain_is_deterministic_and_edge_order_independent() {
        let a = detect_louvain(6, &two_cliques(), &names(6), 10);
        let mut rev = two_cliques();
        rev.reverse();
        let b = detect_louvain(6, &rev, &names(6), 10);
        let key = |r: &LouvainResult| {
            r.clusters
                .iter()
                .map(|c| (c.node_ids.clone(), c.label.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(key(&a), key(&b));
        assert_eq!(a.modularity.to_bits(), b.modularity.to_bits());
        for _ in 0..5 {
            let c = detect_louvain(6, &two_cliques(), &names(6), 10);
            assert_eq!(key(&a), key(&c));
        }
    }

    #[test]
    fn test_modularity_is_positive_and_contributions_sum_to_q() {
        let r = detect_louvain(6, &two_cliques(), &names(6), 10);
        assert!(r.modularity > 0.4, "Q = {}", r.modularity);
        let sum: f64 = r.node_modularity.iter().sum();
        assert!((sum - r.modularity).abs() < 1e-12);
    }

    #[test]
    fn test_aggregation_merges_chain_of_cliques_into_modules() {
        // Four triangles in a ring joined by weak edges: needs aggregation to stay stable.
        let mut edges = Vec::new();
        for t in 0..4 {
            let b = t * 3;
            edges.push(e(b, b + 1, 5.0));
            edges.push(e(b + 1, b + 2, 5.0));
            edges.push(e(b, b + 2, 5.0));
            edges.push(e(b + 2, (b + 3) % 12, 0.2));
        }
        let r = detect_louvain(12, &edges, &names(12), 10);
        assert_eq!(r.clusters.len(), 4);
        assert!(r.clusters.iter().all(|c| c.node_ids.len() == 3));
    }

    #[test]
    fn test_degenerate_inputs() {
        assert!(detect_louvain_clusters(0, &[], &[], 5).is_empty());
        let c = detect_louvain_clusters(
            3,
            &[e(0, 0, 4.0), e(0, 9, 1.0), e(0, 1, -1.0)],
            &names(3),
            5,
        );
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].label, "workspace");
        assert_eq!(c[0].node_ids, vec![0, 1, 2]);
    }
}
