//! `rekh_morph` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_morph",
        "description": "Semantic AST codemod: add-param, remove-param, or extract-fn with live variable flow analysis.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["add_param", "remove_param", "extract_fn"] },
                "symbol": { "type": "string" },
                "param_name": { "type": "string" },
                "param_type": { "type": "string" },
                "default_value": { "type": "string" },
                "file_path": { "type": "string" },
                "start_line": { "type": "integer" },
                "end_line": { "type": "integer" },
                "function_name": { "type": "string" }
            },
            "required": ["action"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_morph(&self, args: &Value) -> Result<(String, Value)> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("add_param");
        let op = match action {
            "add_param" => {
                let symbol = args
                    .get("symbol")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let param_name = args
                    .get("param_name")
                    .and_then(Value::as_str)
                    .unwrap_or("new_param")
                    .to_string();
                let param_type = args
                    .get("param_type")
                    .and_then(Value::as_str)
                    .unwrap_or("String")
                    .to_string();
                let default_value = args
                    .get("default_value")
                    .and_then(Value::as_str)
                    .unwrap_or("Default::default()")
                    .to_string();
                scout_core::tx::MorphOp::AddParam {
                    symbol,
                    decl: format!("{}: {}", param_name, param_type),
                    call_arg: default_value,
                    pos: scout_core::tx::ParamPosition::Last,
                }
            }
            "remove_param" => {
                let symbol = args
                    .get("symbol")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let param_name = args
                    .get("param_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                scout_core::tx::MorphOp::RmParam { symbol, param_name }
            }
            "extract_fn" => {
                let file_path =
                    PathBuf::from(args.get("file_path").and_then(Value::as_str).unwrap_or(""));
                let start_line =
                    args.get("start_line").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
                let end_line = args.get("end_line").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
                let function_name = args
                    .get("function_name")
                    .and_then(Value::as_str)
                    .unwrap_or("extracted_fn")
                    .to_string();
                scout_core::tx::MorphOp::ExtractFn {
                    path: file_path,
                    start_line,
                    end_line,
                    name: function_name,
                }
            }
            other => return Err(anyhow!("unsupported morph action: {}", other)),
        };

        let store = Store::open(&self.root)?;
        let res = scout_code::morph::run_morph(store.conn(), &self.root, &op)?;
        let summary = format!(
            "### Morph Result: Success\n- Modified files: {}\n- Edits count: {}\n- Message: {}",
            res.modified_files.len(),
            res.edits_count,
            res.message
        );
        let val = serde_json::to_value(&res)?;
        Ok((summary, val))
    }
}
