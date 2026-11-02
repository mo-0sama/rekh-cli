//! `index` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Index = cmd else {
        unreachable!("dispatched by variant");
    };
    let service = scout_daemon::get_service(&root);
    let stats = service.refresh()?;
    if cli.json {
        println!("{}", json_out(&stats)?);
    } else {
        println!(
            "Indexed files in {}ms (+{}, ~{}, -{})",
            stats.ms, stats.added, stats.changed, stats.removed
        );
    }
    Ok(ExitCode::SUCCESS)
}
