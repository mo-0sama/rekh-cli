//! `memory` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Memory { action } = cmd else {
        unreachable!("dispatched by variant");
    };
    match action {
        MemoryAction::Consolidate => {
            let mem_store = scout_memory::MemoryStore::open_workspace(&root)?;
            let rep = mem_store.consolidate()?;
            if cli.json {
                println!("{}", json_out(&rep)?);
            } else {
                println!(
                    "Consolidation complete: {} episodic entries merged, {} pruned.",
                    rep.consolidated, rep.pruned
                );
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
