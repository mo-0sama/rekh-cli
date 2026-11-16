//! `rekh_edit` tool: JSON schema and handler.

use crate::*;
use anyhow::{anyhow, bail, Result};
use rekh_code::{plan_symbol_edit, EditOp, SymbolEditRequest};
use std::path::PathBuf;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_edit",
        "description": "Symbol-addressed AST editing with atomic write, syntax verification, and stale-edit protection via blob handles.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "target": {
                    "type": "string",
                    "description": "Target symbol: file::name, file::Parent::name, or bare name"
                },
                "op": {
                    "type": "string",
                    "enum": ["replace", "replace-body", "insert-before", "insert-after", "delete"],
                    "description": "Edit operation"
                },
                "content": {
                    "type": "string",
                    "description": "Replacement or insertion content (not needed for delete)"
                },
                "expect": {
                    "type": "string",
                    "description": "Expected handle from outline/read to guard against stale edits"
                },
                "dry_run": {
                    "type": "boolean",
                    "description": "Report diff without applying change to disk"
                },
                "force": {
                    "type": "boolean",
                    "description": "Force edit even if language AST validation unsupported"
                }
            },
            "required": ["target", "op"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_edit(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: target"))?;
        let op_str = args
            .get("op")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: op"))?;

        let edit_op = match op_str.to_lowercase().as_str() {
            "replace" => EditOp::Replace,
            "replace-body" => EditOp::ReplaceBody,
            "insert-before" => EditOp::InsertBefore,
            "insert-after" => EditOp::InsertAfter,
            "delete" => EditOp::Delete,
            other => bail!("unsupported op: '{other}'"),
        };

        let content = args.get("content").and_then(|v| v.as_str());
        let expect = args.get("expect").and_then(|v| v.as_str());
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);

        if edit_op != EditOp::Delete {
            match content {
                None => bail!("content is required for {:?} operation", edit_op),
                Some(c) if c.trim().is_empty() => {
                    bail!("content cannot be empty for {:?} operation", edit_op)
                }
                _ => {}
            }
        }

        let plan = plan_symbol_edit(
            &self.root,
            &SymbolEditRequest {
                target,
                op: edit_op,
                content,
                expect_handle: expect,
                force,
            },
        )?;

        if dry_run {
            let data = json!({
                "path": plan.path,
                "symbol": target,
                "op": op_str,
                "dry_run": true,
                "diff": plan.diff,
            });
            return Ok((plan.diff, data));
        }

        let store = Store::open(&self.root).ok();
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
            session_id: None,
        };

        let receipt = rekh_shell::tx::execute_tx_in(&self.root, store.as_ref(), tx_req)?;
        if receipt.outcome != rekh_core::tx::TxOutcome::Success {
            bail!("edit transaction failed: {:?}", receipt.outcome);
        }

        let tokens_written = rekh_pack::tokens::count(&plan.replacement);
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

        let summary = if plan.new_handle.is_empty() {
            format!(
                "edited {}  L{}-{} → L{}-{}  {}",
                target,
                plan.old_range.0,
                plan.old_range.1,
                plan.new_range.0,
                plan.new_range.1,
                delta_str
            )
        } else {
            format!(
                "edited {}  L{}-{} → L{}-{}  [{}]  {}",
                target,
                plan.old_range.0,
                plan.old_range.1,
                plan.new_range.0,
                plan.new_range.1,
                plan.new_handle,
                delta_str
            )
        };

        let mut data = json!({
            "path": plan.path,
            "symbol": target,
            "op": op_str,
            "old_range": [plan.old_range.0, plan.old_range.1],
            "new_range": [plan.new_range.0, plan.new_range.1],
            "tokens_written": tokens_written,
        });
        if !plan.new_handle.is_empty() {
            data["handle"] = serde_json::Value::String(plan.new_handle.clone());
        }

        Ok((summary, data))
    }
}
