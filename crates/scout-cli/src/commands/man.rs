//! `man` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let cli = &ctx.global;
    let Cmd::Man = cmd else {
        unreachable!("dispatched by variant");
    };
    let cmd = Cli::command();
    if cli.json {
        let mut buf = Vec::new();
        clap_mangen::Man::new(cmd).render(&mut buf)?;
        let text = String::from_utf8_lossy(&buf);
        println!(
            "{}",
            json_out(&serde_json::json!({
                "man": text,
            }))?
        );
    } else {
        clap_mangen::Man::new(cmd).render(&mut io::stdout())?;
    }
    Ok(ExitCode::SUCCESS)
}
