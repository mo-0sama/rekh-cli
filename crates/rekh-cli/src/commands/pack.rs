//! `pack` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Pack {
        file,
        budget,
        redact_secrets,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "pack", config, 1000);
    let mut text = read_input(file)?;
    if redact_secrets {
        text = scout_pack::redact_secrets(&text);
    }
    let c = match scout_data::process(
        &text,
        &scout_data::Options {
            budget,
            redact: false,
            ..Default::default()
        },
    ) {
        Ok(d) => scout_pack::compress::Compressed {
            text: d.text,
            raw_tokens: d.raw_tokens,
            tokens: d.tokens,
        },
        Err(_) => scout_pack::compress::compress(&text, budget),
    };
    if cli.json {
        println!(
            "{}",
            serde_json::json!({ "text": c.text, "raw_tokens": c.raw_tokens, "tokens": c.tokens })
        );
    } else {
        println!("{}", c.text);
    }
    Ok(ExitCode::SUCCESS)
}
