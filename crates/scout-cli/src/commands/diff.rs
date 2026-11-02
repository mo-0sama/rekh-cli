//! `diff` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Diff { rev, budget } = cmd else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "diff", config, 1200);
    let store = Store::open(&root).ok();
    let conn = store.as_ref().map(|s| s.conn());
    let summary = scout_code::compute_symbol_diff(&root, rev.as_deref(), conn)?;
    if cli.json {
        println!("{}", json_out(&summary)?);
    } else {
        let brief = scout_brief::format_diff_brief(&summary, budget);
        print!("{}", render_brief(&brief, cli.format));
    }
    Ok(ExitCode::SUCCESS)
}
