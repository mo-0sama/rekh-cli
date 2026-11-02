//! Optional language-server precision for impact analysis (Cargo feature `lsp`).
//!
//! The tree-sitter reference table matches callers by *name*, so two unrelated functions called
//! `process` look like one symbol. When a language server for the target's language is installed,
//! `textDocument/references` gives exact call sites, and [`refine_direct_callers`] uses them to
//! drop the false positives and add the callers tree-sitter missed.
//!
//! Every failure (no server, bad reply, crash, timeout) returns an error that callers treat as
//! "keep the tree-sitter result". The whole exchange has one hard deadline, 2 s by default
//! (`SCOUT_LSP_TIMEOUT_MS` overrides it).
//!
//! Environment: `SCOUT_LSP=0` disables the feature at runtime; `SCOUT_LSP_CMD` replaces the
//! default server command (whitespace-separated program and arguments).

use crate::impact::{blast_grade, DependentItem, ImpactReport};
use anyhow::{anyhow, bail, Context, Result};
use rusqlite::{params, Connection};
use scout_core::Lang;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

/// Default timeout, or `SCOUT_LSP_TIMEOUT_MS` when set.
pub fn timeout_from_env() -> Duration {
    scout_core::paths::env_var("SCOUT_LSP_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_TIMEOUT)
}

fn default_server(lang: Lang) -> Option<&'static [&'static str]> {
    Some(match lang {
        Lang::Rust => &["rust-analyzer"],
        Lang::Python => &["pyright-langserver", "--stdio"],
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            &["typescript-language-server", "--stdio"]
        }
        Lang::Go => &["gopls"],
        Lang::C | Lang::Cpp => &["clangd"],
        Lang::Java => &["jdtls"],
        Lang::CSharp => &["csharp-ls"],
        Lang::Ruby => &["solargraph", "stdio"],
        Lang::Php => &["intelephense", "--stdio"],
        Lang::Kotlin => &["kotlin-language-server"],
        Lang::Other => return None,
    })
}

fn program_on_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

/// The server command to use for `lang`, or `None` when LSP is disabled or no server is installed.
pub fn server_command(lang: Lang) -> Option<Vec<String>> {
    if scout_core::paths::env_var("SCOUT_LSP").is_ok_and(|v| v == "0") {
        return None;
    }
    if let Ok(custom) = scout_core::paths::env_var("SCOUT_LSP_CMD") {
        let cmd: Vec<String> = custom.split_whitespace().map(str::to_string).collect();
        return (!cmd.is_empty()).then_some(cmd);
    }
    let cmd = default_server(lang)?;
    program_on_path(cmd[0]).then(|| cmd.iter().map(|s| s.to_string()).collect())
}

/// A minimal blocking LSP client over a child process's stdio.
pub struct LspClient {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    next_id: i64,
}

impl LspClient {
    pub fn start(cmd: &[String], root: &Path, deadline: Instant) -> Result<Self> {
        let (program, args) = cmd
            .split_first()
            .ok_or_else(|| anyhow!("empty LSP command"))?;
        let mut child = Command::new(program)
            .args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to start language server `{program}`"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("no server stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("no server stdout"))?;

        // A reader thread decodes framed messages so the main thread can wait with a timeout.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut len = None;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                    let line = line.trim();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse::<usize>().ok();
                    }
                }
                let Some(len) = len else { return };
                let mut body = vec![0u8; len];
                if reader.read_exact(&mut body).is_err() {
                    return;
                }
                if let Ok(msg) = serde_json::from_slice::<Value>(&body) {
                    if tx.send(msg).is_err() {
                        return;
                    }
                }
            }
        });

        let mut client = LspClient {
            child,
            stdin,
            rx,
            next_id: 0,
        };
        let root_uri = path_to_uri(root);
        client.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "capabilities": { "textDocument": { "references": {} } },
                "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }],
            }),
            deadline,
        )?;
        client.notify("initialized", json!({}))?;
        Ok(client)
    }

    fn send(&mut self, msg: &Value) -> Result<()> {
        let body = serde_json::to_vec(msg)?;
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len())?;
        self.stdin.write_all(&body)?;
        self.stdin.flush()?;
        Ok(())
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| anyhow!("language server timed out on {method}"))?;
            let msg = self
                .rx
                .recv_timeout(remaining)
                .map_err(|_| anyhow!("language server timed out or exited during {method}"))?;

            // A request *from* the server (it has both `method` and `id`): answer with null so
            // servers that wait on e.g. progress registration don't stall.
            if msg.get("method").is_some() {
                if let Some(req_id) = msg.get("id") {
                    self.send(&json!({ "jsonrpc": "2.0", "id": req_id, "result": null }))?;
                }
                continue;
            }
            if msg.get("id").and_then(Value::as_i64) == Some(id) {
                if let Some(err) = msg.get("error") {
                    bail!("language server error on {method}: {err}");
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    /// Exact reference locations as `(workspace-relative path, 1-based line)`.
    pub fn references(
        &mut self,
        root: &Path,
        rel_path: &str,
        text: &str,
        line0: u32,
        col0: u32,
        deadline: Instant,
    ) -> Result<Vec<(String, u32)>> {
        let uri = path_to_uri(&root.join(rel_path));
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri, "languageId": "", "version": 1, "text": text } }),
        )?;
        let result = self.request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line0, "character": col0 },
                "context": { "includeDeclaration": false },
            }),
            deadline,
        )?;

        let locations = result
            .as_array()
            .ok_or_else(|| anyhow!("references reply was not a list"))?;
        // An empty list usually means the server is still indexing; it is not evidence that
        // there are no callers, so refuse to treat it as authoritative.
        if locations.is_empty() {
            anyhow::bail!("language server returned no references (still indexing?)");
        }
        // URIs are compared in decoded form.
        let root_prefix = format!("file://{}", root.to_string_lossy().replace('\\', "/"));
        let mut out = Vec::new();
        for loc in locations {
            let (Some(uri), Some(line)) = (
                loc.get("uri").and_then(Value::as_str),
                loc.pointer("/range/start/line").and_then(Value::as_u64),
            ) else {
                continue;
            };
            let uri = percent_decode(uri);
            let rel = uri
                .strip_prefix(&root_prefix)
                .map(|p| p.trim_start_matches('/').to_string())
                .unwrap_or_else(|| uri.trim_start_matches("file://").to_string());
            out.push((rel, line as u32 + 1));
        }
        Ok(out)
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn path_to_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decode `%XX` escapes.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Ask `cmd` for the references to `name`, defined at 1-based `line1` of `rel_path`.
pub fn references_for(
    cmd: &[String],
    root: &Path,
    rel_path: &str,
    line1: u32,
    name: &str,
    timeout: Duration,
) -> Result<Vec<(String, u32)>> {
    let deadline = Instant::now() + timeout;
    let text = std::fs::read_to_string(root.join(rel_path))
        .with_context(|| format!("cannot read {rel_path}"))?;
    let line0 = line1.saturating_sub(1);
    let line_text = text
        .lines()
        .nth(line0 as usize)
        .ok_or_else(|| anyhow!("{rel_path} has no line {line1}"))?;
    let byte_col = line_text
        .find(name)
        .ok_or_else(|| anyhow!("`{name}` not found on {rel_path}:{line1}"))?;
    // LSP columns are UTF-16 code units.
    let col0 = line_text[..byte_col].encode_utf16().count() as u32;

    let mut client = LspClient::start(cmd, root, deadline)?;
    client.references(root, rel_path, &text, line0, col0, deadline)
}

/// Replace the depth-1 callers in `report` with the language server's exact references.
///
/// Returns `Ok(true)` when the report was refined. Any error leaves `report` untouched, so the
/// caller keeps the tree-sitter result. `cmd` is the server command (see [`server_command`]).
pub fn refine_direct_callers_with(
    conn: &Connection,
    root: &Path,
    report: &mut ImpactReport,
    cmd: &[String],
    timeout: Duration,
) -> Result<bool> {
    let target_path = report
        .target_path
        .clone()
        .ok_or_else(|| anyhow!("impact target has no definition file"))?;
    let (name, line_start): (String, u32) = conn
        .query_row(
            "SELECT name, line_start FROM symbols WHERE path = ?1 AND name = ?2
             ORDER BY line_start LIMIT 1",
            params![target_path, report.target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .context("target symbol is not defined in its file (file targets are not refined)")?;

    let exact = references_for(cmd, root, &target_path, line_start, &name, timeout)?;
    let exact_set: HashSet<(String, u32)> = exact.iter().cloned().collect();

    // Keep tree-sitter depth-1 callers the server confirms; drop the rest (name collisions).
    let mut confirmed: HashSet<(String, u32)> = HashSet::new();
    report.upstream_dependents.retain_mut(|d| {
        if d.depth != 1 {
            return true;
        }
        if exact_set.contains(&(d.path.clone(), d.line)) {
            d.confidence = 1.0;
            confirmed.insert((d.path.clone(), d.line));
            true
        } else {
            false
        }
    });
    // Add exact callers tree-sitter missed (outside the defining file, like analyze_impact).
    for (path, line) in exact {
        if path == target_path || confirmed.contains(&(path.clone(), line)) {
            continue;
        }
        let is_test =
            path.contains("/tests/") || path.contains("test") || path.ends_with("_test.go");
        report.upstream_dependents.push(DependentItem {
            path,
            symbol: Some(name.clone()),
            line,
            depth: 1,
            confidence: 1.0,
            is_test,
        });
    }

    let tests: HashSet<&str> = report
        .upstream_dependents
        .iter()
        .filter(|d| d.is_test)
        .map(|d| d.path.as_str())
        .collect();
    report.affected_tests_count = tests.len();
    report.direct_callers_count = report
        .upstream_dependents
        .iter()
        .filter(|d| d.depth == 1 && !d.is_test)
        .count();
    report.transitive_callers_count = report
        .upstream_dependents
        .iter()
        .filter(|d| d.depth > 1 && !d.is_test)
        .count();
    let mut affected: Vec<String> = tests.into_iter().map(str::to_string).collect();
    affected.sort();
    report.affected_tests = affected;

    let total = report.direct_callers_count
        + report.transitive_callers_count * 2
        + report.affected_tests_count;
    report.blast_radius_grade = blast_grade(total).to_string();
    report.summary = format!(
        "Editing '{}' directly impacts {} callers, {} transitive dependents across {} test fixtures (Blast Radius: {}; direct callers confirmed by language server)",
        report.target,
        report.direct_callers_count,
        report.transitive_callers_count,
        report.affected_tests_count,
        report.blast_radius_grade
    );
    Ok(true)
}

/// Refine with the default server for the target's language, if one is installed.
/// All failures are swallowed: the tree-sitter report is already a valid answer.
pub fn refine_direct_callers(conn: &Connection, root: &Path, report: &mut ImpactReport) {
    let Some(path) = report.target_path.as_deref() else {
        return;
    };
    let lang = Lang::from_path(Path::new(path));
    let Some(cmd) = server_command(lang) else {
        return;
    };
    // `report` is only mutated after a successful reply, so an error leaves it as it was.
    let _ = refine_direct_callers_with(conn, root, report, &cmd, timeout_from_env());
}

#[cfg(test)]
mod uri_tests {
    use super::*;

    #[test]
    fn uri_round_trips_spaces_and_unicode() {
        let uri = path_to_uri(Path::new("/tmp/my proj/é.rs"));
        assert!(uri.starts_with("file:///tmp/my%20proj/"), "{uri}");
        assert_eq!(percent_decode(&uri), "file:///tmp/my proj/é.rs");
    }
}
