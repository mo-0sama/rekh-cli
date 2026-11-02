//! `expand` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Expand {
        handle,
        lines,
        grep,
        session,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let session_id = session.or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok());
    let store = Store::open(&root).ok();
    if let Some(ref s) = store {
        let _ = s.record_handle_expand(&handle);
    }
    let service = scout_daemon::get_service(&root);
    let expanded = service.expand(&handle, lines.as_deref(), grep.as_deref())?;

    if let (Some(sid), Some(s)) = (session_id, store.as_ref()) {
        let current_turn = s.advance_session_turn(&sid)?;
        let content_hash = format!(
            "{:016x}",
            xxhash_rust::xxh3::xxh3_64(expanded.text.as_bytes())
        );
        let blob_handle = s.put("expand", &handle, expanded.text.as_bytes())?;
        if let Some(prev) = s.check_or_record_session_read(
            &sid,
            &handle,
            &content_hash,
            &blob_handle,
            current_turn,
        )? {
            let msg = format!("unchanged since turn {} [{}]", prev.turn, prev.handle);
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "target": handle,
                        "status": "unchanged",
                        "since_turn": prev.turn,
                        "handle": prev.handle,
                        "message": msg,
                    })
                );
            } else {
                println!("{msg}");
            }
            return Ok(ExitCode::SUCCESS);
        }
    }

    if cli.json {
        println!("{}", json_out(&expanded)?);
    } else {
        io::stdout().write_all(expanded.text.as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}
