//! `data` subcommand.

use crate::*;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let config = &ctx.config;
    let cli = &ctx.global;
    let Cmd::Data {
        file,
        diff_with,
        extra,
        shape,
        query,
        encoding,
        sample,
        budget,
        no_redact,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };
    let budget = scout_core::resolve_budget(budget, "data", config, 1500);

    // Check if diff mode is requested either via `rekh data diff <a> <b>` or `rekh data <a> --diff-with <b>`
    let diff_pair: Option<(PathBuf, PathBuf)> =
        if file.as_deref().and_then(|p| p.to_str()) == Some("diff") {
            if extra.len() >= 2 {
                Some((PathBuf::from(&extra[0]), PathBuf::from(&extra[1])))
            } else {
                bail!("rekh data diff requires two file arguments: rekh data diff <a> <b>");
            }
        } else if let (Some(fa), Some(fb)) = (file.as_ref(), diff_with.as_ref()) {
            Some((fa.clone(), fb.clone()))
        } else {
            None
        };

    if let Some((path_a, path_b)) = diff_pair {
        let resolved_a = scout_read::resolve_in_root(&path_a, &root)?;
        let resolved_b = scout_read::resolve_in_root(&path_b, &root)?;
        let raw_a = std::fs::read_to_string(&resolved_a)
            .with_context(|| format!("cannot read {}", path_a.display()))?;
        let raw_b = std::fs::read_to_string(&resolved_b)
            .with_context(|| format!("cannot read {}", path_b.display()))?;

        let ext_a = resolved_a.extension().and_then(|e| e.to_str());
        let ext_b = resolved_b.extension().and_then(|e| e.to_str());

        let parsed_a = scout_data::parse_with_hint(&raw_a, ext_a)
            .ok_or_else(|| anyhow!("cannot parse structured data from {}", path_a.display()))?;
        let parsed_b = scout_data::parse_with_hint(&raw_b, ext_b)
            .ok_or_else(|| anyhow!("cannot parse structured data from {}", path_b.display()))?;

        let diff_res =
            scout_data::diff_values_with(&parsed_a.value, &parsed_b.value, budget, !no_redact);
        let raw_tokens = scout_pack::tokens::count(&raw_a) + scout_pack::tokens::count(&raw_b);
        let out_tokens = diff_res.tokens;

        let handle = if let Ok(store) = Store::open(&root) {
            let _ = store.record_telemetry(None, "data", raw_tokens, out_tokens);
            if diff_res.total_differences > 0 {
                store
                    .put(
                        "data_diff",
                        &format!("{}:{}", path_a.display(), path_b.display()),
                        diff_res.changes.join("\n").as_bytes(),
                    )
                    .ok()
            } else {
                None
            }
        } else {
            None
        };

        if cli.json {
            println!(
                "{}",
                serde_json::json!({
                    "file_a": path_a.to_string_lossy(),
                    "file_b": path_b.to_string_lossy(),
                    "differences": diff_res.total_differences,
                    "changes": diff_res.changes,
                    "text": diff_res.text,
                    "handle": handle,
                })
            );
        } else {
            println!("{}", diff_res.text);
            if let Some(h) = handle {
                if diff_res.text.contains("omitted") {
                    println!("[full diff: {h}]");
                }
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let raw = read_input(file)?;
    let opts = scout_data::Options {
        budget,
        encoding: encoding.parse()?,
        query,
        shape,
        sample,
        redact: !no_redact,
    };
    match scout_data::process(&raw, &opts) {
        Ok(out) => {
            let raw_tokens = scout_pack::tokens::count(&raw);
            if let Ok(store) = Store::open(&root) {
                let _ = store.record_telemetry(None, "data", raw_tokens, out.tokens);
            }
            let lossy = out.omitted_rows > 0 || shape || opts.query.is_some();
            let handle = if lossy {
                Store::open(&root)
                    .ok()
                    .and_then(|s| s.put("data", "stdin", raw.as_bytes()).ok())
            } else {
                None
            };
            if cli.json {
                let mut v = serde_json::to_value(&out)?;
                v["handle"] = serde_json::json!(handle);
                println!("{v}");
            } else {
                println!("{}", out.text);
                if let Some(h) = handle {
                    println!("[full input: {h}]");
                }
            }
        }
        Err(e) if opts.query.is_none() && !shape => {
            eprintln!("rekh: {e}; falling back to text compression");
            let c = scout_pack::compress::compress(&raw, budget);
            println!("{}", c.text);
        }
        Err(e) => return Err(e),
    }
    Ok(ExitCode::SUCCESS)
}
