//! `rekh_data` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_data",
        "description": "Compact view of JSON, NDJSON, CSV or TSV (from `path` or inline `text`): inferred schema, jq-style query (select/map/{..}/count_by/sort_by), and the encoding with the fewest tokens (TOON, CSV or JSON) with the most informative rows when over budget.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Data file under the workspace root" },
                "text": { "type": "string", "description": "Inline data (alternative to path)" },
                "query": { "type": "string", "description": "jq-style query, e.g. .items[] | select(.status == \"failed\") | {id, error}" },
                "shape": { "type": "boolean", "description": "Return the inferred schema instead of rows", "default": false },
                "encoding": { "type": "string", "enum": ["auto", "toon", "json", "csv"], "default": "auto" },
                "sample": { "type": "integer", "description": "Keep exactly this many rows" },
                "diff_with": { "type": "string", "description": "Optional second data file to diff against path" },
                "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
            }
        }
    })
}

impl McpServer {
    pub(crate) fn tool_data(&self, args: &Value) -> Result<(String, Value)> {
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;

        if let (Some(path_a), Some(path_b)) = (
            args.get("path").and_then(|v| v.as_str()),
            args.get("diff_with").and_then(|v| v.as_str()),
        ) {
            let resolved_a = scout_read::resolve_in_root(Path::new(path_a), &self.root)?;
            let resolved_b = scout_read::resolve_in_root(Path::new(path_b), &self.root)?;
            let raw_a = std::fs::read_to_string(&resolved_a)
                .map_err(|e| anyhow!("cannot read {path_a}: {e}"))?;
            let raw_b = std::fs::read_to_string(&resolved_b)
                .map_err(|e| anyhow!("cannot read {path_b}: {e}"))?;
            let ext_a = resolved_a.extension().and_then(|e| e.to_str());
            let ext_b = resolved_b.extension().and_then(|e| e.to_str());
            let val_a = scout_data::parse_with_hint(&raw_a, ext_a)
                .map(|p| p.value)
                .unwrap_or(Value::Null);
            let val_b = scout_data::parse_with_hint(&raw_b, ext_b)
                .map(|p| p.value)
                .unwrap_or(Value::Null);
            let diff = scout_data::diff_values(&val_a, &val_b, budget);
            return Ok((
                diff.text.clone(),
                serde_json::json!({
                    "changes": diff.changes,
                    "total_differences": diff.total_differences,
                    "text": diff.text,
                }),
            ));
        }

        let raw = match (
            args.get("text").and_then(|v| v.as_str()),
            args.get("path").and_then(|v| v.as_str()),
        ) {
            (Some(t), _) => t.to_string(),
            (None, Some(p)) => {
                let resolved = scout_read::resolve_in_root(Path::new(p), &self.root)?;
                std::fs::read_to_string(&resolved).map_err(|e| anyhow!("cannot read {p}: {e}"))?
            }
            _ => return Err(anyhow!("provide either `path` or `text`")),
        };
        let opts = scout_data::Options {
            budget: args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize,
            encoding: args
                .get("encoding")
                .and_then(|v| v.as_str())
                .unwrap_or("auto")
                .parse()?,
            query: args
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            shape: args.get("shape").and_then(|v| v.as_bool()).unwrap_or(false),
            sample: args
                .get("sample")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize),
            redact: true,
        };
        let out = scout_data::process(&raw, &opts)?;
        let data = serde_json::to_value(&out)?;
        Ok((out.text, data))
    }
}
