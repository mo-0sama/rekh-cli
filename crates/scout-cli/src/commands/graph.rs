//! `graph` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Graph { action } = cmd else {
        unreachable!("dispatched by variant");
    };
    let store = Store::open(&root)?;
    let scc_report = scout_code::analyze_scc(store.conn())?;
    match action {
        GraphAction::Scc => {
            if cli.json {
                println!("{}", json_out(&scc_report)?);
            } else {
                println!(
                    "### Strongly Connected Components ({} components across {} files)",
                    scc_report.total_sccs, scc_report.total_nodes
                );
                println!(
                    "- Circular dependency cycles detected: {}",
                    scc_report.cycles.len()
                );
            }
        }
        GraphAction::Cycles => {
            if cli.json {
                println!("{}", json_out(&scc_report.cycles)?);
            } else {
                println!(
                    "### Circular Dependency Cycles ({} detected)",
                    scc_report.cycles.len()
                );
                for (i, c) in scc_report.cycles.iter().enumerate() {
                    println!(
                        "{}. Cycle between {} files: {}",
                        i + 1,
                        c.len(),
                        c.join(" <-> ")
                    );
                }
                if !scc_report.topological_order.is_empty() {
                    println!("\n### Suggested Topological Compilation Order:");
                    for (i, layer) in scc_report.topological_order.iter().take(10).enumerate() {
                        println!("  Layer {}: {}", i + 1, layer.join(", "));
                    }
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
