//! `hook` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let Cmd::Hook { action } = cmd else {
        unreachable!("dispatched by variant");
    };
    match action {
        HookAction::Install {
            print,
            settings,
            budget,
            auto_allow,
            ..
        } => {
            let settings_path = settings.unwrap_or_else(|| hook::get_default_settings_path(&root));
            hook::install_hook(&settings_path, print, budget, auto_allow)?;
            Ok(ExitCode::SUCCESS)
        }
        HookAction::Uninstall { settings, .. } => {
            let settings_path = settings.unwrap_or_else(|| hook::get_default_settings_path(&root));
            hook::uninstall_hook(&settings_path)?;
            Ok(ExitCode::SUCCESS)
        }
        HookAction::Rewrite { budget, auto_allow } => {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            // No output means "no opinion": Claude Code's normal permission flow decides.
            if let Some(output) = hook::handle_rewrite(&input, budget, auto_allow)? {
                println!("{output}");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
