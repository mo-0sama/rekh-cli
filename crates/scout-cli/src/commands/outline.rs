//! `outline` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Outline {
        path,
        budget,
        session,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let session_id = session.or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok());
    let budget = scout_core::config::resolve_budget(Some(budget), "outline", config, 1500);
    let store = Store::open(&root).ok();
    let res = scout_code::outline_target(&path, &root, store.as_ref(), budget)?;

    if let (Some(sid), Some(s)) = (session_id, store.as_ref()) {
        let current_turn = s.advance_session_turn(&sid)?;
        let path_str = path.to_string_lossy().to_string();
        let content_hash = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(res.text().as_bytes()));
        let blob_handle = s.put("outline", &path_str, res.text().as_bytes())?;
        if let Some(prev) = s.check_or_record_session_read(
            &sid,
            &path_str,
            &content_hash,
            &blob_handle,
            current_turn,
        )? {
            let msg = format!("unchanged since turn {} [{}]", prev.turn, prev.handle);
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "target": path_str,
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
        match res {
            scout_code::OutlineResult::File(f) => {
                println!("{}", json_out(&f)?);
            }
            scout_code::OutlineResult::Directory(d) => {
                println!("{}", json_out(&d)?);
            }
        }
    } else {
        println!("{}", res.text());
    }
    Ok(ExitCode::SUCCESS)
}
