//! `patch` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Patch { action } = cmd else {
        unreachable!("dispatched by variant");
    };
    match action {
        PatchAction::Apply {
            file,
            diff,
            validate_ast,
            force,
        } => {
            let full_file = root.join(&file);
            let diff_text = std::fs::read_to_string(&diff)?;
            let report =
                scout_code::apply_and_validate_patch(&full_file, &diff_text, validate_ast, force)?;
            if cli.json {
                println!("{}", json_out(&report)?);
            } else if report.validation.valid {
                println!(
                    "Patch successfully verified and applied to `{}`",
                    full_file.display()
                );
            } else {
                eprintln!(
                    "Patch rejected for `{}`: {:?}",
                    full_file.display(),
                    report.validation.error_message
                );
                return Ok(ExitCode::from(1));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
