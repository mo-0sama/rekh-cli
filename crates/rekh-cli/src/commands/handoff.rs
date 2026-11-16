//! `handoff` subcommand.

use crate::*;
use anyhow::Result;
use rekh_read::handoff::{build_handoff, last_handoff, HandoffOptions};
use std::io::{self, Read};
use std::process::ExitCode;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let config = &ctx.config;
    let Cmd::Handoff {
        session,
        transcript,
        goal,
        since,
        budget,
        last,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };

    let session_id = session
        .or_else(|| rekh_core::paths::env_var("REKH_SESSION").ok())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("missing required --session (or set REKH_SESSION environment variable)")
        })?;

    let store = Store::open(&root)?;

    if last {
        match last_handoff(&store, &session_id)? {
            Some(h) => {
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "markdown": h.markdown,
                            "tokens": h.tokens,
                            "raw_tokens": h.raw_tokens,
                            "transcript_handle": h.transcript_handle,
                            "found": true
                        }))?
                    );
                } else {
                    println!("{}", h.markdown);
                }
                return Ok(ExitCode::SUCCESS);
            }
            None => {
                if cli.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "found": false
                        }))?
                    );
                } else {
                    eprintln!("No saved handoff found for session '{}'", session_id);
                }
                return Ok(ExitCode::SUCCESS);
            }
        }
    }

    let resolved_budget = rekh_core::config::resolve_budget(budget, "handoff", config, 800);

    let transcript_path = match transcript.as_deref() {
        Some("-") | None => None,
        Some(p) => Some(p),
    };

    let transcript_text = match transcript.as_deref() {
        Some("-") => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf)?;
            Some(buf)
        }
        Some(path_str) => {
            let p = if std::path::Path::new(path_str).is_absolute() {
                std::path::PathBuf::from(path_str)
            } else {
                root.join(path_str)
            };
            Some(std::fs::read_to_string(&p)?)
        }
        None => None,
    };

    let opts = HandoffOptions {
        session: &session_id,
        goal: goal.as_deref(),
        transcript: transcript_text.as_deref(),
        transcript_path,
        since: since.as_deref(),
        budget: resolved_budget,
    };

    let handoff = build_handoff(&root, &store, &opts)?;

    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "markdown": handoff.markdown,
                "tokens": handoff.tokens,
                "raw_tokens": handoff.raw_tokens,
                "transcript_handle": handoff.transcript_handle,
                "found": true
            }))?
        );
    } else {
        println!("{}", handoff.markdown);
    }

    Ok(ExitCode::SUCCESS)
}
