//! `projects` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Projects = cmd else {
        unreachable!("dispatched by variant");
    };
    let subprojects = scout_code::detect_subprojects(&root);
    if cli.json {
        println!("{}", json_out(&subprojects)?);
    } else {
        println!("Detected {} sub-projects:", subprojects.len());
        for sp in subprojects {
            println!(
                "- {} [{}] ({}) -> {}",
                sp.name, sp.project_type, sp.path, sp.manifest
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
