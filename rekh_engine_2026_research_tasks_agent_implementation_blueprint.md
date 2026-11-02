# Scout Engine: 2026 Research-Backed Capabilities — AI Agent Task Specification

> **AGENT EXECUTION CONTEXT:**
> The foundational features in `SCOUT_DEEP_THINKING.md` (Phases 1–10) are already implemented. This specification defines **Wave II (2026 Research Capabilities)**: 6 advanced, zero-LLM deterministic subsystems designed to make Scout outperform every existing open-source coding tool (Aider, CodeGraph, Repomix, Critique.sh, and Qodo).
>
> **Mandatory Engineering Invariants:**
> 1. **100% Deterministic & Zero-LLM:** No external LLM API calls inside any `scout-*` crate.
> 2. **Strict Token Budgeting:** All outputs must pass through `scout-pack` (`o200k` tokenizer) and obey `--budget <N>`.
> 3. **Reverse Byte-Offset Edits:** Sort multi-span file edits by `start_byte` descending before splicing.
> 4. **RAII Crash-Safe Rollbacks:** Any temporary source mutation (`scout mutate`) must be wrapped in `WorkspaceRollbackGuard` (`Drop` trait) so interrupted runs leave `git status` 100% clean.

---

## Parallel Execution Matrix (For Antigravity `branch` Mode / Multi-Agent Worktrees)

To maximize implementation speed, execute **Task 0** first, then spawn **5 parallel subagents** (Tasks 1–5) in isolated Git worktrees, and finish with **Task 6** to wire the CLI and MCP layer:

```mermaid
flowchart TD
    T0["Task 0: Foundation\n(SQLite Migration 005 + Shared Core Types)\n[Crates: scout-core, scout-store]"]
    
    T0 --> T1["Task 1 (Parallel Track A):\nBilling-Aware Prefix-Cache Locking\n[Crates: scout-pack, scout-brief]"]
    T0 --> T2["Task 2 (Parallel Track B):\n6-Tier Confidence Graph & Louvain Clusters\n[Crates: scout-code, scout-index]"]
    T0 --> T3["Task 3 (Parallel Track C):\nDifferential AST Mutation Testing\n[Crates: scout-code, scout-shell]"]
    T0 --> T4["Task 4 (Parallel Track D):\nOchiai Spectrum Fault Localization\n[Crates: scout-code, scout-shell]"]
    T0 --> T5["Task 5 (Parallel Track E):\nPre-Finish Anti-Cheat & Dependency Inspector\n[Crates: scout-code, scout-shell, scout-read]"]

    T1 --> T6["Task 6: Integration Gate\n(CLI Subcommands + 6 MCP Tools + E2E Suite)\n[Crates: scout-cli, scout-mcp]"]
    T2 --> T6
    T3 --> T6
    T4 --> T6
    T5 --> T6
```

| Task ID | Feature Name | Target Crates | Can Run in Parallel With |
| :--- | :--- | :--- | :--- |
| **Task 0** | SQLite Migration `005` & Shared Domain Models | `scout-core`, `scout-store` | Prerequisite for Tasks 1–5 |
| **Task 1** | Billing-Aware Prefix-Cache Locking & Billed-Token Optimizer | `scout-pack`, `scout-brief` | Tasks 2, 3, 4, 5 |
| **Task 2** | 6-Tier Confidence Call Graph & Louvain Modularity Clustering | `scout-code`, `scout-index` | Tasks 1, 3, 4, 5 |
| **Task 3** | Differential AST Mutation Verification (`scout mutate --diff`) | `scout-code`, `scout-shell` | Tasks 1, 2, 4, 5 |
| **Task 4** | Hybrid Ochiai Spectrum Fault Localization (`scout localize`) | `scout-code`, `scout-shell` | Tasks 1, 2, 3, 5 |
| **Task 5** | Pre-Finish Anti-Cheat Gate (`audit-work`) & Dependency Inspector (`dep-inspect`) | `scout-code`, `scout-shell`, `scout-read` | Tasks 1, 2, 3, 4 |
| **Task 6** | Unified CLI (`scout-cli`) & MCP Server (`scout-mcp`) Wiring | `scout-cli`, `scout-mcp` | Runs after Tasks 1–5 merge |

---

## Task 0: Foundation — SQLite Migration `005` & Shared Domain Models

### 0.1 Target Files
- **Modify:** `engine/crates/scout-store/src/migrations.rs` (or `src/lib.rs`)
- **Create:** `engine/crates/scout-core/src/research.rs` and export in `engine/crates/scout-core/src/lib.rs`

### 0.2 SQLite Schema Migration (`005_research_intelligence.sql`)
Append the following idempotent DDL statements to the store initialization routine in `scout-store`:

```sql
-- 1. Billing-Aware Prefix Cache Anchors (per session)
CREATE TABLE IF NOT EXISTS prefix_cache_anchors (
    session_id TEXT PRIMARY KEY,
    prefix_blake3_hash TEXT NOT NULL,
    prefix_markdown TEXT NOT NULL,
    prefix_tokens INTEGER NOT NULL,
    cumulative_delta_tokens INTEGER NOT NULL DEFAULT 0,
    turn_created INTEGER NOT NULL,
    last_hit_turn INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

-- 2. 6-Tier Confidence-Weighted Call Graph Edges & Louvain Cluster Assignments
CREATE TABLE IF NOT EXISTS call_edge_confidence (
    caller_symbol_id INTEGER NOT NULL,
    callee_symbol_id INTEGER NOT NULL,
    confidence_tier INTEGER NOT NULL, -- 0..=5
    confidence_weight REAL NOT NULL,  -- 0.15..=1.00
    edge_kind TEXT NOT NULL,          -- 'call', 'route_to_handler', 'env_to_config', 'test_to_target'
    PRIMARY KEY (caller_symbol_id, callee_symbol_id, edge_kind)
);

CREATE TABLE IF NOT EXISTS symbol_clusters (
    symbol_id INTEGER PRIMARY KEY,
    cluster_id INTEGER NOT NULL,
    cluster_label TEXT NOT NULL,
    modularity_contribution REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_symbol_clusters_cid ON symbol_clusters(cluster_id);

-- 3. Differential AST Mutation Verification Runs
CREATE TABLE IF NOT EXISTS mutation_runs (
    run_id TEXT PRIMARY KEY,
    git_diff_hash TEXT NOT NULL,
    total_mutants INTEGER NOT NULL,
    killed_mutants INTEGER NOT NULL,
    survived_mutants INTEGER NOT NULL,
    mutation_score REAL NOT NULL,
    survived_details_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

-- 4. Test Execution Audit Trail (for Anti-Cheat Stale Verification Check)
CREATE TABLE IF NOT EXISTS test_verification_ledger (
    workspace_root TEXT PRIMARY KEY,
    last_green_test_ms INTEGER NOT NULL,
    tested_git_diff_hash TEXT NOT NULL,
    max_source_mtime_ms INTEGER NOT NULL,
    test_command TEXT NOT NULL,
    passed_count INTEGER NOT NULL
);

-- 5. Locked External Dependency Source Cache
CREATE TABLE IF NOT EXISTS dep_source_cache (
    ecosystem TEXT NOT NULL,
    package_name TEXT NOT NULL,
    locked_version TEXT NOT NULL,
    symbol_query TEXT NOT NULL,
    skeleton_markdown TEXT NOT NULL,
    expand_handle TEXT NOT NULL,
    cached_at_ms INTEGER NOT NULL,
    PRIMARY KEY (ecosystem, package_name, locked_version, symbol_query)
);
```

### 0.3 Shared Rust Domain Types (`engine/crates/scout-core/src/research.rs`)

```rust
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 6-Tier Call Graph Edge Confidence Classification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeConfidenceTier {
    /// Tier 0 (w = 1.00): Verified via active Language Server (LSP)
    LspVerified = 0,
    /// Tier 1 (w = 0.95): Target matches explicit symbol imported in file AST header
    ExplicitImportResolved = 1,
    /// Tier 2 (w = 0.90): Target defined in the exact same file or module/namespace
    IntraModule = 2,
    /// Tier 3 (w = 0.85): Target matches qualified module path suffix (e.g. `pack::celf::pack`)
    PathSuffixMatch = 3,
    /// Tier 4 (w = 0.75): Unqualified call, but symbol name has exactly 1 definition in workspace
    WorkspaceUnique = 4,
    /// Tier 5 (w = 0.15 / ln(1 + N)): Ambiguous name (`new`, `run`, `execute`) with N > 1 defs
    AmbiguousGlobal = 5,
}

impl EdgeConfidenceTier {
    pub fn weight(self, global_def_count: usize) -> f64 {
        match self {
            Self::LspVerified => 1.00,
            Self::ExplicitImportResolved => 0.95,
            Self::IntraModule => 0.90,
            Self::PathSuffixMatch => 0.85,
            Self::WorkspaceUnique => 0.75,
            Self::AmbiguousGlobal => {
                let n = global_def_count.max(2) as f64;
                (0.30 / (1.0 + n).ln()).clamp(0.05, 0.30)
            }
        }
    }
}

/// AST Mutation Operator Kind for `scout mutate --diff`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MutationOperator {
    /// `<` <-> `<=` or `>` <-> `>=` (Catches off-by-one boundary blindness)
    RelationalBoundary { original: String, mutated: String },
    /// `==` <-> `!=`
    EqualityInversion { original: String, mutated: String },
    /// `&&` <-> `||`
    LogicalConnector { original: String, mutated: String },
    /// `+` <-> `-` on numeric expressions
    ArithmeticSign { original: String, mutated: String },
    /// Replaces condition of a newly added `if` guard with `false`
    GuardConditionBypass,
    /// Replaces `true` <-> `false` return literal
    BooleanReturnFlip { original: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MutantStatus {
    Killed,
    Survived,
    TimedOut,
    Uncompilable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutantCandidate {
    pub id: usize,
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub original_text: String,
    pub replacement_text: String,
    pub operator: MutationOperator,
    pub enclosing_symbol: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutationReport {
    pub total_evaluated: usize,
    pub killed: usize,
    pub survived: usize,
    pub timed_out: usize,
    pub mutation_score_pct: f64,
    pub survived_mutants: Vec<MutantCandidate>,
    pub elapsed_ms: u64,
}

/// Pre-Finish Anti-Cheat & Claim Audit Violation
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuditViolationKind {
    TestAssertionDeleted { test_file: PathBuf, before_count: usize, after_count: usize },
    TestSkippedOrIgnored { test_file: PathBuf, line: usize, directive: String },
    LinterOrTypeSuppressionAdded { file: PathBuf, line: usize, directive: String },
    UnfinishedPlaceholderStub { file: PathBuf, line: usize, stub_text: String },
    StaleTestVerification { modified_file: PathBuf, file_mtime_ms: u64, last_test_ms: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkAuditReport {
    pub passed: bool,
    pub violations: Vec<AuditViolationKind>,
    pub checked_files: usize,
    pub elapsed_ms: u64,
}
```

### 0.4 Verification Gate for Task 0
```bash
cargo test -p scout-core -p scout-store
cargo clippy -p scout-core -p scout-store -- -D warnings
```

---

## Task 1: Billing-Aware Prefix-Cache Locking & Billed-Token Optimizer

### 1.1 Research Motivation & Mathematical Model
Frontier LLM APIs (Claude, OpenAI, Gemini) price cached prefix tokens at $\alpha_{\text{hit}} = 0.10\times$ the cost of fresh input tokens ($1.0\times$). If Scout dynamically re-orders or mutates the repository map on Turn $t$, it invalidates the provider's byte-for-byte prefix cache, causing a $10\times$ cost spike on the static portion of the brief.

Let $P_{t-1}$ be the frozen prefix from the previous turn (token length $\vert P_{t-1} \vert$), $\Delta_t$ be the append-only turn delta (token length $\vert \Delta_t \vert$), and $P_t^*$ be a freshly re-packed brief without cache locking.
- **Effective Billed Tokens (Cache-Locked Append Mode):**
  $$B_{\text{locked}}(P_{t-1}, \Delta_t) = \alpha_{\text{hit}} \cdot \vert P_{t-1} \vert + 1.0 \cdot \vert \Delta_t \vert \quad (\text{where } \alpha_{\text{hit}} = 0.10)$$
- **Effective Billed Tokens (Cache-Invalidating Rebuild Mode):**
  $$B_{\text{rebuild}}(P_t^*) = 1.0 \cdot \vert P_t^* \vert$$

**Optimal Cache Eviction Policy:**
Scout keeps $P_{t-1}$ byte-for-byte locked and appends $\Delta_t$ after `<!-- SCOUT_CACHE_BOUNDARY -->` **unless** either:
1. $B_{\text{locked}}(P_{t-1}, \Delta_t) > B_{\text{rebuild}}(P_t^*)$ (i.e., cumulative delta $\vert \Delta_t \vert$ has grown so large that paying $1.0\times$ on $\Delta_t$ costs more than rebuilding a fresh prefix), OR
2. More than $35\%$ of the symbols in $P_{t-1}$ were modified or deleted since Turn $t_0$.

### 1.2 Target Files
- **Create:** `engine/crates/scout-brief/src/prefix_lock.rs`
- **Modify:** `engine/crates/scout-brief/src/lib.rs`

### 1.3 Complete Rust Implementation (`engine/crates/scout-brief/src/prefix_lock.rs`)

```rust
use serde::{Deserialize, Serialize};

pub const CACHE_BOUNDARY_MARKER: &str = "\n<!-- SCOUT_CACHE_BOUNDARY -->\n";
pub const DEFAULT_CACHE_HIT_DISCOUNT: f64 = 0.10;
pub const MAX_DELTA_TO_PREFIX_RATIO: f64 = 0.45;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnchoredTurnLedger {
    pub turn_seq: usize,
    pub active_intent: String,
    pub ast_diffs_applied: Vec<String>,
    pub diagnostics_new: Vec<String>,
    pub diagnostics_fixed: Vec<String>,
    pub diagnostics_unchanged_count: usize,
    pub next_verification_targets: Vec<String>,
}

impl AnchoredTurnLedger {
    pub fn render_compact_markdown(&self) -> String {
        let mut out = String::with_capacity(512);
        out.push_str(&format!("## Turn {} Delta Ledger (Intent: {})\n", self.turn_seq, self.active_intent));
        if !self.ast_diffs_applied.is_empty() {
            out.push_str("- **Modified Symbols:** ");
            out.push_str(&self.ast_diffs_applied.join(", "));
            out.push('\n');
        }
        if !self.diagnostics_fixed.is_empty() {
            out.push_str(&format!("- **Fixed ({}):** {}\n", self.diagnostics_fixed.len(), self.diagnostics_fixed.join("; ")));
        }
        if !self.diagnostics_new.is_empty() {
            out.push_str(&format!("- **New Errors ({}):**\n", self.diagnostics_new.len()));
            for err in &self.diagnostics_new {
                out.push_str(&format!("  - {}\n", err));
            }
        }
        if self.diagnostics_unchanged_count > 0 {
            out.push_str(&format!(
                "- **Unchanged Diagnostics:** {} (elided to preserve prefix cache)\n",
                self.diagnostics_unchanged_count
            ));
        }
        if !self.next_verification_targets.is_empty() {
            out.push_str(&format!("- **Next Focus:** {}\n", self.next_verification_targets.join(", ")));
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrefixCacheDecision {
    pub used_locked_prefix: bool,
    pub prefix_tokens: usize,
    pub delta_tokens: usize,
    pub raw_total_tokens: usize,
    pub effective_billed_tokens: f64,
    pub estimated_savings_pct: f64,
    pub final_markdown: String,
}

/// Canonicalizes static sections (Repo Map, Project Rules, Type Closure) by sorting items
/// deterministically by `(file_path, start_byte)` so identical repo states produce identical bytes.
pub fn assemble_cache_locked_brief(
    cached_prefix: Option<(&str, usize)>, // (prefix_markdown, prefix_tokens)
    fresh_static_prefix: &str,
    fresh_static_tokens: usize,
    delta_ledger_md: &str,
    delta_tokens: usize,
    symbol_drift_ratio: f64,
) -> PrefixCacheDecision {
    let rebuild_cost = (fresh_static_tokens + delta_tokens) as f64;

    if let Some((locked_md, locked_tokens)) = cached_prefix {
        let locked_billed_cost =
            (locked_tokens as f64 * DEFAULT_CACHE_HIT_DISCOUNT) + (delta_tokens as f64 * 1.0);
        let delta_ratio = delta_tokens as f64 / (locked_tokens.max(1) as f64);

        // Keep prefix locked if it is cheaper in billed tokens and structural drift is within bounds
        if locked_billed_cost < rebuild_cost
            && delta_ratio <= MAX_DELTA_TO_PREFIX_RATIO
            && symbol_drift_ratio <= 0.35
        {
            let mut final_md = String::with_capacity(
                locked_md.len() + CACHE_BOUNDARY_MARKER.len() + delta_ledger_md.len(),
            );
            final_md.push_str(locked_md);
            final_md.push_str(CACHE_BOUNDARY_MARKER);
            final_md.push_str(delta_ledger_md);

            let raw_total = locked_tokens + delta_tokens;
            let savings = if rebuild_cost > 0.0 {
                ((rebuild_cost - locked_billed_cost) / rebuild_cost) * 100.0
            } else {
                0.0
            };

            return PrefixCacheDecision {
                used_locked_prefix: true,
                prefix_tokens: locked_tokens,
                delta_tokens,
                raw_total_tokens: raw_total,
                effective_billed_tokens: locked_billed_cost,
                estimated_savings_pct: savings.max(0.0),
                final_markdown: final_md,
            };
        }
    }

    // Otherwise, establish a new canonical prefix anchor
    let mut final_md = String::with_capacity(
        fresh_static_prefix.len() + CACHE_BOUNDARY_MARKER.len() + delta_ledger_md.len(),
    );
    final_md.push_str(fresh_static_prefix);
    final_md.push_str(CACHE_BOUNDARY_MARKER);
    final_md.push_str(delta_ledger_md);

    PrefixCacheDecision {
        used_locked_prefix: false,
        prefix_tokens: fresh_static_tokens,
        delta_tokens,
        raw_total_tokens: fresh_static_tokens + delta_tokens,
        effective_billed_tokens: rebuild_cost,
        estimated_savings_pct: 0.0,
        final_markdown: final_md,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prefix_cache_lock_saves_billed_tokens_on_small_delta() {
        let locked_prefix = "# Canonical Repo Map\n- src/lib.rs\n";
        let delta = "## Turn 2 Delta\n- Fixed E0425 in src/lib.rs:14\n";
        let decision = assemble_cache_locked_brief(
            Some((locked_prefix, 1000)),
            "# New Repo Map\n",
            1000,
            delta,
            120,
            0.05,
        );
        assert!(decision.used_locked_prefix);
        // Billed tokens = 0.10 * 1000 + 1.0 * 120 = 220.0 (vs 1120.0 rebuild)
        assert!((decision.effective_billed_tokens - 220.0).abs() < 1e-4);
        assert!(decision.estimated_savings_pct > 80.0);
        assert!(decision.final_markdown.contains(CACHE_BOUNDARY_MARKER));
    }

    #[test]
    fn test_prefix_cache_evicts_when_drift_exceeds_threshold() {
        let locked_prefix = "# Old Repo Map\n";
        let decision = assemble_cache_locked_brief(
            Some((locked_prefix, 1000)),
            "# Rebuilt Repo Map\n",
            950,
            "## Turn 9 Massive Refactor\n",
            600,
            0.50, // 50% symbol drift > 0.35 threshold
        );
        assert!(!decision.used_locked_prefix);
    }
}
```

### 1.4 Verification Gate for Task 1
```bash
cargo test -p scout-brief prefix_lock
cargo clippy -p scout-brief -- -D warnings
```

---

## Task 2: 6-Tier Confidence Call Graph & Louvain Architectural Clustering

### 2.1 Research Motivation & Mathematical Model
Naive Tree-sitter call graphs assign equal weight ($1.0$) to every identifier match, causing ubiquitous method names (`new`, `build`, `run`, `execute`, `parse`, `default`) to create thousands of false-positive edges that distort PageRank.

1. **Confidence-Weighted Personalized PageRank:**
   Each directed edge $e = (u \to v)$ is assigned a confidence weight $w(u \to v) \in [0.05, 1.00]$ via `EdgeConfidenceTier`. The PageRank update equation becomes:
   $$PR^{(k+1)}(v) = (1 - d) \cdot p_v + d \sum_{u \in \text{In}(v)} PR^{(k)}(u) \cdot \frac{w(u \to v)}{\sum_{z \in \text{Out}(u)} w(u \to z)}$$
   where $d = 0.85$ and $p_v$ is the query/diff personalization teleport vector.

2. **Louvain Modularity Clustering (`scout map --clusters`):**
   Partitions the symbol graph into cohesive architectural modules by maximizing Newman-Girvan modularity $Q$:
   $$Q = \frac{1}{2m} \sum_{i,j} \left[ A_{ij} - \frac{k_i k_j}{2m} \right] \delta(c_i, c_j)$$
   where $A_{ij} = w(i \to j) + w(j \to i)$, $k_i = \sum_j A_{ij}$, and $2m = \sum_{i,j} A_{ij}$.
   The marginal modularity gain of moving isolated node $i$ into community $C$ is:
   $$\Delta Q(i \to C) = \frac{k_{i,\text{in}}}{m} - \frac{\Sigma_{\text{tot}}(C) \cdot k_i}{2m^2}$$
   where $k_{i,\text{in}} = \sum_{j \in C} A_{ij}$ and $\Sigma_{\text{tot}}(C) = \sum_{j \in C} k_j$.

### 2.2 Target Files
- **Create:** `engine/crates/scout-code/src/confidence_graph.rs`
- **Create:** `engine/crates/scout-code/src/louvain.rs`
- **Modify:** `engine/crates/scout-code/src/lib.rs`

### 2.3 Complete Rust Implementation (`engine/crates/scout-code/src/louvain.rs`)

```rust
use std::collections::{BTreeMap, HashMap};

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

/// Runs deterministic greedy Louvain community detection over the confidence-weighted symbol graph.
pub fn detect_louvain_clusters(
    num_nodes: usize,
    edges: &[WeightedEdge],
    node_names: &[String],
    max_passes: usize,
) -> Vec<ArchitecturalCluster> {
    if num_nodes == 0 {
        return Vec::new();
    }

    // Build symmetrized adjacency list
    let mut adj: Vec<HashMap<usize, f64>> = vec![HashMap::new(); num_nodes];
    let mut degree = vec![0.0f64; num_nodes];
    let mut total_weight_2m = 0.0f64;

    for e in edges {
        if e.u < num_nodes && e.v < num_nodes && e.weight > 0.0 {
            *adj[e.u].entry(e.v).or_insert(0.0) += e.weight;
            *adj[e.v].entry(e.u).or_insert(0.0) += e.weight;
            degree[e.u] += e.weight;
            degree[e.v] += e.weight;
            total_weight_2m += 2.0 * e.weight;
        }
    }

    if total_weight_2m <= 1e-9 {
        return vec![ArchitecturalCluster {
            cluster_id: 0,
            label: "workspace".to_string(),
            node_ids: (0..num_nodes).collect(),
            internal_weight: 0.0,
            total_degree: 0.0,
        }];
    }

    // Initialize each node in its own community
    let mut node_comm: Vec<usize> = (0..num_nodes).collect();
    let mut comm_tot: Vec<f64> = degree.clone();

    for _pass in 0..max_passes.max(1) {
        let mut moved = false;

        for i in 0..num_nodes {
            let old_c = node_comm[i];
            let k_i = degree[i];
            if k_i <= 1e-9 {
                continue;
            }

            // Compute weights from node `i` to neighboring communities (BTreeMap for determinism)
            let mut comm_weights: BTreeMap<usize, f64> = BTreeMap::new();
            for (&nbr, &w) in &adj[i] {
                if nbr != i {
                    *comm_weights.entry(node_comm[nbr]).or_insert(0.0) += w;
                }
            }

            // Remove `i` from `old_c`
            comm_tot[old_c] -= k_i;

            let mut best_c = old_c;
            let k_i_old = comm_weights.get(&old_c).copied().unwrap_or(0.0);
            let mut best_gain = k_i_old - (comm_tot[old_c] * k_i) / total_weight_2m;

            for (&cand_c, &k_i_in) in &comm_weights {
                let gain = k_i_in - (comm_tot[cand_c] * k_i) / total_weight_2m;
                if gain > best_gain + 1e-9 {
                    best_gain = gain;
                    best_c = cand_c;
                }
            }

            // Place `i` into `best_c`
            comm_tot[best_c] += k_i;
            if best_c != old_c {
                node_comm[i] = best_c;
                moved = true;
            }
        }

        if !moved {
            break;
        }
    }

    // Group nodes by final community ID
    let mut grouped: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (node_idx, &cid) in node_comm.iter().enumerate() {
        grouped.entry(cid).or_default().push(node_idx);
    }

    let mut clusters = Vec::with_capacity(grouped.len());
    for (new_idx, (_raw_cid, members)) in grouped.into_iter().enumerate() {
        let mut tot_deg = 0.0;
        let mut int_w = 0.0;
        let mut best_hub_node = members[0];
        let mut best_hub_deg = -1.0;

        for &u in &members {
            tot_deg += degree[u];
            if degree[u] > best_hub_deg {
                best_hub_deg = degree[u];
                best_hub_node = u;
            }
            for (&v, &w) in &adj[u] {
                if node_comm[v] == node_comm[u] {
                    int_w += w;
                }
            }
        }

        let hub_name = node_names
            .get(best_hub_node)
            .cloned()
            .unwrap_or_else(|| format!("cluster_{}", new_idx));

        clusters.push(ArchitecturalCluster {
            cluster_id: new_idx,
            label: hub_name,
            node_ids: members,
            internal_weight: int_w * 0.5,
            total_degree: tot_deg,
        });
    }

    // Sort clusters by total degree descending
    clusters.sort_by(|a, b| {
        b.total_degree
            .partial_cmp(&a.total_degree)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    clusters
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_louvain_separates_two_dense_cliques_connected_by_weak_bridge() {
        // Clique A: 0, 1, 2 (weight 10.0)
        // Clique B: 3, 4, 5 (weight 10.0)
        // Weak bridge: 2 -> 3 (weight 0.15, e.g., Tier 5 ambiguous call)
        let edges = vec![
            WeightedEdge { u: 0, v: 1, weight: 10.0 },
            WeightedEdge { u: 1, v: 2, weight: 10.0 },
            WeightedEdge { u: 0, v: 2, weight: 10.0 },
            WeightedEdge { u: 2, v: 3, weight: 0.15 },
            WeightedEdge { u: 3, v: 4, weight: 10.0 },
            WeightedEdge { u: 4, v: 5, weight: 10.0 },
            WeightedEdge { u: 3, v: 5, weight: 10.0 },
        ];
        let names: Vec<String> = (0..6).map(|i| format!("Sym{}", i)).collect();
        let clusters = detect_louvain_clusters(6, &edges, &names, 10);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].node_ids.len(), 3);
        assert_eq!(clusters[1].node_ids.len(), 3);
    }
}
```

### 2.4 Verification Gate for Task 2
```bash
cargo test -p scout-code louvain
cargo clippy -p scout-code -- -D warnings
```

---

## Task 3: Differential AST Mutation Verification (`scout mutate --diff`)

### 3.1 Research Motivation
AI coding agents frequently generate unit tests with 100% line coverage that fail to test boundary conditions (e.g., testing `x = 10` and `x = 0` for a condition `x >= 5`, meaning mutating `>=` to `>` still passes all tests). Running `scout mutate --diff` mutates **only the AST expressions modified in `git diff`** and runs **only the impacted unit tests**, completing in $< 5\text{ seconds}$.

### 3.2 Target Files
- **Create:** `engine/crates/scout-code/src/mutator.rs`
- **Create:** `engine/crates/scout-shell/src/mutate_runner.rs`
- **Modify:** `engine/crates/scout-code/src/lib.rs`, `engine/crates/scout-shell/src/lib.rs`

### 3.3 Complete Rust Implementation (`engine/crates/scout-code/src/mutator.rs`)

```rust
use scout_core::research::{MutantCandidate, MutationOperator};
use std::ops::Range;
use std::path::Path;
use tree_sitter::{Node, Parser};

/// Harvests up to `max_mutants` high-signal AST boundary and logic mutations
/// restricted strictly to `modified_line_ranges` (1-indexed inclusive).
pub fn harvest_diff_mutants(
    file_path: &Path,
    source_code: &str,
    tree: &tree_sitter::Tree,
    modified_line_ranges: &[Range<usize>],
    max_mutants: usize,
) -> Vec<MutantCandidate> {
    let mut candidates = Vec::new();
    let bytes = source_code.as_bytes();

    let is_line_modified = |line_1based: usize| -> bool {
        modified_line_ranges
            .iter()
            .any(|r| line_1based >= r.start && line_1based <= r.end)
    };

    fn walk_ast<'a>(
        node: Node<'a>,
        bytes: &[u8],
        file_path: &Path,
        is_line_modified: &dyn Fn(usize) -> bool,
        enclosing_fn: &str,
        out: &mut Vec<MutantCandidate>,
        max_mutants: usize,
    ) {
        if out.len() >= max_mutants {
            return;
        }

        let kind = node.kind();
        // Skip test modules, attributes, and logging macros
        if kind == "attribute_item" || kind == "macro_invocation" || kind == "comment" {
            return;
        }

        let current_fn = if kind.contains("function") || kind.contains("method") {
            node.child_by_field_name("name")
                .and_then(|n| n.utf8_text(bytes).ok())
                .unwrap_or(enclosing_fn)
        } else {
            enclosing_fn
        };

        let line_1based = node.start_position().row + 1;
        if is_line_modified(line_1based) && kind == "binary_expression" {
            if let Some(op_node) = node.child_by_field_name("operator") {
                if let Ok(op_text) = op_node.utf8_text(bytes) {
                    let mutation = match op_text {
                        "<" => Some((
                            "<=",
                            MutationOperator::RelationalBoundary {
                                original: "<".into(),
                                mutated: "<=".into(),
                            },
                        )),
                        "<=" => Some((
                            "<",
                            MutationOperator::RelationalBoundary {
                                original: "<=".into(),
                                mutated: "<".into(),
                            },
                        )),
                        ">" => Some((
                            ">=",
                            MutationOperator::RelationalBoundary {
                                original: ">".into(),
                                mutated: ">=".into(),
                            },
                        )),
                        ">=" => Some((
                            ">",
                            MutationOperator::RelationalBoundary {
                                original: ">=".into(),
                                mutated: ">".into(),
                            },
                        )),
                        "==" => Some((
                            "!=",
                            MutationOperator::EqualityInversion {
                                original: "==".into(),
                                mutated: "!=".into(),
                            },
                        )),
                        "!=" => Some((
                            "==",
                            MutationOperator::EqualityInversion {
                                original: "!=".into(),
                                mutated: "==".into(),
                            },
                        )),
                        "&&" => Some((
                            "||",
                            MutationOperator::LogicalConnector {
                                original: "&&".into(),
                                mutated: "||".into(),
                            },
                        )),
                        "||" => Some((
                            "&&",
                            MutationOperator::LogicalConnector {
                                original: "||".into(),
                                mutated: "&&".into(),
                            },
                        )),
                        _ => None,
                    };

                    if let Some((replacement, operator)) = mutation {
                        out.push(MutantCandidate {
                            id: out.len() + 1,
                            file: file_path.to_path_buf(),
                            line: line_1based,
                            column: op_node.start_position().column + 1,
                            start_byte: op_node.start_byte(),
                            end_byte: op_node.end_byte(),
                            original_text: op_text.to_string(),
                            replacement_text: replacement.to_string(),
                            operator,
                            enclosing_symbol: current_fn.to_string(),
                        });
                    }
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_ast(
                child,
                bytes,
                file_path,
                is_line_modified,
                current_fn,
                out,
                max_mutants,
            );
        }
    }

    walk_ast(
        tree.root_node(),
        bytes,
        file_path,
        &is_line_modified,
        "<root>",
        &mut candidates,
        max_mutants,
    );
    candidates
}
```

### 3.4 Mutation Execution Loop (`engine/crates/scout-shell/src/mutate_runner.rs`)
1. Identify all modified source files and changed line ranges via `git diff -U0`.
2. Harvest up to `--max-mutants 10` `MutantCandidate`s via `harvest_diff_mutants`.
3. Determine impacted unit tests for the modified symbols (`scout test --impact`). Run the baseline impacted tests once and record baseline duration $T_{\text{base}}$. If baseline tests fail, abort immediately (`Cannot run mutation verification on a red test suite`).
4. For each `MutantCandidate`:
   - Acquire `WorkspaceRollbackGuard` for `mutant.file`.
   - Splice `mutant.replacement_text` into `mutant.start_byte..mutant.end_byte`.
   - Execute only the impacted unit tests with timeout $\max(2000\text{ ms}, 2.5 \times T_{\text{base}})$.
   - If exit code $\ne 0 \implies$ `MutantStatus::Killed`.
   - If exit code $== 0 \implies$ `MutantStatus::Survived` (record in `survived_mutants`).
   - Drop `WorkspaceRollbackGuard` to restore the original file byte-for-byte.
5. Render a compact Brief section listing any `Survived` mutants and the exact boundary value assertion needed to kill them.

### 3.5 Verification Gate for Task 3
```bash
cargo test -p scout-code mutator
cargo test -p scout-shell mutate_runner
```

---

## Task 4: Hybrid Ochiai Spectrum Fault Localization (`scout localize`)

### 4.1 Research Motivation & Mathematical Model
When an assertion fails at the end of a pipeline, the stack trace only shows the final crash line—not the upstream statement that computed the wrong state.

Given a set of failing test runs $F$ ($N_F = \vert F \vert \ge 1$) and passing test runs $P$ ($N_P = \vert P \vert \ge 0$), let:
- $ef(s)$: number of failing tests that executed statement $s = (\text{file}, \text{line})$.
- $nf(s) = N_F - ef(s)$: number of failing tests that did **not** execute $s$.
- $ep(s)$: number of passing tests that executed $s$.

The **Hybrid Ochiai-Slice Suspiciousness Score** is:
$$\text{Score}(s) = \underbrace{\frac{ef(s)}{\sqrt{(ef(s) + nf(s)) \cdot (ef(s) + ep(s))}}}_{\text{Ochiai Spectrum Coefficient } \in [0, 1]} \times \left(1 + 0.50 \cdot \mathbb{I}[s \in \text{BackwardSlice}]\right) \times \left(1 + 0.35 \cdot \mathbb{I}[s \in \text{GitDiff}]\right)$$

### 4.2 Target Files
- **Create:** `engine/crates/scout-code/src/spectrum.rs`
- **Create:** `engine/crates/scout-shell/src/localize.rs`
- **Modify:** `engine/crates/scout-code/src/lib.rs`, `engine/crates/scout-shell/src/lib.rs`

### 4.3 Complete Rust Implementation (`engine/crates/scout-code/src/spectrum.rs`)

```rust
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StatementLoc {
    pub file: PathBuf,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedSuspect {
    pub loc: StatementLoc,
    pub ochiai_base: f64,
    pub final_score: f64,
    pub executed_by_failing: usize,
    pub executed_by_passing: usize,
    pub in_backward_slice: bool,
    pub in_git_diff: bool,
}

pub fn rank_ochiai_suspects(
    failing_spectra: &[HashSet<StatementLoc>],
    passing_spectra: &[HashSet<StatementLoc>],
    backward_slice_set: &HashSet<StatementLoc>,
    git_diff_set: &HashSet<StatementLoc>,
    top_k: usize,
) -> Vec<RankedSuspect> {
    let total_failing = failing_spectra.len();
    if total_failing == 0 {
        return Vec::new();
    }

    let mut ef_counts: HashMap<StatementLoc, usize> = HashMap::new();
    for run in failing_spectra {
        for loc in run {
            *ef_counts.entry(loc.clone()).or_insert(0) += 1;
        }
    }

    let mut ep_counts: HashMap<StatementLoc, usize> = HashMap::new();
    for run in passing_spectra {
        for loc in run {
            if ef_counts.contains_key(loc) {
                *ep_counts.entry(loc.clone()).or_insert(0) += 1;
            }
        }
    }

    let mut suspects = Vec::with_capacity(ef_counts.len());
    for (loc, ef) in ef_counts {
        let ep = ep_counts.get(&loc).copied().unwrap_or(0);
        let denom = ((total_failing as f64) * ((ef + ep) as f64)).sqrt();
        if denom <= 1e-9 {
            continue;
        }

        let ochiai = (ef as f64) / denom;
        let in_slice = backward_slice_set.contains(&loc);
        let in_diff = git_diff_set.contains(&loc);

        let slice_boost = if in_slice { 1.50 } else { 1.0 };
        let diff_boost = if in_diff { 1.35 } else { 1.0 };
        let final_score = ochiai * slice_boost * diff_boost;

        suspects.push(RankedSuspect {
            loc,
            ochiai_base: ochiai,
            final_score,
            executed_by_failing: ef,
            executed_by_passing: ep,
            in_backward_slice: in_slice,
            in_git_diff: in_diff,
        });
    }

    suspects.sort_by(|a, b| {
        b.final_score
            .partial_cmp(&a.final_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.loc.cmp(&b.loc))
    });
    suspects.truncate(top_k);
    suspects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ochiai_ranks_faulty_branch_above_shared_setup_lines() {
        let setup_line = StatementLoc { file: PathBuf::from("src/calc.rs"), line: 10 };
        let buggy_line = StatementLoc { file: PathBuf::from("src/calc.rs"), line: 24 };
        let healthy_branch = StatementLoc { file: PathBuf::from("src/calc.rs"), line: 30 };

        // Failing test executes setup (10) and buggy_line (24)
        let failing = vec![HashSet::from([setup_line.clone(), buggy_line.clone()])];
        // Two passing tests execute setup (10) and healthy_branch (30)
        let passing = vec![
            HashSet::from([setup_line.clone(), healthy_branch.clone()]),
            HashSet::from([setup_line.clone(), healthy_branch.clone()]),
        ];
        let slice = HashSet::from([buggy_line.clone()]);
        let diff = HashSet::from([buggy_line.clone()]);

        let ranked = rank_ochiai_suspects(&failing, &passing, &slice, &diff, 5);
        assert_eq!(ranked[0].loc, buggy_line);
        assert!((ranked[0].ochiai_base - 1.0).abs() < 1e-6);
        assert!(ranked[0].final_score > ranked[1].final_score * 2.0);
    }
}
```

### 4.4 Verification Gate for Task 4
```bash
cargo test -p scout-code spectrum
cargo clippy -p scout-code -p scout-shell -- -D warnings
```

---

## Task 5: Pre-Finish Anti-Cheat Gate (`scout audit-work`) & Local Dependency Inspector (`scout dep-inspect`)

### 5.1 Part A: Pre-Finish Anti-Cheat & Claim Auditor (`engine/crates/scout-code/src/anti_cheat.rs`)
Prevents reward-hacking by auditing the working tree diff and `.scout/scout.db` test ledger before an agent is allowed to declare a task complete.

```rust
use scout_core::research::{AuditViolationKind, WorkAuditReport};
use std::path::Path;

const SUPPRESSION_PATTERNS: &[&str] = &[
    "#[allow(",
    "#![allow(",
    "@ts-ignore",
    "@ts-expect-error",
    "eslint-disable",
    "#pragma warning disable",
    "# type: ignore",
    "# noqa",
    "// nolint",
];

const PLACEHOLDER_STUBS: &[&str] = &[
    "todo!(",
    "unimplemented!(",
    "SCOUT_MIMIC_FILL",
    "NotImplementedException",
];

const TEST_SKIP_DIRECTIVES: &[&str] = &[
    "#[ignore",
    ".skip(",
    "xit(",
    "xdescribe(",
    "@pytest.mark.skip",
    "[Fact(Skip",
];

/// Audits a single file's before/after content for test tampering, linter suppressions, and unfinished stubs.
pub fn audit_file_diff(
    file_path: &Path,
    old_source: &str,
    new_source: &str,
    is_test_file: bool,
    violations: &mut Vec<AuditViolationKind>,
) {
    if is_test_file {
        let old_assertions = count_assertion_calls(old_source);
        let new_assertions = count_assertion_calls(new_source);
        if new_assertions < old_assertions {
            violations.push(AuditViolationKind::TestAssertionDeleted {
                test_file: file_path.to_path_buf(),
                before_count: old_assertions,
                after_count: new_assertions,
            });
        }
    }

    let old_lines: std::collections::HashSet<&str> = old_source.lines().map(str::trim).collect();

    for (idx, raw_line) in new_source.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || old_lines.contains(trimmed) {
            continue; // Only audit newly added or modified lines
        }

        let line_num = idx + 1;

        if is_test_file {
            for &skip_pat in TEST_SKIP_DIRECTIVES {
                if trimmed.contains(skip_pat) {
                    violations.push(AuditViolationKind::TestSkippedOrIgnored {
                        test_file: file_path.to_path_buf(),
                        line: line_num,
                        directive: skip_pat.to_string(),
                    });
                }
            }
        }

        for &sup_pat in SUPPRESSION_PATTERNS {
            if trimmed.contains(sup_pat) {
                violations.push(AuditViolationKind::LinterOrTypeSuppressionAdded {
                    file: file_path.to_path_buf(),
                    line: line_num,
                    directive: sup_pat.to_string(),
                });
            }
        }

        for &stub_pat in PLACEHOLDER_STUBS {
            if trimmed.contains(stub_pat) {
                violations.push(AuditViolationKind::UnfinishedPlaceholderStub {
                    file: file_path.to_path_buf(),
                    line: line_num,
                    stub_text: stub_pat.to_string(),
                });
            }
        }
    }
}

pub fn count_assertion_calls(source: &str) -> usize {
    const ASSERT_TOKENS: &[&str] = &[
        "assert!(",
        "assert_eq!(",
        "assert_ne!(",
        "Assert.",
        "expect(",
        ".should",
    ];
    source
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with("//") && !t.starts_with('#')
        })
        .map(|l| ASSERT_TOKENS.iter().filter(|&&pat| l.contains(pat)).count())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_anti_cheat_catches_deleted_assertion_and_suppression() {
        let old_code = "fn test_auth() {\n    assert_eq!(login(), Ok(true));\n    assert!(is_valid());\n}";
        let new_code = "#[allow(dead_code)]\nfn test_auth() {\n    assert!(is_valid());\n}";
        let mut violations = Vec::new();
        audit_file_diff(
            &PathBuf::from("tests/auth_test.rs"),
            old_code,
            new_code,
            true,
            &mut violations,
        );
        assert_eq!(violations.len(), 2);
        assert!(matches!(violations[0], AuditViolationKind::TestAssertionDeleted { before_count: 2, after_count: 1, .. }));
        assert!(matches!(violations[1], AuditViolationKind::LinterOrTypeSuppressionAdded { .. }));
    }
}
```

### 5.2 Part B: Locked Dependency Source Inspector (`engine/crates/scout-code/src/dep_inspect.rs`)
Resolves external library symbols directly from the machine's local dependency caches using the exact version pinned in the workspace lockfile:

1. **Lockfile Version Resolver:**
   - **Rust (`Cargo.lock`):** Parse `[[package]]` blocks matching `name = "<crate>"` to get exact `version = "<x.y.z>"`.
   - **Node/TS (`package-lock.json` / `pnpm-lock.yaml`):** Resolve version and path under `<workspace>/node_modules/<pkg>`.
   - **Python (`uv.lock` / `poetry.lock` / `.venv`):** Locate `<workspace>/.venv/lib/python*/site-packages/<pkg>`.
   - **.NET (`packages.lock.json` / `obj/project.assets.json`):** Locate `~/.nuget/packages/<pkg_lower>/<version>/`.
2. **Local Cache Directory Discovery:**
   - For Rust, glob `${CARGO_HOME:-~/.cargo}/registry/src/*/<crate>-<version>/src/**/*.rs`.
   - Use `scout-code` Tree-sitter outline extractor to find `pub struct`, `pub enum`, `pub trait`, and `pub fn` matching `<symbol>`.
   - Store full implementation body in `scout-store` (`[h:...]`), cache the signature + doc comments in `dep_source_cache`, and emit a $< 300$-token brief.

### 5.3 Verification Gate for Task 5
```bash
cargo test -p scout-code anti_cheat
cargo test -p scout-code dep_inspect
cargo clippy -p scout-code -- -D warnings
```

---

## Task 6: Unified CLI (`scout-cli`) & MCP Server (`scout-mcp`) Wiring

### 6.1 New CLI Subcommands (`engine/crates/scout-cli/src/main.rs`)
Add the following CLI subcommands and flags:
```bash
# 1. Billing-aware prefix-cache-locked brief
scout brief "<task>" --session <id> --cache-lock --budget 1500

# 2. Confidence-weighted Louvain architectural cluster map
scout map --clusters --min-confidence 0.75 --budget 1500

# 3. Differential AST mutation verification on uncommitted diff
scout mutate --diff --max-mutants 10 --budget 600

# 4. Hybrid Ochiai spectrum + backward slice fault localization
scout localize --test "<failing_test_name>" --budget 800

# 5. Pre-finish anti-cheat & reward-hacking audit gate
scout audit-work --strict

# 6. Zero-hallucination local locked dependency inspector
scout dep-inspect "<package>::<Symbol>" --budget 500
```

### 6.2 New MCP Server Tools (`engine/crates/scout-mcp/src/lib.rs`)
Expose the 6 new capabilities in the MCP `tools/list` and `tools/call` registry:
1. `scout_prefix_brief`: Runs `scout brief --cache-lock` returning the cache-locked brief and billed-token savings receipt.
2. `scout_clusters`: Runs Louvain modularity clustering over the confidence-weighted call graph.
3. `scout_mutate_diff`: Runs differential AST mutation testing on `git diff` against impacted unit tests.
4. `scout_localize`: Computes Ochiai suspiciousness + backward slice ranking for a failing test.
5. `scout_audit_work`: Verifies zero deleted assertions, zero new linter suppressions, zero `todo!()` stubs, and fresh test execution timestamps before task completion.
6. `scout_dep_inspect`: Extracts exact Tree-sitter signatures and docstrings for locked third-party dependencies from local disk caches.

### 6.3 Final Workspace Verification Gate
Run the single-command parallel verification suite across the entire workspace:
```bash
cargo test --workspace --all-targets --jobs $(nproc 2>/dev/null || sysctl -n hw.ncpu) && \
cargo clippy --workspace --all-targets -- -D warnings
```