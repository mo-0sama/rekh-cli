//! `history` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::History {
        target,
        max_commits,
        budget,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "history", config, 1000);
    let store = Store::open(&root).ok();
    let conn = store.as_ref().map(|s| s.conn());
    let report = scout_code::symbol_history(&root, conn, &target, max_commits)?;
    if cli.json {
        println!("{}", json_out(&report)?);
    } else {
        let brief = scout_brief::format_history_brief(&report, budget);
        print!("{}", render_brief(&brief, cli.format));
    }
    Ok(ExitCode::SUCCESS)
}
