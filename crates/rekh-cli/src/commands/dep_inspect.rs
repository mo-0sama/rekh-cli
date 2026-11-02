//! `dep-inspect` subcommand: locked third-party dependency inspector (local caches only).

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::DepInspect {
        spec,
        ecosystem,
        budget,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "dep-inspect", config, 500);
    let (package, symbol) = match spec.split_once("::") {
        Some((p, s)) if !s.is_empty() => (p, Some(s)),
        _ => (spec.trim_end_matches("::"), None),
    };
    let eco = ecosystem
        .as_deref()
        .map(|e| {
            scout_code::dep_inspect::Ecosystem::parse(e)
                .ok_or_else(|| anyhow!("unknown ecosystem `{e}` (cargo, npm, python, nuget)"))
        })
        .transpose()?;
    let store = Store::open(&root)?;
    let env = scout_code::dep_inspect::DepEnv::from_env();
    let res = scout_code::dep_inspect::dep_inspect(&root, &env, &store, eco, package, symbol)?;
    if cli.json {
        let mut shown = res.clone();
        shown.skeleton = scout_code::dep_inspect::render_dep_inspect(&res, budget);
        println!("{}", json_out(&shown)?);
    } else {
        print!(
            "{}",
            scout_code::dep_inspect::render_dep_inspect(&res, budget)
        );
    }
    Ok(ExitCode::SUCCESS)
}
