//! `map --clusters` subcommand: Louvain architectural cluster map.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Map {
        budget,
        min_confidence,
        ..
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    if !(0.0..=1.0).contains(&min_confidence) {
        bail!("--min-confidence must be between 0.0 and 1.0");
    }
    let budget = scout_core::resolve_budget(budget, "map", config, 2000);
    scout_daemon::get_service(&root).refresh()?;
    let store = Store::open(&root)?;
    let report =
        scout_code::cluster_map::build_cluster_map(store.conn(), &root, min_confidence, budget)?;
    if cli.json {
        println!(
            "{}",
            json_fit(report.clusters.len(), budget, |k| serde_json::json!({
                "min_confidence": report.min_confidence,
                "modularity": report.modularity,
                "edges_total": report.edges_total,
                "edges_kept": report.edges_kept,
                "tier_counts": report.tier_counts,
                "clusters_total": report.clusters.len(),
                "clusters": &report.clusters[..k],
            }))?
        );
    } else {
        print!("{}", report.text);
    }
    Ok(ExitCode::SUCCESS)
}
