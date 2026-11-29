use crate::service::EngineService;
use crate::socket_path;
use anyhow::{anyhow, Result};
use rekh_code::{ExpandedContent, RepoMap};
use rekh_core::Brief;
use rekh_index::RefreshStats;
use rekh_search::SearchResult;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub struct DaemonClient {
    root: PathBuf,
    stream: Mutex<(BufReader<UnixStream>, UnixStream)>,
}

impl DaemonClient {
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn default_workspace_path<'a>(&'a self, explicit: Option<&'a str>) -> Option<&'a str> {
        explicit.or_else(|| {
            if rekh_store::find_git_worktree_main_root(&self.root).is_some() {
                self.root.to_str()
            } else {
                None
            }
        })
    }

    pub fn connect(root: &Path, _timeout: Duration) -> Option<Self> {
        let sock = socket_path(root);
        if !sock.exists() {
            return None;
        }

        // On Unix, connect to UDS
        let stream = UnixStream::connect(&sock).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let reader = BufReader::new(stream.try_clone().ok()?);
        Some(Self {
            root: root.to_path_buf(),
            stream: Mutex::new((reader, stream)),
        })
    }

    fn rpc_call(&self, method: &str, params: Value) -> Result<Value> {
        let mut guard = self.stream.lock().map_err(|_| anyhow!("lock error"))?;
        let (ref mut reader, ref mut writer) = *guard;

        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });

        let mut payload = serde_json::to_string(&req)?;
        payload.push('\n');
        writer.write_all(payload.as_bytes())?;
        writer.flush()?;

        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            return Err(anyhow!("daemon disconnected"));
        }

        let resp: Value = serde_json::from_str(&line)?;
        if let Some(err) = resp.get("error") {
            return Err(anyhow!("daemon rpc error: {err}"));
        }

        resp.get("result")
            .cloned()
            .ok_or_else(|| anyhow!("missing result in daemon response"))
    }

    pub fn shutdown(&self) -> Result<()> {
        let _ = self.rpc_call("shutdown", json!({}));
        Ok(())
    }

    pub fn slice(&self, target: &str, var: Option<&str>) -> Result<Value> {
        self.rpc_call("slice", json!({ "target": target, "var": var }))
    }

    pub fn impact(&self, target: &str, depth: usize) -> Result<Value> {
        self.rpc_call("impact", json!({ "target": target, "depth": depth }))
    }

    pub fn graph(&self, action: &str) -> Result<Value> {
        self.rpc_call("graph", json!({ "action": action }))
    }

    pub fn patch(&self, file: &str, diff: &str, validate_ast: bool) -> Result<Value> {
        self.rpc_call(
            "patch",
            json!({ "file": file, "diff": diff, "validate_ast": validate_ast }),
        )
    }

    pub fn contracts(&self, target: &str) -> Result<Value> {
        self.rpc_call("contracts", json!({ "target": target }))
    }

    pub fn get_warm_diagnostics(
        &self,
        ttl_secs: u64,
    ) -> Result<Option<Vec<rekh_core::Diagnostic>>> {
        let res = self.rpc_call("shadow.warm_diagnostics", json!({ "ttl_secs": ttl_secs }))?;
        if let Some(diags_val) = res.get("diagnostics") {
            if !diags_val.is_null() {
                let diags: Vec<rekh_core::Diagnostic> = serde_json::from_value(diags_val.clone())?;
                return Ok(Some(diags));
            }
        }
        Ok(None)
    }
}

impl EngineService for DaemonClient {
    fn search_scoped(
        &self,
        query: &str,
        limit: usize,
        budget: usize,
        regex: bool,
        scope: Option<&str>,
    ) -> Result<SearchResult> {
        let res = self.rpc_call(
            "search",
            json!({
                "query": query,
                "limit": limit,
                "budget": budget,
                "regex": regex,
                "scope": scope,
            }),
        )?;
        Ok(serde_json::from_value(res)?)
    }

    fn map_scoped(
        &self,
        budget: usize,
        focus: Option<&str>,
        contracts: bool,
        scope: Option<&str>,
    ) -> Result<RepoMap> {
        self.map_with_workspace(budget, focus, contracts, scope, None)
    }

    fn map_with_workspace(
        &self,
        budget: usize,
        focus: Option<&str>,
        contracts: bool,
        scope: Option<&str>,
        workspace_path: Option<&str>,
    ) -> Result<RepoMap> {
        let ws = self.default_workspace_path(workspace_path);
        let res = self.rpc_call(
            "map",
            json!({
                "budget": budget,
                "focus": focus,
                "contracts": contracts,
                "scope": scope,
                "workspace_path": ws,
            }),
        )?;
        Ok(serde_json::from_value(res)?)
    }

    fn expand(
        &self,
        target: &str,
        lines: Option<&str>,
        grep: Option<&str>,
    ) -> Result<ExpandedContent> {
        let res = self.rpc_call(
            "expand",
            json!({
                "target": target,
                "lines": lines,
                "grep": grep,
            }),
        )?;
        Ok(serde_json::from_value(res)?)
    }

    fn brief(&self, task: &str, budget: usize, run_cmd: Option<&str>) -> Result<Brief> {
        self.brief_with_workspace(task, budget, run_cmd, None)
    }

    fn brief_with_workspace(
        &self,
        task: &str,
        budget: usize,
        run_cmd: Option<&str>,
        workspace_path: Option<&str>,
    ) -> Result<Brief> {
        let ws = self.default_workspace_path(workspace_path);
        let res = self.rpc_call(
            "brief",
            json!({
                "task": task,
                "budget": budget,
                "run": run_cmd,
                "workspace_path": ws,
            }),
        )?;
        Ok(serde_json::from_value(res)?)
    }

    fn refresh(&self) -> Result<RefreshStats> {
        self.refresh_with_workspace(None)
    }

    fn refresh_with_workspace(&self, workspace_path: Option<&str>) -> Result<RefreshStats> {
        let ws = self.default_workspace_path(workspace_path);
        let res = self.rpc_call(
            "index.refresh",
            json!({
                "workspace_path": ws,
            }),
        )?;
        Ok(serde_json::from_value(res)?)
    }

    fn ping(&self) -> Result<bool> {
        let res = self.rpc_call("ping", json!({}))?;
        Ok(res.get("pong").and_then(|v| v.as_bool()).unwrap_or(true))
    }
}
