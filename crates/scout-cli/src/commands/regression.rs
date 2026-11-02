//! `regression` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Regression { trace } = cmd else {
        unreachable!("dispatched by variant");
    };
    let store = Store::open(&root)?;
    let failure_locations = if let Some(tr) = trace {
        let content = std::fs::read_to_string(tr)?;
        let parsed = scout_shell::parsers::parse("failure", &content);
        parsed
            .diagnostics
            .into_iter()
            .filter_map(|d| d.file.map(|f| (f, d.line)))
            .collect()
    } else {
        Vec::new()
    };
    let report = scout_shell::correlate_regression(&root, Some(store.conn()), &failure_locations)?;
    if cli.json {
        println!("{}", json_out(&report)?);
    } else {
        print!("{}", scout_shell::format_regression_markdown(&report));
    }
    Ok(ExitCode::SUCCESS)
}
