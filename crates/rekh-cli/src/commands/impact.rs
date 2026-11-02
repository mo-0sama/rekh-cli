//! `impact` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Impact {
        target,
        depth,
        budget,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "impact", config, 1500);
    let store = Store::open(&root)?;
    let report = scout_code::analyze_impact_precise(store.conn(), &root, &target, depth, 0.05)?;
    if cli.json {
        println!("{}", json_out(&report)?);
    } else {
        let md = scout_code::format_impact_markdown(&report);
        let section = scout_core::Section::new(format!("Impact: {}", report.target), false);
        let _brief = assemble(
            &format!("impact {}", report.target),
            vec![section],
            0,
            budget,
            0,
        );
        print!("{md}");
    }
    Ok(ExitCode::SUCCESS)
}
