//! `changes` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Changes { since, budget } = cmd else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "changes", config, 1500);
    let store = Store::open(&root).ok();
    let res = scout_read::changes::changes(
        &root,
        store.as_ref(),
        &scout_read::changes::ChangesOptions {
            rev: since.as_deref(),
            budget,
        },
    )?;
    if cli.json {
        println!("{}", json_out(&res)?);
    } else {
        println!("{}", res.text);
        let alerts = scout_data::hotspot::working_tree_coupling_alerts(&root).unwrap_or_default();
        for a in alerts.iter().take(5) {
            println!(
                        "- Co-change: `{}` usually changes with `{}` ({:.0}% over {} commits) - not modified",
                        a.edited_file,
                        a.missing_coupled_file,
                        a.confidence * 100.0,
                        a.co_commits
                    );
        }
    }
    Ok(ExitCode::SUCCESS)
}
