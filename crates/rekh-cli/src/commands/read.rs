//! `read` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Read {
        path,
        budget,
        query,
        force,
        session,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let session_id = session.or_else(|| scout_core::paths::env_var("SCOUT_SESSION").ok());
    let budget = scout_core::resolve_budget(budget, "read", config, 1500);
    let store = Store::open(&root).ok();

    // P1: peek at previous read record BEFORE reading, so we can build a delta if changed.
    let prev_read = session_id
        .as_deref()
        .zip(store.as_ref())
        .and_then(|(sid, s)| {
            let target = path.to_string_lossy().to_string();
            s.get_session_read(sid, &target).ok().flatten()
        });

    let res = scout_read::read_path(
        &path,
        &root,
        store.as_ref(),
        &scout_read::ReadOptions {
            budget,
            query: query.as_deref(),
            force,
        },
    )?;
    if let (Some(ref sid), Some(s)) = (&session_id, store.as_ref()) {
        let turn = s.advance_session_turn(sid)?;
        let target = path.to_string_lossy().to_string();
        // Raw bytes are kept only for code, which the symbol delta needs. Every other kind
        // stores what was shown: an env file's raw content must never sit behind a handle
        // that `unchanged since turn N [h:…]` prints.
        let raw_file = if res.kind == "code" {
            std::fs::read_to_string(root.join(&path)).ok()
        } else {
            None
        };
        let hash = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(res.text.as_bytes()));
        let stored_bytes = raw_file.as_deref().unwrap_or(&res.text).as_bytes();
        // Raw code gets its own kind so a delta is only ever computed against raw code: records
        // from before the delta existed hold outline text under "read".
        let blob_kind = if res.kind == "code" {
            "read-raw"
        } else {
            "read"
        };
        let blob = s.put(blob_kind, &target, stored_bytes)?;
        if let Some(prev) = s.check_or_record_session_read(sid, &target, &hash, &blob, turn)? {
            let msg = format!("unchanged since turn {} [{}]", prev.turn, prev.handle);
            let _ = s.record_telemetry(
                Some(sid),
                "read",
                res.raw_tokens,
                scout_pack::tokens::count(&msg),
            );
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "target": target, "status": "unchanged", "since_turn": prev.turn, "handle": prev.handle, "message": msg })
                );
            } else {
                println!("{msg}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        // P1: file changed — try to emit a symbol-level delta instead of full content.
        if let Some(prev_rec) = prev_read {
            let lang = scout_core::Lang::from_path(&path);
            if lang != scout_core::Lang::Other {
                // Only a raw-code blob is a valid base; older records hold outline text.
                if let Ok(Some((_meta, old_bytes))) = s
                    .get(prev_rec.handle.trim_start_matches("h:"))
                    .map(|o| o.filter(|(m, _)| m.kind == "read-raw"))
                {
                    let old_text = String::from_utf8_lossy(&old_bytes).into_owned();
                    let file_str = path.to_string_lossy();
                    let curr_file_text = raw_file.as_deref().unwrap_or(&res.text);
                    if let Some(delta) = scout_code::diff_content_by_symbols(
                        &old_text,
                        curr_file_text,
                        lang,
                        &file_str,
                        prev_rec.turn,
                    ) {
                        let _ = s.record_telemetry(
                            Some(sid),
                            "read",
                            res.raw_tokens,
                            scout_pack::tokens::count(&delta),
                        );
                        if cli.json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "target": target,
                                    "status": "changed_delta",
                                    "text": delta,
                                    "tokens": scout_pack::tokens::count(&delta),
                                })
                            );
                        } else {
                            println!("{delta}");
                        }
                        return Ok(ExitCode::SUCCESS);
                    }
                }
            }
        }
    }
    if let Some(ref s) = store {
        let _ = s.record_telemetry(session_id.as_deref(), "read", res.raw_tokens, res.tokens);
    }
    if cli.json {
        println!("{}", json_out(&res)?);
    } else {
        println!("{}", res.text);
    }
    Ok(ExitCode::SUCCESS)
}
