//! Billing-aware prefix-cache locking.
//!
//! Provider prompt caches bill a byte-identical prefix at roughly `0.10x` of fresh input.
//! Keeping the previous turn's prefix frozen and appending only a delta ledger after
//! [`CACHE_BOUNDARY_MARKER`] is therefore cheaper than re-packing, until either the
//! cumulative delta outgrows the saving or too many prefix symbols have drifted.
//! Anchors persist in the `prefix_cache_anchors` table (migration v6). Zero LLM calls;
//! token counts come from `scout_pack::tokens`.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CACHE_BOUNDARY_MARKER: &str = "\n<!-- SCOUT_CACHE_BOUNDARY -->\n";
pub const DEFAULT_CACHE_HIT_DISCOUNT: f64 = 0.10;
/// Maximum cumulative-delta / prefix token ratio before the prefix is rebuilt.
pub const MAX_DELTA_TO_PREFIX_RATIO: f64 = 0.45;
/// Maximum share of prefix symbols modified or deleted since the anchor was created.
pub const MAX_SYMBOL_DRIFT_RATIO: f64 = 0.35;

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
        out.push_str(&format!(
            "## Turn {} Delta Ledger (Intent: {})\n",
            self.turn_seq, self.active_intent
        ));
        if !self.ast_diffs_applied.is_empty() {
            out.push_str("- **Modified Symbols:** ");
            out.push_str(&self.ast_diffs_applied.join(", "));
            out.push('\n');
        }
        if !self.diagnostics_fixed.is_empty() {
            out.push_str(&format!(
                "- **Fixed ({}):** {}\n",
                self.diagnostics_fixed.len(),
                self.diagnostics_fixed.join("; ")
            ));
        }
        if !self.diagnostics_new.is_empty() {
            out.push_str(&format!(
                "- **New Errors ({}):**\n",
                self.diagnostics_new.len()
            ));
            for err in &self.diagnostics_new {
                out.push_str(&format!("  - {err}\n"));
            }
        }
        if self.diagnostics_unchanged_count > 0 {
            out.push_str(&format!(
                "- **Unchanged Diagnostics:** {} (elided to preserve prefix cache)\n",
                self.diagnostics_unchanged_count
            ));
        }
        if !self.next_verification_targets.is_empty() {
            out.push_str(&format!(
                "- **Next Focus:** {}\n",
                self.next_verification_targets.join(", ")
            ));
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

/// A frozen prefix as stored in `prefix_cache_anchors`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixAnchor {
    pub session_id: String,
    pub prefix_blake3_hash: String,
    pub prefix_markdown: String,
    pub prefix_tokens: usize,
    /// Delta tokens already appended after the prefix on earlier turns.
    pub cumulative_delta_tokens: usize,
    pub turn_created: usize,
    pub last_hit_turn: usize,
}

/// Pure decision. `prior_delta_tokens` is the delta already appended to `cached_prefix`
/// on earlier turns; since a locked prefix is re-sent with every turn's delta, the
/// cumulative total (not only this turn's delta) is what competes with a rebuild.
///
/// - locked  = 0.10 * |P| + (prior + current delta)
/// - rebuild = |P*| + current delta
///
/// Lock only when locked < rebuild, cumulative-delta/|P| <= 0.45 and drift <= 0.35.
pub fn assemble_cache_locked_brief(
    cached_prefix: Option<(&str, usize)>,
    prior_delta_tokens: usize,
    fresh_static_prefix: &str,
    fresh_static_tokens: usize,
    delta_ledger_md: &str,
    delta_tokens: usize,
    symbol_drift_ratio: f64,
) -> PrefixCacheDecision {
    let rebuild_cost = (fresh_static_tokens + delta_tokens) as f64;

    if let Some((locked_md, locked_tokens)) = cached_prefix {
        let cumulative = prior_delta_tokens + delta_tokens;
        let locked_cost = locked_tokens as f64 * DEFAULT_CACHE_HIT_DISCOUNT + cumulative as f64;
        let delta_ratio = cumulative as f64 / locked_tokens.max(1) as f64;

        if locked_cost < rebuild_cost
            && delta_ratio <= MAX_DELTA_TO_PREFIX_RATIO
            && symbol_drift_ratio <= MAX_SYMBOL_DRIFT_RATIO
        {
            let savings = if rebuild_cost > 0.0 {
                (rebuild_cost - locked_cost) / rebuild_cost * 100.0
            } else {
                0.0
            };
            return PrefixCacheDecision {
                used_locked_prefix: true,
                prefix_tokens: locked_tokens,
                delta_tokens,
                raw_total_tokens: locked_tokens + delta_tokens,
                effective_billed_tokens: locked_cost,
                estimated_savings_pct: savings.max(0.0),
                final_markdown: join(locked_md, delta_ledger_md),
            };
        }
    }

    PrefixCacheDecision {
        used_locked_prefix: false,
        prefix_tokens: fresh_static_tokens,
        delta_tokens,
        raw_total_tokens: fresh_static_tokens + delta_tokens,
        effective_billed_tokens: rebuild_cost,
        estimated_savings_pct: 0.0,
        final_markdown: join(fresh_static_prefix, delta_ledger_md),
    }
}

fn join(prefix: &str, delta: &str) -> String {
    let mut s = String::with_capacity(prefix.len() + CACHE_BOUNDARY_MARKER.len() + delta.len());
    s.push_str(prefix);
    s.push_str(CACHE_BOUNDARY_MARKER);
    s.push_str(delta);
    s
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Loads the session's anchor, if any.
pub fn load_anchor(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<PrefixAnchor>> {
    conn.query_row(
        "SELECT prefix_blake3_hash, prefix_markdown, prefix_tokens, cumulative_delta_tokens,
                turn_created, last_hit_turn
         FROM prefix_cache_anchors WHERE session_id = ?1",
        params![session_id],
        |r| {
            Ok(PrefixAnchor {
                session_id: session_id.to_string(),
                prefix_blake3_hash: r.get(0)?,
                prefix_markdown: r.get(1)?,
                prefix_tokens: r.get::<_, i64>(2)? as usize,
                cumulative_delta_tokens: r.get::<_, i64>(3)? as usize,
                turn_created: r.get::<_, i64>(4)? as usize,
                last_hit_turn: r.get::<_, i64>(5)? as usize,
            })
        },
    )
    .optional()
}

/// Inserts or replaces the session's anchor.
pub fn save_anchor(conn: &Connection, a: &PrefixAnchor) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO prefix_cache_anchors
            (session_id, prefix_blake3_hash, prefix_markdown, prefix_tokens,
             cumulative_delta_tokens, turn_created, last_hit_turn, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            a.session_id,
            a.prefix_blake3_hash,
            a.prefix_markdown,
            a.prefix_tokens as i64,
            a.cumulative_delta_tokens as i64,
            a.turn_created as i64,
            a.last_hit_turn as i64,
            now_ms()
        ],
    )?;
    Ok(())
}

/// Store-backed turn assembly: counts tokens with the shared counter, decides lock vs
/// rebuild against the persisted anchor, and updates the anchor accordingly.
pub fn assemble_for_session(
    conn: &Connection,
    session_id: &str,
    turn: usize,
    fresh_static_prefix: &str,
    ledger: &AnchoredTurnLedger,
    symbol_drift_ratio: f64,
) -> rusqlite::Result<PrefixCacheDecision> {
    let delta_md = ledger.render_compact_markdown();
    let delta_tokens = scout_pack::tokens::count(&delta_md);
    let fresh_tokens = scout_pack::tokens::count(fresh_static_prefix);
    let anchor = load_anchor(conn, session_id)?;

    let decision = assemble_cache_locked_brief(
        anchor
            .as_ref()
            .map(|a| (a.prefix_markdown.as_str(), a.prefix_tokens)),
        anchor.as_ref().map_or(0, |a| a.cumulative_delta_tokens),
        fresh_static_prefix,
        fresh_tokens,
        &delta_md,
        delta_tokens,
        symbol_drift_ratio,
    );

    let next = match anchor {
        Some(mut a) if decision.used_locked_prefix => {
            a.cumulative_delta_tokens += delta_tokens;
            a.last_hit_turn = turn;
            a
        }
        _ => PrefixAnchor {
            session_id: session_id.to_string(),
            prefix_blake3_hash: blake3::hash(fresh_static_prefix.as_bytes())
                .to_hex()
                .to_string(),
            prefix_markdown: fresh_static_prefix.to_string(),
            prefix_tokens: fresh_tokens,
            cumulative_delta_tokens: 0,
            turn_created: turn,
            last_hit_turn: turn,
        },
    };
    save_anchor(conn, &next)?;
    Ok(decision)
}

/// Identifier-like words of `text` (alphanumerics and `_`, length >= 3).
fn identifier_set(text: &str) -> std::collections::BTreeSet<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.len() >= 3)
        .collect()
}

/// Share of the prefix's symbols that were modified or deleted since the work began, computed
/// from the index and the uncommitted symbol diff. The prefix's symbols are the indexed
/// symbol names that occur as words in `prefix_md`; a symbol drifted when the diff against
/// `HEAD` lists it as modified or removed. No prefix symbols means no drift (0.0). When the
/// diff cannot be computed (not a git checkout) drift is unknowable and 1.0 is returned, which
/// forces a rebuild rather than serving a possibly stale prefix.
pub fn symbol_drift_ratio(conn: &Connection, root: &std::path::Path, prefix_md: &str) -> f64 {
    let words = identifier_set(prefix_md);
    let Ok(mut stmt) = conn.prepare("SELECT DISTINCT name FROM symbols") else {
        return 1.0;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
        return 1.0;
    };
    let in_prefix: std::collections::BTreeSet<String> = rows
        .flatten()
        .filter(|n| words.contains(n.as_str()))
        .collect();
    if in_prefix.is_empty() {
        return 0.0;
    }
    let Ok(diff) = scout_code::compute_symbol_diff(root, None, Some(conn)) else {
        return 1.0;
    };
    let drifted = diff
        .modified
        .iter()
        .chain(diff.removed.iter())
        .map(|i| i.name.as_str())
        .filter(|n| in_prefix.contains(*n))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    drifted as f64 / in_prefix.len() as f64
}

/// Names of symbols changed in the uncommitted diff, `name (path)`, capped at `limit`.
fn changed_symbol_labels(conn: &Connection, root: &std::path::Path, limit: usize) -> Vec<String> {
    scout_code::compute_symbol_diff(root, None, Some(conn)).map_or_else(
        |_| Vec::new(),
        |d| {
            d.modified
                .iter()
                .chain(d.added.iter())
                .chain(d.removed.iter())
                .take(limit)
                .map(|i| format!("{} ({})", i.name, i.path))
                .collect()
        },
    )
}

/// Outcome of [`assemble_session_brief`].
#[derive(Debug, Clone, Serialize)]
pub struct SessionBrief {
    pub decision: PrefixCacheDecision,
    pub symbol_drift_ratio: f64,
    pub turn: usize,
    /// Final text: brief plus a one-line billed-token receipt, within the budget.
    pub text: String,
}

/// Per-turn inputs of [`assemble_session_brief`].
#[derive(Debug, Clone)]
pub struct SessionTurn<'a> {
    pub session_id: &'a str,
    pub turn: usize,
    pub task: &'a str,
    pub diagnostics_new: Vec<String>,
    pub budget: usize,
}

/// Cache-locked brief for a session: builds the turn's delta ledger from the uncommitted
/// symbol diff and `diagnostics_new`, scores the anchor's drift from the index, and returns the
/// locked prefix plus delta when that is cheaper, or the fresh prefix otherwise. The whole
/// result, receipt included, stays within `budget` tokens: a locked prefix that no longer fits
/// is rebuilt, and a fresh prefix is trimmed with `scout_pack::budget::fit_lines`.
pub fn assemble_session_brief(
    conn: &Connection,
    root: &std::path::Path,
    input: SessionTurn<'_>,
    fresh_static_prefix: &str,
) -> rusqlite::Result<SessionBrief> {
    let SessionTurn {
        session_id,
        turn,
        task,
        diagnostics_new,
        budget,
    } = input;
    let anchor = load_anchor(conn, session_id)?;
    let drift = anchor
        .as_ref()
        .map_or(0.0, |a| symbol_drift_ratio(conn, root, &a.prefix_markdown));
    let changed = changed_symbol_labels(conn, root, 12);
    let next: Vec<String> = changed.iter().take(3).cloned().collect();
    let ledger = AnchoredTurnLedger {
        turn_seq: turn,
        active_intent: task.chars().take(80).collect(),
        ast_diffs_applied: changed,
        diagnostics_new,
        diagnostics_fixed: Vec::new(),
        diagnostics_unchanged_count: 0,
        next_verification_targets: next,
    };
    let delta_md = ledger.render_compact_markdown();
    let delta_tokens = scout_pack::tokens::count(&delta_md);
    let marker_tokens = scout_pack::tokens::count(CACHE_BOUNDARY_MARKER);
    let receipt_reserve = 48;
    let prefix_budget = budget.saturating_sub(delta_tokens + marker_tokens + receipt_reserve);

    let lines: Vec<String> = fresh_static_prefix.lines().map(str::to_string).collect();
    let fresh_prefix = if scout_pack::tokens::count(fresh_static_prefix) > prefix_budget {
        scout_pack::budget::fit_lines(&lines, prefix_budget)
    } else {
        fresh_static_prefix.to_string()
    };
    let fresh_tokens = scout_pack::tokens::count(&fresh_prefix);

    let usable = anchor.as_ref().filter(|a| a.prefix_tokens <= prefix_budget);
    let decision = assemble_cache_locked_brief(
        usable.map(|a| (a.prefix_markdown.as_str(), a.prefix_tokens)),
        usable.map_or(0, |a| a.cumulative_delta_tokens),
        &fresh_prefix,
        fresh_tokens,
        &delta_md,
        delta_tokens,
        drift,
    );

    let next_anchor = match anchor {
        Some(mut a) if decision.used_locked_prefix => {
            a.cumulative_delta_tokens += delta_tokens;
            a.last_hit_turn = turn;
            a
        }
        _ => PrefixAnchor {
            session_id: session_id.to_string(),
            prefix_blake3_hash: blake3::hash(fresh_prefix.as_bytes()).to_hex().to_string(),
            prefix_markdown: fresh_prefix.clone(),
            prefix_tokens: fresh_tokens,
            cumulative_delta_tokens: 0,
            turn_created: turn,
            last_hit_turn: turn,
        },
    };
    save_anchor(conn, &next_anchor)?;

    let receipt = format!(
        "<!-- cache-lock: {} prefix {} tok, delta {} tok, billed-equivalent {:.0} tok vs {} raw, saves {:.0}%, drift {:.2} -->\n",
        if decision.used_locked_prefix { "locked" } else { "rebuilt" },
        decision.prefix_tokens,
        decision.delta_tokens,
        decision.effective_billed_tokens,
        decision.raw_total_tokens,
        decision.estimated_savings_pct,
        drift
    );
    let mut text = format!("{}\n{receipt}", decision.final_markdown.trim_end());
    if scout_pack::tokens::count(&text) > budget {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        text = scout_pack::budget::fit_lines(&lines, budget);
    }
    Ok(SessionBrief {
        decision,
        symbol_drift_ratio: drift,
        turn,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger(turn: usize, n: usize) -> AnchoredTurnLedger {
        AnchoredTurnLedger {
            turn_seq: turn,
            active_intent: "fix".into(),
            ast_diffs_applied: (0..n).map(|i| format!("sym_{i}")).collect(),
            diagnostics_new: vec![],
            diagnostics_fixed: vec!["E0425 at src/lib.rs:14".into()],
            diagnostics_unchanged_count: 3,
            next_verification_targets: vec![],
        }
    }

    #[test]
    fn test_prefix_cache_lock_saves_billed_tokens_on_small_delta() {
        let d = assemble_cache_locked_brief(
            Some(("# Canonical Repo Map\n", 1000)),
            0,
            "# New Repo Map\n",
            1000,
            "## Turn 2 Delta\n",
            120,
            0.05,
        );
        assert!(d.used_locked_prefix);
        assert!((d.effective_billed_tokens - 220.0).abs() < 1e-4);
        assert!(d.estimated_savings_pct > 80.0);
        assert!(d.final_markdown.starts_with("# Canonical Repo Map"));
        assert!(d.final_markdown.contains(CACHE_BOUNDARY_MARKER));
    }

    #[test]
    fn test_prefix_cache_evicts_when_drift_exceeds_threshold() {
        let d = assemble_cache_locked_brief(
            Some(("# Old\n", 1000)),
            0,
            "# Rebuilt\n",
            950,
            "## Turn 9\n",
            600,
            0.50,
        );
        assert!(!d.used_locked_prefix);
        assert!(d.final_markdown.starts_with("# Rebuilt"));
    }

    #[test]
    fn test_prefix_cache_evicts_when_cumulative_delta_too_large() {
        // 400 prior + 100 now = 500 > 0.45 * 1000
        let d = assemble_cache_locked_brief(
            Some(("# Old\n", 1000)),
            400,
            "# Rebuilt\n",
            1000,
            "d",
            100,
            0.0,
        );
        assert!(!d.used_locked_prefix);
        // Just under the ratio still locks.
        let d = assemble_cache_locked_brief(
            Some(("# Old\n", 1000)),
            300,
            "# Rebuilt\n",
            1000,
            "d",
            100,
            0.0,
        );
        assert!(d.used_locked_prefix);
        assert!((d.effective_billed_tokens - 500.0).abs() < 1e-4);
    }

    #[test]
    fn test_no_anchor_builds_fresh() {
        let d = assemble_cache_locked_brief(None, 0, "# P\n", 10, "d", 5, 0.0);
        assert!(!d.used_locked_prefix);
        assert!((d.effective_billed_tokens - 15.0).abs() < 1e-9);
    }

    #[test]
    fn test_session_flow_locks_then_rebuilds_on_drift() {
        let conn = Connection::open_in_memory().unwrap();
        scout_store::migrations::apply_migrations(&conn).unwrap();
        let prefix: String = (0..400)
            .map(|i| format!("- src/mod_{i}.rs fn handler_{i}\n"))
            .collect();

        let d1 = assemble_for_session(&conn, "s", 1, &prefix, &ledger(1, 1), 0.0).unwrap();
        assert!(!d1.used_locked_prefix);
        let a1 = load_anchor(&conn, "s").unwrap().unwrap();
        assert_eq!(a1.prefix_markdown, prefix);
        assert_eq!(a1.prefix_blake3_hash.len(), 64);

        // Fresh prefix differs, but the locked bytes must be reused.
        let changed = format!("{prefix}- src/new.rs fn extra\n");
        let d2 = assemble_for_session(&conn, "s", 2, &changed, &ledger(2, 2), 0.05).unwrap();
        assert!(d2.used_locked_prefix);
        assert!(d2.final_markdown.starts_with(&prefix));
        assert!(!d2.final_markdown.contains("src/new.rs"));
        let a2 = load_anchor(&conn, "s").unwrap().unwrap();
        assert_eq!(a2.last_hit_turn, 2);
        assert_eq!(a2.turn_created, 1);
        assert!(a2.cumulative_delta_tokens > 0);
        assert!(d2.effective_billed_tokens < d1.effective_billed_tokens);

        let d3 = assemble_for_session(&conn, "s", 3, &changed, &ledger(3, 2), 0.6).unwrap();
        assert!(!d3.used_locked_prefix);
        let a3 = load_anchor(&conn, "s").unwrap().unwrap();
        assert_eq!(a3.prefix_markdown, changed);
        assert_eq!(a3.turn_created, 3);
        assert_eq!(a3.cumulative_delta_tokens, 0);
    }

    #[test]
    fn session_brief_locks_on_second_turn_and_respects_budget() {
        let dir = tempfile::tempdir().unwrap();
        let store = scout_store::Store::open(dir.path()).unwrap();
        let prefix = "# Repo Map\n- src/lib.rs: alpha_fn, beta_fn\n".repeat(30);
        let turn = |n, b| SessionTurn {
            session_id: "s1",
            turn: n,
            task: "fix bug",
            diagnostics_new: vec!["E0425 at src/lib.rs:14".into()],
            budget: b,
        };
        let first =
            assemble_session_brief(store.conn(), dir.path(), turn(1, 1500), &prefix).unwrap();
        assert!(!first.decision.used_locked_prefix);
        assert!(scout_pack::tokens::count(&first.text) <= 1500);
        let second =
            assemble_session_brief(store.conn(), dir.path(), turn(2, 1500), &prefix).unwrap();
        assert!(second.decision.used_locked_prefix, "{}", second.text);
        assert!(second.text.contains("cache-lock: locked"));
        assert!(scout_pack::tokens::count(&second.text) <= 1500);
        let tight =
            assemble_session_brief(store.conn(), dir.path(), turn(3, 150), &prefix).unwrap();
        assert!(
            scout_pack::tokens::count(&tight.text) <= 150,
            "{}",
            tight.text
        );
    }

    #[test]
    fn drift_is_zero_without_prefix_symbols_and_full_without_git() {
        let dir = tempfile::tempdir().unwrap();
        let store = scout_store::Store::open(dir.path()).unwrap();
        assert_eq!(
            symbol_drift_ratio(store.conn(), dir.path(), "no symbols here"),
            0.0
        );
        store
            .conn()
            .execute(
                "INSERT INTO symbols (path, name, kind, line_start, line_end, signature, parent)
                 VALUES ('a.rs', 'alpha_fn', 'function', 1, 2, '', NULL)",
                [],
            )
            .unwrap();
        assert_eq!(
            symbol_drift_ratio(store.conn(), dir.path(), "uses alpha_fn"),
            1.0
        );
    }
}
