//! Model Context Protocol (MCP) server for Scout over stdio.

use anyhow::{anyhow, Result};
use scout_brief::{assemble, render_markdown, run_section};
use scout_code::expand_target;
use scout_core::Section;
use scout_shell::ExecOptions;
use scout_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

pub struct McpServer {
    root: PathBuf,
}

impl McpServer {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn run_stdio(&self) -> Result<()> {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        let reader = stdin.lock();

        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(req) = serde_json::from_str::<JsonRpcRequest>(&line) {
                if let Some(resp) = self.handle_request(req) {
                    let s = serde_json::to_string(&resp)?;
                    stdout.write_all(s.as_bytes())?;
                    stdout.write_all(b"\n")?;
                    stdout.flush()?;
                }
            }
        }
        Ok(())
    }

    pub fn handle_request(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        let id = req.id.clone();
        match req.method.as_str() {
            "initialize" => Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id,
                result: Some(json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "scout",
                        "version": "0.1.0"
                    }
                })),
                error: None,
            }),
            "notifications/initialized" | "initialized" => None,
            "ping" => Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id,
                result: Some(json!({})),
                error: None,
            }),
            "tools/list" => Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id,
                result: Some(json!({
                    "tools": self.list_tools()
                })),
                error: None,
            }),
            "tools/call" => {
                let name = req
                    .params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args = req.params.get("arguments").cloned().unwrap_or(json!({}));
                let (content_text, structured, is_error) = match self.call_tool(name, &args) {
                    Ok((text, data)) => (text, data, false),
                    Err(e) => (
                        format!("Error: {e}"),
                        json!({ "error": e.to_string() }),
                        true,
                    ),
                };
                // The text already carries the answer. Clients that forward `structuredContent`
                // to the model would pay for it twice, so it is opt-in: `"structured": true` in
                // the tool arguments, or SCOUT_MCP_STRUCTURED=1 for the whole server.
                let want_structured = args
                    .get("structured")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || std::env::var("SCOUT_MCP_STRUCTURED").is_ok_and(|v| v == "1");
                let mut result = json!({
                    "content": [
                        {
                            "type": "text",
                            "text": content_text
                        }
                    ],
                    "isError": is_error
                });
                if want_structured {
                    result["structuredContent"] = structured;
                }
                Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id,
                    result: Some(result),
                    error: None,
                })
            }
            _ => {
                if id.is_some() {
                    Some(JsonRpcResponse {
                        jsonrpc: "2.0".to_string(),
                        id,
                        result: None,
                        error: Some(json!({
                            "code": -32601,
                            "message": format!("Method not found: {}", req.method)
                        })),
                    })
                } else {
                    None
                }
            }
        }
    }

    pub fn list_tools(&self) -> Vec<Value> {
        vec![
            json!({
                "name": "scout_search",
                "description": "Code search using hybrid BM25 lexical, exact ripgrep, and MMR reranking. Prefer this over raw shell grep or find. Use scout_expand for detail.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Search query terms or code identifier" },
                        "budget": { "type": "integer", "description": "Token budget cap for search results", "default": 1500 },
                        "limit": { "type": "integer", "description": "Max hits to return", "default": 20 },
                        "regex": { "type": "boolean", "description": "Treat query as regex", "default": false },
                        "scope": { "type": "string", "description": "Optional sub-project name or path prefix scope" },
                        "semantic": { "type": "boolean", "description": "Enable conceptual/semantic search expansion", "default": false },
                        "changed": { "type": "boolean", "description": "Filter results to uncommitted changed files", "default": false },
                        "since": { "type": "string", "description": "Filter results to files changed since revision" }
                    },
                    "required": ["query"]
                }
            }),
            json!({
                "name": "scout_map",
                "description": "Emit a PageRank repo map under a token budget. Shows core architectural files and top signatures. Prefer this over raw find/tree.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 2000 },
                        "focus": { "type": "string", "description": "Optional focus query or path terms to personalize PageRank" },
                        "scope": { "type": "string", "description": "Optional sub-project name or path prefix scope" }
                    }
                }
            }),
            json!({
                "name": "scout_run",
                "description": "Run a build, test, or git command with timeout and destructive guard. Parses errors, removes ANSI noise, deduplicates repetitive errors, and emits structured diagnostics. Prefer this over raw bash.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Shell command to execute" },
                        "budget": { "type": "integer", "description": "Token budget for excerpt output", "default": 1000 },
                        "timeout": { "type": "integer", "description": "Timeout in seconds", "default": 600 },
                        "no_cache": { "type": "boolean", "description": "Bypass workspace cache", "default": false },
                        "allow_unsafe": { "type": "boolean", "description": "Bypass destructive command guard", "default": false }
                    },
                    "required": ["command"]
                }
            }),
            json!({
                "name": "scout_brief",
                "description": "Generate a full token-budgeted Brief for a task with workspace summary, diagnostics, relevant code, and provenance. Prefer this over multiple raw queries.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task": { "type": "string", "description": "Task description or problem statement" },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 2000 },
                        "run": { "type": "string", "description": "Optional build/test command to run and include" }
                    },
                    "required": ["task"]
                }
            }),
            json!({
                "name": "scout_expand",
                "description": "Expand content behind a handle (h:<hash>), a symbol body (sym:Type.Method), or a file line range (path/to/file.rs:10-50). Prefer this over raw cat.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Target handle, symbol, or file range" },
                        "lines": { "type": "string", "description": "Optional line range A:B" },
                        "grep": { "type": "string", "description": "Optional regex filter" }
                    },
                    "required": ["target"]
                }
            }),
            json!({
                "name": "scout_web_search",
                "description": "Search the web with privacy-respecting search providers (SearXNG, Brave, DDG). Prefer over manual web queries.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Search query" },
                        "fetch": { "type": "integer", "description": "Number of top results to fetch", "default": 3 },
                        "budget": { "type": "integer", "description": "Token budget", "default": 2000 }
                    },
                    "required": ["query"]
                }
            }),
            json!({
                "name": "scout_web_fetch",
                "description": "Fetch and extract clean Markdown from a web URL, stripping boilerplate nav/footer with Readability extraction and TextRank sentence reduction. Prefer over raw curl.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "URL to fetch" },
                        "query": { "type": "string", "description": "Optional query to focus extractive reduction" },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 1200 }
                    },
                    "required": ["url"]
                }
            }),
            json!({
                "name": "scout_recall",
                "description": "Recall memories relevant to a query, scored by BM25, recency, and importance. Prefer for recalling past conventions or decisions.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Memory query" },
                        "limit": { "type": "integer", "description": "Max memories to retrieve", "default": 8 },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 500 }
                    },
                    "required": ["query"]
                }
            }),
            json!({
                "name": "scout_remember",
                "description": "Store a memory with automatic deduplication, importance, and tags.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "content": { "type": "string", "description": "Memory text content" },
                        "key": { "type": "string", "description": "Optional unique key for upsert" },
                        "tags": { "type": "array", "items": { "type": "string" }, "description": "Tags" },
                        "kind": { "type": "string", "description": "working | episodic | semantic", "default": "semantic" },
                        "importance": { "type": "number", "description": "Importance score 1.0 - 5.0", "default": 3.0 }
                    },
                    "required": ["content"]
                }
            }),
            json!({
                "name": "scout_slice",
                "description": "Backward static program slice isolating causal lines for a bug or panic. Prefer over reading whole functions.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Target file and line (e.g. path/to/file.rs:42)" },
                        "var": { "type": "string", "description": "Optional variable name to slice on" }
                    },
                    "required": ["target"]
                }
            }),
            json!({
                "name": "scout_impact",
                "description": "Transitive impact analysis and blast radius for a symbol or file. Shows direct and transitive callers and affected test fixtures.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Symbol name or file path" },
                        "depth": { "type": "integer", "description": "Max search depth", "default": 3 }
                    },
                    "required": ["target"]
                }
            }),
            json!({
                "name": "scout_graph",
                "description": "Code dependency graph analysis: Tarjan's strongly connected components (SCC), circular dependencies, and topological ordering.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "description": "scc | cycles", "default": "cycles" }
                    }
                }
            }),
            json!({
                "name": "scout_patch",
                "description": "Apply a unified diff or replacement with Tree-sitter AST syntax and scope verification before writing to disk.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Target file path" },
                        "diff": { "type": "string", "description": "Diff or replacement text" },
                        "validate_ast": { "type": "boolean", "description": "Run Tree-sitter AST and scope check", "default": true }
                    },
                    "required": ["file", "diff"]
                }
            }),
            json!({
                "name": "scout_contracts",
                "description": "Extract symbolic contracts, preconditions, early-return guards, panic sites, and I/O purity annotations.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "File path or symbol name" }
                    },
                    "required": ["target"]
                }
            }),
            json!({
                "name": "scout_merge",
                "description": "3-way AST merge: merge non-overlapping symbol additions from two branches while leaving real conflicts untouched.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Path to conflicted file on disk" },
                        "ours": { "type": "string", "description": "Optional branch name or ours file" },
                        "theirs": { "type": "string", "description": "Optional branch name or theirs file" },
                        "base": { "type": "string", "description": "Optional base file for 3-way merge" }
                    },
                    "required": ["file"]
                }
            }),
            json!({
                "name": "scout_read",
                "description": "Read a file the cheapest faithful way: code gets an outline with expand handles, JSON/NDJSON/CSV get a schema plus the most informative rows, lockfiles a package summary, logs collapsed stack traces and templates, markdown a heading tree. Prefer this over reading whole files.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File or directory under the workspace root" },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 },
                        "query": { "type": "string", "description": "Focus prose on this query" },
                        "force": { "type": "boolean", "description": "Read minified or oversized files anyway", "default": false }
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "scout_changes",
                "description": "Summarize git changes with noise removed: lockfile churn as version lists, generated/vendored files counted, reformatted files named, moved symbols detected, the rest ranked by risk (signature changes, caller counts), plus a commit-subject draft. Prefer this over raw git diff.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "since": { "type": "string", "description": "Revision to compare against (default: working tree vs HEAD, including untracked files)" },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
                    }
                }
            }),
            json!({
                "name": "scout_ask",
                "description": "Answer a factual question from the code index or a data file without any LLM: where a symbol is defined, who calls it, which tests reach it, its git history, row counts in JSON/CSV. English or Arabic. Says so when it cannot answer exactly.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "question": { "type": "string", "description": "e.g. who calls parse_config" },
                        "budget": { "type": "integer", "default": 1200 }
                    },
                    "required": ["question"]
                }
            }),
            json!({
                "name": "scout_data",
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
            }),
            json!({
                "name": "scout_outline",
                "description": "Outline file or directory: signatures only with expand handles [h:...] for folded bodies, ranked by PageRank for directories.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Target file or directory path" },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
                    },
                    "required": ["path"]
                }
            }),
            json!({
                "name": "scout_history",
                "description": "Git history of a symbol or file:line: the commits that touched it, newest first, with short hunks.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Symbol name or path/to/file.ext:line" },
                        "max_commits": { "type": "integer", "description": "Maximum commits to show", "default": 10 },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 1000 }
                    },
                    "required": ["target"]
                }
            }),
            json!({
                "name": "scout_api",
                "description": "Offline API lookup: inspect signatures, doc comments and source definitions from locked dependencies without web access.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Symbol or package name (e.g. `serde_json::from_str`, `axios.get`)" },
                        "lang": { "type": "string", "description": "Optional ecosystem/language (rust, ts, py)" },
                        "budget": { "type": "integer", "description": "Token budget cap", "default": 1500 }
                    },
                    "required": ["name"]
                }
            }),
            json!({
                "name": "scout_tx",
                "description": "Atomic multi-stage execution pipeline: applies patches/morphs, formats, auto-heals compiler diagnostics, runs impacted tests, traces failures, and rolls back cleanly on error.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "patches": { "type": "array", "description": "List of patch operations to apply" },
                        "morph_ops": { "type": "array", "description": "List of semantic morph operations" },
                        "run_impacted_tests": { "type": "boolean", "default": true },
                        "auto_trace_on_test_failure": { "type": "boolean", "default": true },
                        "budget": { "type": "integer", "default": 1000 },
                        "session_id": { "type": "string" },
                        "check_command": { "type": "string" },
                        "test_command": { "type": "string" }
                    }
                }
            }),
            json!({
                "name": "scout_heal",
                "description": "Closed-loop compiler diagnostic auto-healer: parses compiler JSON suggestions, resolves missing imports, and corrects member typos.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "dry_run": { "type": "boolean", "default": false },
                        "max_passes": { "type": "integer", "default": 3 },
                        "check_command": { "type": "string" }
                    }
                }
            }),
            json!({
                "name": "scout_trace",
                "description": "Ephemeral AST instrumentation & anomaly tracer: injects syntax probes, executes test command, detects anomalies (NaN, Inf, Zeroing, Saturation), and restores files.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target_spec": { "type": "string", "description": "Target function: path/to/file.rs::fn_name" },
                        "test_command": { "type": "string", "description": "Test command to execute" },
                        "timeout_secs": { "type": "integer", "default": 30 }
                    },
                    "required": ["target_spec"]
                }
            }),
            json!({
                "name": "scout_bisect",
                "description": "Call-graph filtered commit bisection and intra-commit AST hunk isolation for regression hunting.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "test_name": { "type": "string", "description": "Failing test name or pattern" },
                        "good_rev": { "type": "string", "description": "Known good git revision", "default": "HEAD~30" },
                        "budget": { "type": "integer", "default": 500 }
                    },
                    "required": ["test_name"]
                }
            }),
            json!({
                "name": "scout_test_gen",
                "description": "Synthesizes boundary unit tests from AST branch comparisons and captures golden output snapshots.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target_spec": { "type": "string", "description": "path/to/file.rs::fn_name" },
                        "capture_golden": { "type": "boolean", "default": false },
                        "write_to_disk": { "type": "boolean", "default": false }
                    },
                    "required": ["target_spec"]
                }
            }),
            json!({
                "name": "scout_fuzz_smoke",
                "description": "Sub-2-second deterministic adversarial smoke fuzzer with 128 boundary vectors and delta debugging reduction.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target_spec": { "type": "string", "description": "path/to/file.rs::fn_name" },
                        "timeout_ms": { "type": "integer", "default": 50 },
                        "iterations": { "type": "integer", "default": 128 }
                    },
                    "required": ["target_spec"]
                }
            }),
            json!({
                "name": "scout_morph",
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
            }),
            json!({
                "name": "scout_mimic",
                "description": "Exemplar-driven pattern cloning: duplicates features with case-preserving AST morphism and body hollowing.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "from": { "type": "string", "description": "Source exemplar name" },
                        "to": { "type": "string", "description": "Target clone name" },
                        "scope": { "type": "string", "description": "Directory or file path to clone pattern from" }
                    },
                    "required": ["from", "to"]
                }
            }),
            json!({
                "name": "scout_mock_gen",
                "description": "Synthesizes in-memory fake/spy implementation for traits or interfaces with call recording and return overrides.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "symbol": { "type": "string", "description": "Trait or interface name" },
                        "source_file": { "type": "string", "description": "Optional path to file defining trait" },
                        "out_file": { "type": "string", "description": "Optional output path to write fake" }
                    },
                    "required": ["symbol"]
                }
            }),
            json!({
                "name": "scout_quality",
                "description": "Static code quality linters: detects O(N^2) loops, blocking I/O in async, SemVer public API breaking changes, and dead code.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "subcommand": { "type": "string", "enum": ["perf", "semver", "dead"] },
                        "changed": { "type": "boolean", "default": false },
                        "since": { "type": "string" },
                        "clean": { "type": "boolean", "default": false },
                        "budget": { "type": "integer", "default": 800 }
                    },
                    "required": ["subcommand"]
                }
            }),
            json!({
                "name": "scout_hotspot",
                "description": "Calculates cognitive complexity x commit frequency hotspots and hidden temporal co-change couplings.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "limit": { "type": "integer", "default": 10 },
                        "budget": { "type": "integer", "default": 600 }
                    }
                }
            }),
            json!({
                "name": "scout_vision",
                "description": "Perceptual visual intelligence: dHash fingerprinting, keyframe extraction, filmstrip generation, tile-grid snapping, and visual diffing.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["dhash", "keyframes", "filmstrip", "snap", "diff"] },
                        "path": { "type": "string", "description": "Primary image/media path" },
                        "second_path": { "type": "string", "description": "Secondary image path (for diff)" },
                        "provider": { "type": "string", "enum": ["openai", "anthropic", "gemini"], "default": "openai" },
                        "max_frames": { "type": "integer", "default": 6 },
                        "crop_delta": { "type": "boolean", "default": true }
                    },
                    "required": ["action", "path"]
                }
            }),
            json!({
                "name": "scout_db_env",
                "description": "Database schema introspection, unindexed FK / N+1 query auditing, env variable drift checking, and polyglot contract bridging.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["db_schema", "db_audit", "env_drift", "bridge"] },
                        "budget": { "type": "integer", "default": 600 }
                    },
                    "required": ["action"]
                }
            }),
        ]
    }

    pub fn call_tool(&self, name: &str, args: &Value) -> Result<(String, Value)> {
        match name {
            "scout_search" => self.tool_search(args),
            "scout_map" => self.tool_map(args),
            "scout_run" => self.tool_run(args),
            "scout_brief" => self.tool_brief(args),
            "scout_expand" => self.tool_expand(args),
            "scout_outline" => self.tool_outline(args),
            "scout_read" => self.tool_read(args),
            "scout_data" => self.tool_data(args),
            "scout_changes" => self.tool_changes(args),
            "scout_ask" => self.tool_ask(args),
            "scout_history" => self.tool_history(args),
            "scout_api" => self.tool_api(args),
            "scout_web_search" => self.tool_web_search(args),
            "scout_web_fetch" => self.tool_web_fetch(args),
            "scout_recall" => self.tool_recall(args),
            "scout_remember" => self.tool_remember(args),
            "scout_slice" => self.tool_slice(args),
            "scout_impact" => self.tool_impact(args),
            "scout_graph" => self.tool_graph(args),
            "scout_patch" => self.tool_patch(args),
            "scout_contracts" => self.tool_contracts(args),
            "scout_merge" => self.tool_merge(args),
            "scout_tx" => self.tool_tx(args),
            "scout_heal" => self.tool_heal(args),
            "scout_trace" => self.tool_trace(args),
            "scout_bisect" => self.tool_bisect(args),
            "scout_test_gen" => self.tool_test_gen(args),
            "scout_fuzz_smoke" => self.tool_fuzz_smoke(args),
            "scout_morph" => self.tool_morph(args),
            "scout_mimic" => self.tool_mimic(args),
            "scout_mock_gen" => self.tool_mock_gen(args),
            "scout_quality" => self.tool_quality(args),
            "scout_hotspot" => self.tool_hotspot(args),
            "scout_vision" => self.tool_vision(args),
            "scout_db_env" => self.tool_db_env(args),
            _ => Err(anyhow!("unknown tool: '{name}'")),
        }
    }

    fn tool_search(&self, args: &Value) -> Result<(String, Value)> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing query"))?;
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;
        let regex = args.get("regex").and_then(|v| v.as_bool()).unwrap_or(false);
        let scope = args.get("scope").and_then(|v| v.as_str());

        let changed = args
            .get("changed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let since = args.get("since").and_then(|v| v.as_str());
        let file_filter = if changed || since.is_some() {
            Some(scout_search::git_changed_files(&self.root, changed, since)?)
        } else {
            None
        };

        let res = scout_search::search_filtered(
            &self.root,
            query,
            limit,
            budget,
            regex,
            scope,
            file_filter.as_ref(),
        )?;
        let section = Section {
            title: format!(
                "Search: \"{}\" ({} results, {}ms)",
                res.query,
                res.items.len(),
                res.elapsed_ms
            ),
            stable: false,
            items: res.items.clone(),
            handle: None,
            elided: 0,
        };
        let brief = assemble(
            &format!("search \"{query}\""),
            vec![section],
            0,
            budget,
            res.elapsed_ms,
        );
        let markdown = render_markdown(&brief);
        let json_val = serde_json::to_value(&res)?;
        Ok((markdown, json_val))
    }

    fn tool_map(&self, args: &Value) -> Result<(String, Value)> {
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(2000) as usize;
        let focus = args.get("focus").and_then(|v| v.as_str());
        let contracts = args
            .get("contracts")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let scope = args.get("scope").and_then(|v| v.as_str());

        let store = Store::open(&self.root)?;
        let graph = scout_code::RefGraph::build(store.conn())?;
        let map = scout_code::build_repo_map_scoped(
            store.conn(),
            &graph,
            budget,
            focus,
            None,
            contracts,
            Some(&self.root),
            scope,
        )?;
        let json_val = serde_json::to_value(&map)?;
        Ok((map.text, json_val))
    }

    fn tool_run(&self, args: &Value) -> Result<(String, Value)> {
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing command"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
        let timeout_secs = args.get("timeout").and_then(|v| v.as_u64()).unwrap_or(600);
        let no_cache = args
            .get("no_cache")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let allow_unsafe = args
            .get("allow_unsafe")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let opts = ExecOptions {
            cwd: self.root.clone(),
            timeout: Duration::from_secs(timeout_secs),
            use_cache: !no_cache,
            allow_unsafe,
            excerpt_budget: budget,
        };

        let store = Store::open(&self.root)?;
        let report = scout_shell::execute(Some(&store), command, &opts)?;
        let section = run_section(&report);
        let brief = assemble(
            command,
            vec![section],
            report.raw_tokens,
            budget,
            report.elapsed_ms,
        );
        let markdown = render_markdown(&brief);
        let json_val = serde_json::to_value(&report)?;
        Ok((markdown, json_val))
    }

    fn tool_brief(&self, args: &Value) -> Result<(String, Value)> {
        let task = args
            .get("task")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing task"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(2000) as usize;
        let run_cmd = args.get("run").and_then(|v| v.as_str());
        let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(2) as usize;

        let started = Instant::now();
        let store = Store::open(&self.root)?;
        let mut sections = Vec::new();
        let mut raw = 0;

        let ws = scout_brief::workspace_section(&self.root);
        sections.push(ws);

        if let Some(cmd) = run_cmd {
            let opts = ExecOptions {
                cwd: self.root.clone(),
                timeout: Duration::from_secs(600),
                use_cache: true,
                allow_unsafe: false,
                excerpt_budget: 1000,
            };
            let report = scout_shell::execute(Some(&store), cmd, &opts)?;
            raw += report.raw_tokens;
            sections.push(run_section(&report));
        }

        if let Some(shape_sec) = scout_code::build_type_shapes_section(
            store.conn(),
            &self.root,
            &sections,
            depth,
            budget,
        ) {
            raw += scout_pack::tokens::count(&shape_sec.items[0].text);
            sections.push(shape_sec);
        }

        let elapsed = started.elapsed().as_millis() as u64;
        let brief = assemble(task, sections, raw, budget, elapsed);
        let markdown = render_markdown(&brief);
        let json_val = serde_json::to_value(&brief)?;
        Ok((markdown, json_val))
    }

    fn tool_expand(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let lines = args.get("lines").and_then(|v| v.as_str());
        let grep = args.get("grep").and_then(|v| v.as_str());

        let store = Store::open(&self.root)?;
        let _ = store.record_handle_expand(target);
        let expanded = expand_target(&self.root, &store, target, lines, grep)?;
        let json_val = serde_json::to_value(&expanded)?;
        Ok((expanded.text, json_val))
    }

    fn tool_web_search(&self, args: &Value) -> Result<(String, Value)> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing query"))?;
        let fetch = args.get("fetch").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(2000) as usize;

        let store = Store::open(&self.root).ok();
        let search_res = scout_web::web_search(query, fetch, budget, store.as_ref())?;

        let mut md = format!(
            "## Web Search: \"{query}\" ({} hits, {} pages fetched)\n\n",
            search_res.hits.len(),
            search_res.pages.len()
        );
        for hit in &search_res.hits {
            md.push_str(&format!(
                "- [{}]({}): {}\n",
                hit.title, hit.url, hit.snippet
            ));
        }

        if !search_res.pages.is_empty() {
            md.push_str("\n### Fetched Content\n\n");
            for page in &search_res.pages {
                md.push_str(&format!(
                    "#### [{}]({})\n\n{}\n\n",
                    page.title, page.url, page.markdown
                ));
            }
        }

        let json_val = serde_json::to_value(&search_res)?;
        Ok((md, json_val))
    }

    fn tool_web_fetch(&self, args: &Value) -> Result<(String, Value)> {
        let url = args
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing url"))?;
        let query = args.get("query").and_then(|v| v.as_str());
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1200) as usize;

        let store = Store::open(&self.root).ok();
        let res = scout_web::fetch_and_extract(url, query, budget, store.as_ref())?;

        let handle_str = res.blob_handle.as_deref().unwrap_or("none");
        let header = format!(
            "## [{}]({})\n*Tokens: {} (raw: {}), Handle: {}*\n\n",
            res.title, res.url, res.reduced_token_count, res.raw_token_count, handle_str
        );
        let md = format!("{}{}", header, res.markdown);

        let json_val = serde_json::to_value(&res)?;
        Ok((md, json_val))
    }

    fn tool_recall(&self, args: &Value) -> Result<(String, Value)> {
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(500) as usize;
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let mem_store = scout_memory::MemoryStore::open_workspace(&self.root)?;
        let memories = mem_store.recall(scout_memory::RecallOptions {
            query: query.to_string(),
            scope,
            kind: None,
            limit,
            budget,
        })?;

        let mut md = format!("## Memories: \"{query}\" ({} recalled)\n\n", memories.len());
        for mem in &memories {
            let score_str = mem
                .score
                .map(|s| format!(" [score: {:.2}]", s))
                .unwrap_or_default();
            md.push_str(&format!(
                "- **{}** (scope: {}, kind: {}){}:\n  {}\n\n",
                mem.key, mem.scope, mem.kind, score_str, mem.content
            ));
        }

        let json_val = serde_json::to_value(&memories)?;
        Ok((md, json_val))
    }

    fn tool_remember(&self, args: &Value) -> Result<(String, Value)> {
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing content"))?;
        let key = args
            .get("key")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("workspace")
            .to_string();
        let kind = args
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("semantic")
            .to_string();
        let importance = args
            .get("importance")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();

        let mem_store = if scope == "global" {
            scout_memory::MemoryStore::open_global()?
        } else {
            scout_memory::MemoryStore::open_workspace(&self.root)?
        };

        let stored = mem_store.remember(scout_memory::RememberOptions {
            scope,
            kind,
            key,
            content: content.to_string(),
            tags,
            importance,
        })?;

        let text = format!(
            "Stored memory **{}** (id: {}, access_count: {})",
            stored.key, stored.id, stored.access_count
        );
        let json_val = serde_json::to_value(&stored)?;
        Ok((text, json_val))
    }

    fn tool_slice(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let var = args.get("var").and_then(|v| v.as_str());

        let (path_str, line_str) = target
            .split_once(':')
            .ok_or_else(|| anyhow!("target must be path:line"))?;
        let line_num: usize = line_str
            .parse()
            .map_err(|_| anyhow!("invalid line number"))?;
        let full_path = self.root.join(path_str);

        let slice_res = scout_code::backward_slice_file(&full_path, line_num, var)?;
        let json_val = serde_json::to_value(&slice_res)?;
        let text = format!(
            "### Sliced Function `{}` (lines {}-{} -> {} kept)\n```{}\n{}\n```",
            slice_res.function_name,
            line_num,
            line_num,
            slice_res.kept_lines_count,
            scout_core::Lang::from_path(&full_path),
            slice_res.sliced_text
        );
        Ok((text, json_val))
    }

    fn tool_impact(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(3) as usize;

        let store = Store::open(&self.root)?;
        let report =
            scout_code::analyze_impact_precise(store.conn(), &self.root, target, depth, 0.05)?;
        let md = scout_code::format_impact_markdown(&report);
        let json_val = serde_json::to_value(&report)?;
        Ok((md, json_val))
    }

    fn tool_graph(&self, args: &Value) -> Result<(String, Value)> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("cycles");
        let store = Store::open(&self.root)?;
        let scc_report = scout_code::analyze_scc(store.conn())?;

        let text = match action {
            "scc" => format!(
                "### Strongly Connected Components ({} components across {} files)\n- Circular dependency cycles detected: {}",
                scc_report.total_sccs, scc_report.total_nodes, scc_report.cycles.len()
            ),
            _ => {
                let mut out = format!(
                    "### Dependency Cycles & Topological Ordering\n- Found {} circular dependency cycles.\n",
                    scc_report.cycles.len()
                );
                for (i, c) in scc_report.cycles.iter().enumerate() {
                    out.push_str(&format!("{}. Cycle between {} files: {}\n", i + 1, c.len(), c.join(" <-> ")));
                }
                out
            }
        };
        let json_val = serde_json::to_value(&scc_report)?;
        Ok((text, json_val))
    }

    fn tool_patch(&self, args: &Value) -> Result<(String, Value)> {
        let file = args
            .get("file")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing file"))?;
        let diff = args
            .get("diff")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing diff"))?;
        let validate_ast = args
            .get("validate_ast")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);

        let full_path = self.root.join(file);
        let report = scout_code::apply_and_validate_patch(&full_path, diff, validate_ast, force)?;
        let status_text = if report.validation.valid {
            format!("Patch successfully verified and applied to `{file}`")
        } else {
            format!(
                "Patch validation rejected for `{file}`: {:?}",
                report.validation.error_message
            )
        };
        let json_val = serde_json::to_value(&report)?;
        Ok((status_text, json_val))
    }

    fn tool_contracts(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing target"))?;
        let full_path = self.root.join(target);

        let contracts = if full_path.is_file() {
            scout_code::extract_contracts_file(&full_path)?
        } else {
            Vec::new()
        };

        let mut out = format!("### Symbolic Contracts for `{target}`\n\n");
        for c in &contracts {
            out.push_str(&format!(
                "- `{}` (lines {}-{}):\n  `{}`\n",
                c.function_name, c.line_start, c.line_end, c.summary_annotation
            ));
        }
        let json_val = serde_json::to_value(&contracts)?;
        Ok((out, json_val))
    }

    fn tool_merge(&self, args: &Value) -> Result<(String, Value)> {
        let file = args
            .get("file")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing file"))?;
        let full_file = self.root.join(file);
        let ours = args.get("ours").and_then(|v| v.as_str());
        let theirs = args.get("theirs").and_then(|v| v.as_str());
        let base = args.get("base").and_then(|v| v.as_str());

        let report = if let (Some(o), Some(t)) = (ours, theirs) {
            let full_o = self.root.join(o);
            let full_t = self.root.join(t);
            if full_o.exists() && full_t.exists() {
                let full_b = if let Some(b) = base {
                    self.root.join(b)
                } else {
                    full_o.clone()
                };
                scout_code::merge_3way_files(&full_b, &full_o, &full_t, Some(&full_file))?
            } else {
                scout_code::merge_branches(&full_file, o, t, Some(&full_file), &self.root)?
            }
        } else {
            scout_code::merge_conflicted_file(&full_file)?
        };

        let summary = format!(
            "Merge `{}`: {} conflicts found, {} resolved cleanly, {} remaining.",
            report.file_path,
            report.conflicts_found,
            report.conflicts_resolved,
            report.conflicts_remaining
        );
        let json_val = serde_json::to_value(&report)?;
        Ok((summary, json_val))
    }

    fn tool_outline(&self, args: &Value) -> Result<(String, Value)> {
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: path"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;

        let store = Store::open(&self.root).ok();
        let target_path = Path::new(path_str);
        let res = scout_code::outline_target(target_path, &self.root, store.as_ref(), budget)?;

        let (text, data) = match res {
            scout_code::OutlineResult::File(f) => {
                let json_val = serde_json::to_value(&f)?;
                (f.text, json_val)
            }
            scout_code::OutlineResult::Directory(d) => {
                let json_val = serde_json::to_value(&d)?;
                (d.text, json_val)
            }
        };

        Ok((text, data))
    }

    fn tool_read(&self, args: &Value) -> Result<(String, Value)> {
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: path"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize;
        let store = Store::open(&self.root).ok();
        let res = scout_read::read_path(
            Path::new(path_str),
            &self.root,
            store.as_ref(),
            &scout_read::ReadOptions {
                budget,
                query: args.get("query").and_then(|v| v.as_str()),
                force: args.get("force").and_then(|v| v.as_bool()).unwrap_or(false),
            },
        )?;
        let data = serde_json::to_value(&res)?;
        Ok((res.text, data))
    }

    fn tool_ask(&self, args: &Value) -> Result<(String, Value)> {
        let q = args
            .get("question")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: question"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1200) as usize;
        let store = Store::open(&self.root).ok();
        let res = scout_read::ask::ask(&self.root, store.as_ref(), q, budget)?;
        let data = serde_json::to_value(&res)?;
        Ok((res.text, data))
    }

    fn tool_changes(&self, args: &Value) -> Result<(String, Value)> {
        let store = Store::open(&self.root).ok();
        let res = scout_read::changes::changes(
            &self.root,
            store.as_ref(),
            &scout_read::changes::ChangesOptions {
                rev: args.get("since").and_then(|v| v.as_str()),
                budget: args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1500) as usize,
            },
        )?;
        let data = serde_json::to_value(&res)?;
        Ok((res.text, data))
    }

    fn tool_data(&self, args: &Value) -> Result<(String, Value)> {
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

    fn tool_history(&self, args: &Value) -> Result<(String, Value)> {
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required argument: target"))?;
        let max_commits = args
            .get("max_commits")
            .and_then(|v| v.as_u64())
            .unwrap_or(10) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;

        let store = Store::open(&self.root).ok();
        let conn = store.as_ref().map(|s| s.conn());
        let report = scout_code::symbol_history(&self.root, conn, target, max_commits)?;
        let brief = scout_brief::format_history_brief(&report, budget);
        Ok((render_markdown(&brief), serde_json::to_value(&report)?))
    }

    fn tool_api(&self, args: &Value) -> Result<(String, Value)> {
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing required parameter: name"))?;
        let lang = args.get("lang").and_then(|v| v.as_str());
        let budget = args
            .get("budget")
            .and_then(|v| v.as_u64())
            .map(|b| b as usize)
            .unwrap_or(1500);

        let opts = scout_read::api::ApiLookupOptions { lang, budget };
        let res = scout_read::api::lookup_api(&self.root, name, &opts)?;
        let text = res.render(budget);
        let val = serde_json::to_value(&res)?;
        Ok((text, val))
    }

    fn tool_tx(&self, args: &Value) -> Result<(String, Value)> {
        let req: scout_core::tx::TxRequest = serde_json::from_value(args.clone())
            .or_else(|_| {
                let patches_val = args.get("patches").cloned().unwrap_or_else(|| json!([]));
                let patches: Vec<scout_core::tx::PatchOp> = serde_json::from_value(patches_val).unwrap_or_default();
                let morphs_val = args.get("morph_ops").cloned().unwrap_or_else(|| json!([]));
                let morph_ops: Vec<scout_core::tx::MorphOp> = serde_json::from_value(morphs_val).unwrap_or_default();
                let run_impacted_tests = args.get("run_impacted_tests").and_then(Value::as_bool).unwrap_or(true);
                let auto_trace_on_test_failure = args.get("auto_trace_on_test_failure").and_then(Value::as_bool).unwrap_or(true);
                let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
                let session_id = args.get("session_id").and_then(Value::as_str).map(String::from);

                Ok::<_, anyhow::Error>(scout_core::tx::TxRequest {
                    patches,
                    morph_ops,
                    auto_format: true,
                    auto_heal: true,
                    run_impacted_tests,
                    impact_config: scout_core::tx::ImpactTestConfig::default(),
                    auto_trace_on_test_failure,
                    budget,
                    session_id,
                })
            })?;
        let store = Store::open(&self.root).ok();
        let receipt = scout_shell::tx::execute_tx_in(&self.root, store.as_ref(), req)?;
        let summary = format!(
            "### Transaction Outcome: {:?}\n- Elapsed: {}ms\n- Applied Patches: {}\n- Healed Errors: {}\n\n{}",
            receipt.outcome,
            receipt.elapsed_ms,
            receipt.applied_patches,
            receipt.healed_diagnostics,
            receipt.brief.as_deref().unwrap_or("")
        );
        let val = serde_json::to_value(&receipt)?;
        Ok((summary, val))
    }

    fn tool_heal(&self, args: &Value) -> Result<(String, Value)> {
        let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        let max_iterations = args.get("max_passes").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
        let check_command = args.get("check_command").and_then(Value::as_str).map(String::from);

        let req = scout_core::heal::HealRequest {
            targets: Vec::new(),
            enabled_channels: vec![
                scout_core::heal::DiagnosticChannel::CompilerSuggestion,
                scout_core::heal::DiagnosticChannel::MissingImport,
                scout_core::heal::DiagnosticChannel::MemberTypo,
                scout_core::heal::DiagnosticChannel::Formatter,
            ],
            max_iterations,
            dry_run,
            check_command,
            session_id: None,
        };
        let store = Store::open(&self.root).ok();
        let report = scout_shell::heal::execute_heal_in(&self.root, req, store.as_ref())?;
        let summary = format!(
            "### Scout Heal Report\n- Initial errors: {}\n- Final errors: {}\n- Fixes applied: {}\n- Rolled back: {}\n- Elapsed: {}ms",
            report.initial_error_count,
            report.final_error_count,
            report.applied_fixes.len(),
            report.rolled_back,
            report.elapsed_ms
        );
        let val = serde_json::to_value(&report)?;
        Ok((summary, val))
    }

    fn tool_trace(&self, args: &Value) -> Result<(String, Value)> {
        let target_spec = args
            .get("target_spec")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing target_spec"))?;
        let test_command = args.get("test_command").and_then(Value::as_str).unwrap_or("cargo test");
        let timeout_secs = args.get("timeout_secs").and_then(|v| v.as_u64()).unwrap_or(30);

        let opts = scout_shell::trace_runner::TraceOptions {
            cwd: self.root.clone(),
            timeout: std::time::Duration::from_secs(timeout_secs),
            max_events: scout_shell::trace_runner::MAX_TRACE_EVENTS,
        };
        let timeline = scout_shell::trace_runner::TraceRunner::run_trace(target_spec, test_command, &opts)?;
        let summary = format!(
            "### Ephemeral Trace Timeline: {}\n- Events collected: {}\n- Anomalies detected: {}\n- Truncated: {}\n\n{}",
            timeline.target_function,
            timeline.events.len(),
            timeline.anomalies.len(),
            timeline.truncated,
            timeline.to_markdown_table()
        );
        let val = serde_json::to_value(&timeline)?;
        Ok((summary, val))
    }

    fn tool_bisect(&self, args: &Value) -> Result<(String, Value)> {
        let test_name = args
            .get("test_name")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing test_name"))?;
        let good_rev = args.get("good_rev").and_then(Value::as_str).unwrap_or("HEAD~30");

        let opts = scout_shell::bisect::BisectOptions {
            cwd: self.root.clone(),
            good_rev: good_rev.to_string(),
            ..Default::default()
        };
        let report = scout_shell::bisect::run_bisect(test_name, &opts)?;
        let summary = report.to_markdown();
        let val = serde_json::to_value(&report)?;
        Ok((summary, val))
    }

    fn tool_test_gen(&self, args: &Value) -> Result<(String, Value)> {
        let target_spec = args
            .get("target_spec")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing target_spec"))?;
        let capture_golden = args.get("capture_golden").and_then(Value::as_bool).unwrap_or(false);
        let write_to_disk = args.get("write_to_disk").and_then(Value::as_bool).unwrap_or(false);

        let res = scout_code::test_gen::generate_tests(target_spec, capture_golden, write_to_disk)?;
        let summary = format!(
            "### Generated Unit Tests for {}\n- Boundary Test Cases: {}\n- Written to disk: {}\n\n```rust\n{}\n```",
            res.function_name,
            res.boundary_values.len(),
            res.applied_to_disk,
            res.test_code
        );
        let val = serde_json::to_value(&res)?;
        Ok((summary, val))
    }

    fn tool_fuzz_smoke(&self, args: &Value) -> Result<(String, Value)> {
        let target_spec = args
            .get("target_spec")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing target_spec"))?;
        let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(50);

        let _opts = scout_shell::fuzz_smoke::FuzzOptions {
            cwd: self.root.clone(),
            per_case_timeout: std::time::Duration::from_millis(timeout_ms),
            overall_timeout: std::time::Duration::from_millis(10000),
        };
        let report = scout_shell::fuzz_smoke::execute_fuzz_smoke(target_spec)?;
        let summary = report.to_markdown();
        let val = serde_json::to_value(&report)?;
        Ok((summary, val))
    }

    fn tool_morph(&self, args: &Value) -> Result<(String, Value)> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("add_param");
        let op = match action {
            "add_param" => {
                let symbol = args.get("symbol").and_then(Value::as_str).unwrap_or("").to_string();
                let param_name = args.get("param_name").and_then(Value::as_str).unwrap_or("new_param").to_string();
                let param_type = args.get("param_type").and_then(Value::as_str).unwrap_or("String").to_string();
                let default_value = args.get("default_value").and_then(Value::as_str).unwrap_or("Default::default()").to_string();
                scout_core::tx::MorphOp::AddParam {
                    symbol,
                    decl: format!("{}: {}", param_name, param_type),
                    call_arg: default_value,
                    pos: scout_core::tx::ParamPosition::Last,
                }
            }
            "remove_param" => {
                let symbol = args.get("symbol").and_then(Value::as_str).unwrap_or("").to_string();
                let param_name = args.get("param_name").and_then(Value::as_str).unwrap_or("").to_string();
                scout_core::tx::MorphOp::RmParam {
                    symbol,
                    param_name,
                }
            }
            "extract_fn" => {
                let file_path = PathBuf::from(args.get("file_path").and_then(Value::as_str).unwrap_or(""));
                let start_line = args.get("start_line").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
                let end_line = args.get("end_line").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
                let function_name = args.get("function_name").and_then(Value::as_str).unwrap_or("extracted_fn").to_string();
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

    fn tool_mimic(&self, args: &Value) -> Result<(String, Value)> {
        let from = args
            .get("from")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'from' symbol"))?;
        let to = args
            .get("to")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing 'to' symbol"))?;
        let scope_str = args.get("scope").and_then(Value::as_str).unwrap_or(".");
        let scope_path = self.root.join(scope_str);

        let res = scout_code::mimic::clone_pattern(from, to, &scope_path)?;
        let summary = format!(
            "### Mimic Pattern Cloning: {} -> {}\n- Files created: {}\n- Stubs to fill: {}\n- Summary: {}",
            from,
            to,
            res.created_files.len(),
            res.fill_stubs.len(),
            res.summary
        );
        let val = serde_json::to_value(&res)?;
        Ok((summary, val))
    }

    fn tool_mock_gen(&self, args: &Value) -> Result<(String, Value)> {
        let symbol = args
            .get("symbol")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing symbol"))?;
        let source_file_path = args.get("source_file").and_then(Value::as_str).map(|s| self.root.join(s));
        let out_file_path = args.get("out_file").and_then(Value::as_str).map(|s| self.root.join(s));

        let res = scout_code::mock_gen::generate_fake(symbol, source_file_path.as_deref(), out_file_path.as_deref())?;
        let summary = format!(
            "### Generated Fake for `{}`\n- Methods mocked: {}\n- Output written: {}\n\n```rust\n{}\n```",
            res.fake_struct_name,
            res.methods_mocked.len(),
            res.out_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "stdout".to_string()),
            res.code
        );
        let val = serde_json::to_value(&res)?;
        Ok((summary, val))
    }

    fn tool_quality(&self, args: &Value) -> Result<(String, Value)> {
        let subcommand = args
            .get("subcommand")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing subcommand (perf, semver, dead)"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(800) as usize;

        match subcommand {
            "perf" => {
                let changed = args.get("changed").and_then(Value::as_bool).unwrap_or(false);
                let report = scout_code::perf_check::check_workspace(&self.root, changed)?;
                let text = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((text, val))
            }
            "semver" => {
                let since = args.get("since").and_then(Value::as_str);
                let report = scout_code::semver::check_semver(&self.root, since)?;
                let text = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((text, val))
            }
            "dead" => {
                let clean = args.get("clean").and_then(Value::as_bool).unwrap_or(false);
                let report = if clean {
                    scout_code::dead::clean_dead_code(&self.root)?
                } else {
                    scout_code::dead::scan_dead_code(&self.root)?
                };
                let text = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((text, val))
            }
            other => Err(anyhow!("unknown quality subcommand: '{other}'")),
        }
    }

    fn tool_hotspot(&self, args: &Value) -> Result<(String, Value)> {
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(600) as usize;

        let hotspots = scout_data::hotspot::compute_hotspots(&self.root, limit)?;
        let report = scout_data::hotspot::HotspotReport {
            top_hotspots: hotspots,
            coupling_alerts: Vec::new(),
        };
        let text = report.render(budget);
        let val = serde_json::to_value(&report)?;
        Ok((text, val))
    }

    fn tool_vision(&self, args: &Value) -> Result<(String, Value)> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing action"))?;
        let path_str = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing path"))?;
        let full_path = self.root.join(path_str);

        match action {
            "dhash" => {
                let img = image::open(&full_path)?;
                let hash = scout_vision::compute_dhash(&img);
                let summary = format!("### 64-bit dHash\n- Image: {}\n- Hash: `0x{:016x}`", path_str, hash);
                Ok((summary, json!({ "dhash": format!("0x{:016x}", hash), "dhash_u64": hash })))
            }
            "snap" => {
                let img = image::open(&full_path)?;
                let prov_str = args.get("provider").and_then(Value::as_str).unwrap_or("openai");
                let provider = match prov_str {
                    "anthropic" => scout_vision::VisionProvider::Anthropic,
                    "gemini" => scout_vision::VisionProvider::Gemini,
                    _ => scout_vision::VisionProvider::OpenAi,
                };
                let (_fitted, report) = scout_vision::snap_to_provider_grid(&img, provider, 2);
                let summary = format!(
                    "### Vision Tile Snapping ({})\n- Original: {}x{}\n- Fitted: {}x{}\n- Tokens Before: {}\n- Tokens After: {}\n- Savings: {:.1}%",
                    prov_str,
                    report.original_dims.0, report.original_dims.1,
                    report.fitted_dims.0, report.fitted_dims.1,
                    report.estimated_tokens_before, report.estimated_tokens_after,
                    if report.estimated_tokens_before > 0 {
                        100.0 * (1.0 - (report.estimated_tokens_after as f64 / report.estimated_tokens_before as f64))
                    } else {
                        0.0
                    }
                );
                Ok((summary, serde_json::to_value(&report)?))
            }
            "diff" => {
                let second_path_str = args
                    .get("second_path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("missing second_path for diff"))?;
                let second_full = self.root.join(second_path_str);
                let expected = image::open(&full_path)?;
                let actual = image::open(&second_full)?;
                let crop = args.get("crop_delta").and_then(Value::as_bool).unwrap_or(true);
                let (_diff_img, stats) = scout_vision::visual_diff(&expected, &actual, crop);
                let summary = format!(
                    "### Visual Regression Diff\n- Image A: {}\n- Image B: {}\n- Mismatched pixels: {}\n- Mismatch %: {:.2}%\n- Bounding box: {:?}",
                    path_str, second_path_str, stats.mismatched_pixels, stats.mismatch_percentage, stats.bounding_box
                );
                Ok((summary, serde_json::to_value(&stats)?))
            }
            "keyframes" | "filmstrip" => {
                let frames = vec![image::open(&full_path)?];
                let max_frames = args.get("max_frames").and_then(|v| v.as_u64()).unwrap_or(6) as usize;
                let kfs = scout_vision::extract_keyframes(&frames, max_frames);
                let summary = format!(
                    "### Keyframes Extraction\n- Source: {}\n- Extracted keyframes: {}",
                    path_str, kfs.len()
                );
                Ok((summary, json!({ "extracted_count": kfs.len() })))
            }
            other => Err(anyhow!("unsupported vision action: '{other}'")),
        }
    }

    fn tool_db_env(&self, args: &Value) -> Result<(String, Value)> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing action (db_schema, db_audit, env_drift, bridge)"))?;
        let budget = args.get("budget").and_then(|v| v.as_u64()).unwrap_or(600) as usize;

        match action {
            "db_schema" => {
                let tables = scout_data::db::introspect_schema(&self.root)?;
                let mut lines = vec!["### Database Schema".to_string()];
                for (name, schema) in &tables {
                    lines.push(format!("- **Table `{}`**: {} columns, {} foreign keys", name, schema.columns.len(), schema.foreign_keys.len()));
                }
                let summary = lines.join("\n");
                let val = serde_json::to_value(&tables)?;
                Ok((summary, val))
            }
            "db_audit" => {
                let audit = scout_data::db::audit_database(&self.root)?;
                let summary = audit.render(budget);
                let val = serde_json::to_value(&audit)?;
                Ok((summary, val))
            }
            "env_drift" => {
                let report = scout_data::env::check_env_drift(&self.root)?;
                let summary = report.render(budget);
                let val = serde_json::to_value(&report)?;
                Ok((summary, val))
            }
            "bridge" => {
                let mut store = Store::open(&self.root)?;
                let report = scout_code::bridge::scan_and_sync_polyglot_bridges(&self.root, &mut store, &[], &[])?;
                let summary = format!(
                    "### Polyglot Bridge Analysis\n- Matched pairs: {}\n- Unmatched backend routes: {}\n- Unmatched frontend calls: {}\n- DTO warnings: {}",
                    report.matched_bridges.len(),
                    report.unmatched_backend_routes.len(),
                    report.unmatched_frontend_calls.len(),
                    report.dto_drift_warnings.len()
                );
                let val = serde_json::to_value(&report)?;
                Ok((summary, val))
            }
            other => Err(anyhow!("unsupported db_env action: '{other}'")),
        }
    }
}
