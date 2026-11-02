//! `api` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Api { name, lang, budget } = cmd else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "api", config, 1500);
    let opts = scout_read::api::ApiLookupOptions {
        lang: lang.as_deref(),
        budget,
    };
    let res = scout_read::api::lookup_api(&root, &name, &opts)?;
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&res)?);
    } else {
        println!("{}", res.render(budget));
    }
    Ok(ExitCode::SUCCESS)
}
