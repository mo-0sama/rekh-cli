//! `edit` subcommand.

use crate::*;
use anyhow::{bail, Result};
use rekh_code::{plan_symbol_edit, EditOp, SymbolEditRequest};
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

pub(crate) fn run(ctx: &Ctx, cmd: Cmd) -> Result<ExitCode> {
    let root = ctx.root.clone();
    let cli = &ctx.global;
    let Cmd::Edit {
        target,
        op,
        content_file,
        expect,
        dry_run,
        force,
        session,
    } = cmd
    else {
        unreachable!("dispatched by variant");
    };

    let session_id = session.or_else(|| rekh_core::paths::env_var("REKH_SESSION").ok());

    let edit_op = match op.to_lowercase().as_str() {
        "replace" => EditOp::Replace,
        "replace-body" => EditOp::ReplaceBody,
        "insert-before" => EditOp::InsertBefore,
        "insert-after" => EditOp::InsertAfter,
        "delete" => EditOp::Delete,
        other => bail!(
            "unsupported op: '{other}'. Expected one of: replace, replace-body, insert-before, insert-after, delete"
        ),
    };

    let content_opt = if let Some(cf) = content_file {
        let p = if cf.is_absolute() { cf } else { root.join(cf) };
        Some(std::fs::read_to_string(&p)?)
    } else if edit_op != EditOp::Delete {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        Some(buf)
    } else {
        None
    };

    if edit_op != EditOp::Delete {
        match content_opt {
            None => bail!("content is required for {:?} operation", edit_op),
            Some(ref c) if c.trim().is_empty() => {
                bail!("content cannot be empty for {:?} operation", edit_op)
            }
            _ => {}
        }
    }

    let plan = plan_symbol_edit(
        &root,
        &SymbolEditRequest {
            target: &target,
            op: edit_op,
            content: content_opt.as_deref(),
            expect_handle: expect.as_deref(),
            force,
        },
    )?;

    if dry_run {
        print!("{}", plan.diff);
        return Ok(ExitCode::SUCCESS);
    }

    let store = Store::open(&root).ok();

    let tx_req = rekh_core::tx::TxRequest {
        patches: vec![rekh_core::tx::PatchOp::SpanReplace {
            path: PathBuf::from(&plan.path),
            start_byte: plan.start_byte,
            end_byte: plan.end_byte,
            replacement: plan.replacement.clone(),
        }],
        morph_ops: Vec::new(),
        auto_format: false,
        auto_heal: false,
        run_impacted_tests: false,
        impact_config: rekh_core::tx::ImpactTestConfig::default(),
        auto_trace_on_test_failure: false,
        budget: 800,
        session_id: session_id.clone(),
    };

    let receipt = rekh_shell::tx::execute_tx_in(&root, store.as_ref(), tx_req)?;
    if receipt.outcome != rekh_core::tx::TxOutcome::Success {
        eprintln!("edit failed: {:?}", receipt.outcome);
        return Ok(ExitCode::FAILURE);
    }

    let tokens_written = rekh_pack::tokens::count(&plan.replacement);

    if let (Some(ref sid), Some(s)) = (&session_id, store.as_ref()) {
        let raw_tokens = rekh_pack::tokens::count(&plan.patched);
        let sent_tokens = rekh_pack::tokens::count(content_opt.as_deref().unwrap_or(""));
        let _ = s.record_telemetry(Some(sid), "edit", raw_tokens, sent_tokens);
    }

    if cli.json {
        let op_name = match edit_op {
            EditOp::Replace => "replace",
            EditOp::ReplaceBody => "replace-body",
            EditOp::InsertBefore => "insert-before",
            EditOp::InsertAfter => "insert-after",
            EditOp::Delete => "delete",
        };
        let mut out_json = serde_json::json!({
            "path": plan.path,
            "symbol": target,
            "op": op_name,
            "old_range": [plan.old_range.0, plan.old_range.1],
            "new_range": [plan.new_range.0, plan.new_range.1],
            "tokens_written": tokens_written,
        });
        if !plan.new_handle.is_empty() {
            out_json["handle"] = serde_json::Value::String(plan.new_handle.clone());
        }
        println!("{}", serde_json::to_string(&out_json)?);
    } else {
        let old_lines = if plan.old_range.1 >= plan.old_range.0 {
            (plan.old_range.1 - plan.old_range.0 + 1) as i64
        } else {
            0
        };
        let new_lines = if plan.new_range.1 >= plan.new_range.0 {
            (plan.new_range.1 - plan.new_range.0 + 1) as i64
        } else {
            0
        };
        let line_delta = new_lines - old_lines;
        let delta_str = if line_delta >= 0 {
            format!("+{line_delta} lines")
        } else {
            format!("{line_delta} lines")
        };
        if plan.new_handle.is_empty() {
            println!(
                "edited {}  L{}-{} → L{}-{}  {}",
                target,
                plan.old_range.0,
                plan.old_range.1,
                plan.new_range.0,
                plan.new_range.1,
                delta_str
            );
        } else {
            println!(
                "edited {}  L{}-{} → L{}-{}  [{}]  {}",
                target,
                plan.old_range.0,
                plan.old_range.1,
                plan.new_range.0,
                plan.new_range.1,
                plan.new_handle,
                delta_str
            );
        }
    }

    Ok(ExitCode::SUCCESS)
}
