//! `rekh_handoff` tool: JSON schema and handler.

use crate::*;
use anyhow::{anyhow, Result};
use rekh_read::handoff::{build_handoff, last_handoff, HandoffOptions};

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_handoff",
        "description": "Compress session state, errors, changes, and transcripts into a concise handoff brief for the next attempt or session.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "session": {
                    "type": "string",
                    "description": "Session ID (required)"
                },
                "goal": {
                    "type": "string",
                    "description": "High-level goal or task description"
                },
                "transcript": {
                    "type": "string",
                    "description": "Raw agent transcript or JSONL text"
                },
                "budget": {
                    "type": "integer",
                    "description": "Token budget cap (default: 800)",
                    "default": 800
                },
                "last": {
                    "type": "boolean",
                    "description": "Retrieve the most recently saved handoff for this session",
                    "default": false
                }
            },
            "required": ["session"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_handoff(&self, args: &Value) -> Result<(String, Value)> {
        let session = args
            .get("session")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: session"))?;

        let last = args.get("last").and_then(|v| v.as_bool()).unwrap_or(false);
        let store = Store::open(&self.root)?;

        if last {
            match last_handoff(&store, session)? {
                Some(h) => {
                    let structured = json!({
                        "markdown": h.markdown,
                        "tokens": h.tokens,
                        "raw_tokens": h.raw_tokens,
                        "transcript_handle": h.transcript_handle,
                        "found": true
                    });
                    Ok((h.markdown, structured))
                }
                None => {
                    let structured = json!({ "found": false });
                    Ok(("No saved handoff found for session".to_string(), structured))
                }
            }
        } else {
            let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(800) as usize;
            let goal = args.get("goal").and_then(|v| v.as_str());
            let transcript = args.get("transcript").and_then(|v| v.as_str());

            let opts = HandoffOptions {
                session,
                goal,
                transcript,
                transcript_path: None,
                since: None,
                budget,
            };

            let h = build_handoff(&self.root, &store, &opts)?;
            let structured = json!({
                "markdown": h.markdown,
                "tokens": h.tokens,
                "raw_tokens": h.raw_tokens,
                "transcript_handle": h.transcript_handle,
                "found": true
            });
            Ok((h.markdown, structured))
        }
    }
}
