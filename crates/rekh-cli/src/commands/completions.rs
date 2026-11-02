//! `completions` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let cli = &ctx.global;
    let Cmd::Completions { shell } = cmd else {
        unreachable!("dispatched by variant");
    };
    let mut cmd = Cli::command();
    if cli.json {
        let mut buf = Vec::new();
        clap_complete::generate(shell, &mut cmd, "rekh", &mut buf);
        let text = String::from_utf8_lossy(&buf);
        println!(
            "{}",
            json_out(&serde_json::json!({
                "shell": format!("{:?}", shell).to_lowercase(),
                "completions": text,
            }))?
        );
    } else {
        clap_complete::generate(shell, &mut cmd, "rekh", &mut io::stdout());
    }
    Ok(ExitCode::SUCCESS)
}
