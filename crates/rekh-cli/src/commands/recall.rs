//! `recall` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Recall {
        query,
        limit,
        budget,
        scope,
        kind,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "recall", config, 500);
    let mem_store = if scope.as_deref() == Some("global") {
        scout_memory::MemoryStore::open_global()?
    } else {
        scout_memory::MemoryStore::open_workspace(&root)?
    };

    let memories = mem_store.recall(scout_memory::RecallOptions {
        query,
        scope,
        kind,
        limit,
        budget,
    })?;

    if cli.json {
        println!("{}", json_out(&memories)?);
    } else {
        println!("Recalled {} memories:", memories.len());
        for mem in &memories {
            let score = mem
                .score
                .map(|s| format!("score: {:.2}, ", s))
                .unwrap_or_default();
            println!(
                "- [{}] {} ({}{}accesses): {}",
                mem.kind, mem.key, score, mem.access_count, mem.content
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
