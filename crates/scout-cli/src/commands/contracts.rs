//! `contracts` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Contracts { target } = cmd else {
        unreachable!("dispatched by variant");
    };
    let full_path = root.join(&target);
    let contracts = if full_path.is_file() {
        scout_code::extract_contracts_file(&full_path)?
    } else {
        Vec::new()
    };
    if cli.json {
        println!("{}", json_out(&contracts)?);
    } else {
        println!("### Symbolic Contracts for `{target}`\n");
        for c in &contracts {
            println!(
                "- `{}` (lines {}-{}):\n  `{}`",
                c.function_name, c.line_start, c.line_end, c.summary_annotation
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
