//! `gain` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Gain { session, since } = cmd else {
        unreachable!("dispatched by variant");
    };
    let session_id = session.or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok());
    let store = Store::open(&root)?;
    let rows = store.query_telemetry(session_id.as_deref(), since)?;
    if rows.is_empty() {
        println!("No telemetry recorded in the last {since} days. Run scout commands first.");
        return Ok(ExitCode::SUCCESS);
    }
    let mut lines = vec![format!("# Scout token savings (last {since} days)\n")];
    lines.push(format!(
        "{:<12} {:>6} {:>10} {:>10} {:>8}",
        "command", "calls", "raw_tok", "out_tok", "saved%"
    ));
    lines.push("-".repeat(52));
    let mut total_raw = 0usize;
    let mut total_out = 0usize;
    for r in &rows {
        let pct = if r.total_raw_tokens > 0 {
            100.0 - (r.total_out_tokens as f64 / r.total_raw_tokens as f64 * 100.0)
        } else {
            0.0
        };
        lines.push(format!(
            "{:<12} {:>6} {:>10} {:>10} {:>7.1}%",
            r.cmd, r.invocations, r.total_raw_tokens, r.total_out_tokens, pct
        ));
        total_raw += r.total_raw_tokens;
        total_out += r.total_out_tokens;
    }
    lines.push("-".repeat(52));
    let total_pct = if total_raw > 0 {
        100.0 - (total_out as f64 / total_raw as f64 * 100.0)
    } else {
        0.0
    };
    lines.push(format!(
        "{:<12} {:>6} {:>10} {:>10} {:>7.1}%",
        "TOTAL",
        rows.iter().map(|r| r.invocations).sum::<usize>(),
        total_raw,
        total_out,
        total_pct
    ));

    // Expand rate from handle_telemetry
    let expand_rate = store.get_overall_expand_rate().unwrap_or(0.0);
    lines.push(format!("\nExpand rate: {:.1}%", expand_rate));

    // Top 5 re-read files from session_reads
    let top_rereads = store
        .top_re_read_files(session_id.as_deref(), 5)
        .unwrap_or_default();
    if !top_rereads.is_empty() {
        lines.push("\nTop re-read files:".to_string());
        for (target, count) in &top_rereads {
            lines.push(format!("  {} ({} reads)", target, count));
        }
    }

    let report = lines.join("\n");
    if cli.json {
        println!(
            "{}",
            serde_json::json!({
                "rows": rows.iter().map(|r| serde_json::json!({
                    "cmd": r.cmd,
                    "invocations": r.invocations,
                    "raw_tokens": r.total_raw_tokens,
                    "out_tokens": r.total_out_tokens,
                })).collect::<Vec<_>>(),
                "expand_rate": expand_rate,
                "top_rereads": top_rereads.iter().map(|(t, c)| serde_json::json!({ "target": t, "count": c })).collect::<Vec<_>>(),
                "report": report
            })
        );
    } else {
        println!("{report}");
    }
    Ok(ExitCode::SUCCESS)
}
