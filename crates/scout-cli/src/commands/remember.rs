//! `remember` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Remember {
        content,
        key,
        kind,
        importance,
        scope,
        tags,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let mem_store = if scope == "global" {
        scout_memory::MemoryStore::open_global()?
    } else {
        scout_memory::MemoryStore::open_workspace(&root)?
    };

    let mem = mem_store.remember(scout_memory::RememberOptions {
        scope,
        kind,
        key,
        content,
        tags,
        importance,
    })?;

    if cli.json {
        println!("{}", json_out(&mem)?);
    } else {
        println!(
            "Stored memory '{}' (id: {}, access_count: {})",
            mem.key, mem.id, mem.access_count
        );
    }
    Ok(ExitCode::SUCCESS)
}
