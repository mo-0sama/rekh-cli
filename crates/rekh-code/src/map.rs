use crate::graph::RefGraph;
use anyhow::Result;
use rekh_pack::tokens;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoMap {
    pub text: String,
    pub tokens: usize,
    pub raw_tokens: usize,
    pub files_included: usize,
    pub elapsed_ms: u64,
}

/// Compute Personalized PageRank over the reference graph.
pub fn pagerank(graph: &RefGraph, personalization: Option<&[f64]>) -> Vec<f64> {
    let n = graph.files.len();
    if n == 0 {
        return Vec::new();
    }

    let d = 0.85;
    let v: Vec<f64> = match personalization {
        Some(custom) if custom.len() == n => {
            let sum: f64 = custom.iter().sum();
            if sum > 0.0 {
                custom.iter().map(|&x| x / sum).collect()
            } else {
                vec![1.0 / n as f64; n]
            }
        }
        _ => vec![1.0 / n as f64; n],
    };

    let out_sums: Vec<f64> = (0..n)
        .map(|i| graph.adj[i].iter().map(|&(_, w)| w).sum())
        .collect();

    let mut p = v.clone();
    for _ in 0..30 {
        let mut next_p = vec![0.0; n];
        let mut dangling_sum = 0.0;

        for i in 0..n {
            let w_sum = out_sums[i];
            if w_sum > 0.0 {
                let share = (d * p[i]) / w_sum;
                for &(to, w) in &graph.adj[i] {
                    next_p[to] += share * w;
                }
            } else {
                dangling_sum += d * p[i];
            }
        }

        let base = (1.0 - d) + dangling_sum;
        let mut l1_delta = 0.0;
        for i in 0..n {
            next_p[i] += base * v[i];
            l1_delta += (next_p[i] - p[i]).abs();
        }

        p = next_p;
        if l1_delta < 1e-6 {
            break;
        }
    }

    p
}

/// Compute git recency and churn weights for files.
pub fn compute_git_churn_weights(root: &std::path::Path) -> HashMap<String, f64> {
    let mut weights = HashMap::new();
    let out = std::process::Command::new("git")
        .args(["log", "--name-only", "--format=COMMIT:%ct", "-n", "100"])
        .current_dir(root)
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(out) = out else { return weights };
    if !out.status.success() {
        return weights;
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let half_life_secs = 7.0 * 24.0 * 3600.0;
    let mut cur_ts: i64 = now;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(ts_str) = line.strip_prefix("COMMIT:") {
            cur_ts = ts_str.parse::<i64>().unwrap_or(now);
        } else {
            let delta_secs = (now - cur_ts).max(0) as f64;
            let decay = (-delta_secs / half_life_secs).exp2();
            *weights.entry(line.to_string()).or_default() += decay;
        }
    }
    weights
}

fn get_git_head(root: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if out.status.success() {
        let head = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !head.is_empty() {
            return Some(head);
        }
    }
    None
}

/// Retrieve churn weights from the cache for current HEAD or compute and cache them.
pub fn get_or_compute_churn_weights_conn(conn: &Connection, root: &Path) -> HashMap<String, f64> {
    let head = get_git_head(root);
    if let Some(ref h) = head {
        let cache_key = format!("churn:{}", h);
        if let Ok(mut stmt) = conn.prepare_cached("SELECT value FROM cache WHERE key = ?1") {
            if let Ok(val) = stmt.query_row(rusqlite::params![&cache_key], |row| {
                row.get::<_, Vec<u8>>(0)
            }) {
                if let Ok(weights) = serde_json::from_slice::<HashMap<String, f64>>(&val) {
                    return weights;
                }
            }
        }
    }

    let weights = compute_git_churn_weights(root);

    if let Some(ref h) = head {
        let cache_key = format!("churn:{}", h);
        if let Ok(data) = serde_json::to_vec(&weights) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0);
            let _ = conn.execute(
                "INSERT OR REPLACE INTO cache (key, value, created) VALUES (?1, ?2, ?3)",
                rusqlite::params![cache_key, data, now],
            );
        }
    }

    weights
}

/// Build a token-budgeted repo map using PageRank and reference in-degrees.
pub fn build_repo_map(
    conn: &Connection,
    graph: &RefGraph,
    budget: usize,
    focus: Option<&str>,
) -> Result<RepoMap> {
    build_repo_map_full(conn, graph, budget, focus, None, false, None)
}

/// Build a token-budgeted repo map using PageRank with optional git churn weighting.
pub fn build_repo_map_with_churn(
    conn: &Connection,
    graph: &RefGraph,
    budget: usize,
    focus: Option<&str>,
    churn: Option<&HashMap<String, f64>>,
) -> Result<RepoMap> {
    build_repo_map_full(conn, graph, budget, focus, churn, false, None)
}

/// Build a token-budgeted repo map using PageRank with optional git churn weighting, contracts, and workspace root.
pub fn build_repo_map_with_contracts(
    conn: &Connection,
    graph: &RefGraph,
    budget: usize,
    focus: Option<&str>,
    churn: Option<&HashMap<String, f64>>,
    contracts: bool,
    root: Option<&Path>,
) -> Result<RepoMap> {
    build_repo_map_full(conn, graph, budget, focus, churn, contracts, root)
}

/// Build a token-budgeted repo map using PageRank with optional git churn weighting and function contract annotations.
pub fn build_repo_map_full(
    conn: &Connection,
    graph: &RefGraph,
    budget: usize,
    focus: Option<&str>,
    churn: Option<&HashMap<String, f64>>,
    contracts: bool,
    root: Option<&Path>,
) -> Result<RepoMap> {
    build_repo_map_scoped(
        conn,
        graph,
        budget,
        &MapOptions {
            focus,
            churn,
            contracts,
            root,
            scope: None,
            workspace_path: None,
        },
    )
}

/// Optional inputs of a repo-map build.
#[derive(Clone, Copy, Default)]
pub struct MapOptions<'a> {
    /// Query or path terms that personalise PageRank.
    pub focus: Option<&'a str>,
    /// Per-file git churn weights.
    pub churn: Option<&'a HashMap<String, f64>>,
    /// Annotate functions with synthesized contracts.
    pub contracts: bool,
    /// Workspace root (needed to read sources for contracts and scopes).
    pub root: Option<&'a Path>,
    /// Restrict the map to a sub-project scope.
    pub scope: Option<&'a str>,
    /// Optional worktree directory to overlay uncommitted files onto the base index.
    pub workspace_path: Option<&'a Path>,
}

/// In-memory diff overlay of modified, untracked, and deleted files for an active worktree.
#[derive(Debug, Clone, Default)]
pub struct WorktreeOverlay {
    pub modified_or_added: HashMap<String, Vec<crate::symbols::Symbol>>,
    pub deleted: HashSet<String>,
}

/// Scan an active worktree via `git status --porcelain -z -uall` and extract symbols for changed files.
pub fn scan_worktree_overlay(workspace_path: &Path) -> Result<WorktreeOverlay> {
    let out = std::process::Command::new("git")
        .current_dir(workspace_path)
        .args(["status", "--porcelain", "-z", "-uall"])
        .output()?;

    if !out.status.success() {
        return Ok(WorktreeOverlay::default());
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut parts = stdout.split('\0');
    let mut overlay = WorktreeOverlay::default();

    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let status = &entry[..2];
        let rel_path = &entry[3..];

        // Handle rename or copy original path entry
        if status.starts_with('R') || status.starts_with('C') {
            if let Some(orig) = parts.next() {
                if status.starts_with('R') {
                    overlay.deleted.insert(orig.to_string());
                }
            }
        }

        if status.contains('D') {
            overlay.deleted.insert(rel_path.to_string());
            continue;
        }

        let lang = rekh_core::Lang::from_path(Path::new(rel_path));
        if lang == rekh_core::Lang::Other {
            continue;
        }

        let full_path = workspace_path.join(rel_path);
        if let Ok(content) = std::fs::read_to_string(&full_path) {
            if let Ok(analysis) = crate::symbols::extract_symbols(rel_path, &content, lang) {
                overlay
                    .modified_or_added
                    .insert(rel_path.to_string(), analysis.symbols);
            }
        }
    }

    Ok(overlay)
}

/// Build a token-budgeted repo map using PageRank with optional git churn weighting, contracts, root, and sub-project scope.
pub fn build_repo_map_scoped(
    conn: &Connection,
    graph: &RefGraph,
    budget: usize,
    opts: &MapOptions<'_>,
) -> Result<RepoMap> {
    let MapOptions {
        focus,
        churn,
        contracts,
        root,
        scope,
        workspace_path,
    } = *opts;
    let started = Instant::now();
    let n = graph.files.len();
    if n == 0 {
        return Ok(RepoMap {
            text: String::new(),
            tokens: 0,
            raw_tokens: 0,
            files_included: 0,
            elapsed_ms: 0,
        });
    }

    let (resolved_prefix, _) = if let (Some(r), Some(sc)) = (root, scope) {
        crate::subproject::resolve_scope(r, sc)
    } else if let Some(sc) = scope {
        (sc.trim_matches('/').to_string(), None)
    } else {
        (String::new(), None)
    };

    let computed_churn;
    let churn_ref = match churn {
        Some(c) => Some(c),
        None => {
            if let Some(r) = root {
                computed_churn = get_or_compute_churn_weights_conn(conn, r);
                Some(&computed_churn)
            } else {
                None
            }
        }
    };

    // 1. Teleport vector: v = β·query + (1-β)·churn, with β = 0.7 by default
    let beta = 0.7;
    let mut q = vec![1.0 / (n as f64); n];
    if let Some(foc) = focus {
        let terms: Vec<String> = foc
            .split_whitespace()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let mut raw_q = vec![1.0; n];
        let mut matched = false;
        for (i, path) in graph.files.iter().enumerate() {
            let p_lower = path.to_ascii_lowercase();
            if terms.iter().any(|t| p_lower.contains(t)) {
                raw_q[i] = 10.0;
                matched = true;
            }
        }
        if matched {
            let sum_q: f64 = raw_q.iter().sum();
            for i in 0..n {
                q[i] = raw_q[i] / sum_q;
            }
        }
    } else if let Some(sc) = scope {
        let mut raw_q = vec![1.0; n];
        let mut matched = false;
        for (i, path) in graph.files.iter().enumerate() {
            if crate::subproject::matches_scope(path, sc, Some(&resolved_prefix)) {
                raw_q[i] = 10.0;
                matched = true;
            }
        }
        if matched {
            let sum_q: f64 = raw_q.iter().sum();
            for i in 0..n {
                q[i] = raw_q[i] / sum_q;
            }
        }
    }

    let mut c = vec![1.0 / (n as f64); n];
    if let Some(churn_weights) = churn_ref {
        let mut raw_c = vec![1.0; n];
        let mut has_churn = false;
        for (i, path) in graph.files.iter().enumerate() {
            if let Some(&w) = churn_weights.get(path) {
                raw_c[i] += w * 5.0;
                has_churn = true;
            }
        }
        if has_churn {
            let sum_c: f64 = raw_c.iter().sum();
            for i in 0..n {
                c[i] = raw_c[i] / sum_c;
            }
        }
    }

    let v: Vec<f64> = (0..n).map(|i| beta * q[i] + (1.0 - beta) * c[i]).collect();

    // 2. Compute PageRank
    let ranks = pagerank(graph, Some(&v));

    // 3. Gather reference counts per symbol name
    let mut ref_counts: HashMap<String, usize> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT name, count(*) FROM refs GROUP BY name")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
        })?;
        for r in rows {
            let (name, count) = r?;
            *ref_counts.entry(name).or_default() += count;
        }
    }

    // Bridge interface and class reference counts (e.g. IFoo <-> Foo)
    let ref_counts_snapshot = ref_counts.clone();
    for (name, &count) in &ref_counts_snapshot {
        if name.starts_with('I')
            && name.len() > 1
            && name.chars().nth(1).is_some_and(|c| c.is_uppercase())
        {
            let stripped = &name[1..];
            *ref_counts.entry(stripped.to_string()).or_default() += count;
        } else {
            let iface = format!("I{}", name);
            *ref_counts.entry(iface).or_default() += count;
        }
    }

    // 4. Gather symbols per file
    let mut symbols_by_file: HashMap<String, Vec<(String, String, String, usize)>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT path, name, kind, signature FROM symbols ORDER BY path, line_start")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for r in rows {
            let (path, name, kind, sig) = r?;
            let in_degree = ref_counts.get(&name).copied().unwrap_or(0);
            symbols_by_file
                .entry(path)
                .or_default()
                .push((name, kind, sig, in_degree));
        }
    }

    // 4b. Apply worktree overlay in memory without touching SQLite
    let mut extra_worktree_files = Vec::new();
    if let Some(ws_path) = workspace_path {
        if let Ok(overlay) = scan_worktree_overlay(ws_path) {
            for del in &overlay.deleted {
                symbols_by_file.remove(del);
            }
            for (rel_path, syms) in overlay.modified_or_added {
                let mut mapped_syms = Vec::new();
                for s in syms {
                    let in_degree = ref_counts.get(&s.name).copied().unwrap_or(0);
                    mapped_syms.push((s.name, s.kind, s.signature, in_degree));
                }
                symbols_by_file.insert(rel_path.clone(), mapped_syms);
                if !graph.file_indices.contains_key(&rel_path) {
                    extra_worktree_files.push(rel_path);
                }
            }
        }
    }

    // 5. Rank files by PageRank
    let mut file_order: Vec<usize> = (0..n).collect();
    file_order.sort_by(|&a, &b| {
        ranks[b]
            .partial_cmp(&ranks[a])
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // 6. Build file blocks in rank order and fill budget
    let mut out = String::new();
    let mut used_tokens = 0usize;
    let mut files_included = 0usize;
    let mut raw_tokens = 0usize;

    let mut ordered_paths: Vec<&str> =
        Vec::with_capacity(extra_worktree_files.len() + file_order.len());
    for p in &extra_worktree_files {
        ordered_paths.push(p.as_str());
    }
    for &idx in &file_order {
        ordered_paths.push(&graph.files[idx]);
    }

    for path in ordered_paths {
        if path.contains("/fixtures/") || path.contains("/tests/") || path.starts_with("tests/") {
            continue;
        }

        if let Some(sc) = scope {
            if !crate::subproject::matches_scope(path, sc, Some(&resolved_prefix)) {
                continue;
            }
        }

        let syms = symbols_by_file.remove(path).unwrap_or_default();
        if syms.is_empty() {
            continue;
        }

        // Separate type declarations (class, interface, struct, enum) from members
        let mut types = Vec::new();
        let mut members = Vec::new();
        for s in syms {
            match s.1.as_str() {
                "class" | "interface" | "struct" | "enum" | "trait" => types.push(s),
                _ => members.push(s),
            }
        }

        // Sort types and members by in_degree descending
        types.sort_by_key(|t| std::cmp::Reverse(t.3));
        members.sort_by_key(|m| std::cmp::Reverse(m.3));

        let mut file_contracts: HashMap<String, String> = HashMap::new();
        if contracts {
            let full_p = if let Some(ws) = workspace_path {
                let p = ws.join(path);
                if p.exists() {
                    p
                } else if let Some(r) = root {
                    r.join(path)
                } else {
                    PathBuf::from(path)
                }
            } else if let Some(r) = root {
                r.join(path)
            } else {
                PathBuf::from(path)
            };
            if let Ok(c_list) = crate::contracts::extract_contracts_file(&full_p) {
                for c in c_list {
                    file_contracts.insert(c.function_name, c.summary_annotation);
                }
            }
        }

        let mut block_text = format!("{path}:\n");

        // Take up to 1 primary type and up to 1 top member (max 2 symbols for top files, 1 for breadth)
        let max_syms: usize = if files_included < 15 { 2 } else { 1 };
        let mut chosen = Vec::new();
        chosen.extend(types.into_iter().take(1));
        let remaining = max_syms.saturating_sub(chosen.len());
        chosen.extend(members.into_iter().take(remaining));

        for (_name, kind, sig, _in_deg) in &chosen {
            let display_sig = if !sig.is_empty() {
                sig.lines().next().unwrap_or(sig).trim()
            } else {
                ""
            };
            if !display_sig.is_empty() {
                block_text.push_str(&format!("  {display_sig}\n"));
            } else {
                block_text.push_str(&format!("  {kind} {_name}\n"));
            }
            if contracts {
                if let Some(ann) = file_contracts.get(_name) {
                    block_text.push_str(&format!("    {ann}\n"));
                }
            }
        }

        let mut block_tokens = tokens::count(&block_text);
        raw_tokens += block_tokens;
        if used_tokens + block_tokens > budget {
            if chosen.len() > 1 {
                let mut compact_block = format!("{path}:\n");
                let (_name, kind, sig, _) = &chosen[0];
                let display_sig = if !sig.is_empty() {
                    sig.lines().next().unwrap_or(sig).trim()
                } else {
                    ""
                };
                if !display_sig.is_empty() {
                    compact_block.push_str(&format!("  {display_sig}\n"));
                } else {
                    compact_block.push_str(&format!("  {kind} {_name}\n"));
                }
                if contracts {
                    if let Some(ann) = file_contracts.get(_name) {
                        compact_block.push_str(&format!("    {ann}\n"));
                    }
                }
                let compact_tokens = tokens::count(&compact_block);
                if used_tokens + compact_tokens <= budget {
                    block_text = compact_block;
                    block_tokens = compact_tokens;
                } else {
                    continue;
                }
            } else {
                continue;
            }
        }

        out.push_str(&block_text);
        used_tokens += block_tokens;
        files_included += 1;
    }

    let total_tokens = tokens::count(&out);
    let elapsed = started.elapsed().as_millis() as u64;

    Ok(RepoMap {
        text: out,
        tokens: total_tokens,
        raw_tokens: raw_tokens.max(total_tokens),
        files_included,
        elapsed_ms: elapsed,
    })
}
