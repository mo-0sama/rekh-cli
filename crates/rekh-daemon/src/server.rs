use crate::shadow::ShadowRunner;
use crate::socket_path;
use anyhow::{anyhow, Result};
use notify::{Event, RecursiveMode, Watcher};
use rekh_brief::{assemble, run_section, workspace_section};
use rekh_code::{expand_target, index_code, RefGraph};
use rekh_index::{Index, RefreshStats};
use rekh_search::LexicalIndex;
use rekh_shell::{execute, ExecOptions};
use rekh_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

pub struct DaemonServer {
    root: PathBuf,
    store: Arc<Mutex<Store>>,
    index: Arc<Mutex<Index>>,
    lexical: Arc<RwLock<LexicalIndex>>,
    graph: Arc<RwLock<RefGraph>>,
    shadow: Arc<ShadowRunner>,
    shutdown_flag: Arc<AtomicBool>,
}

impl DaemonServer {
    pub fn new(root: PathBuf) -> Result<Self> {
        let store_inst = Store::open(&root)?;
        let graph_inst = RefGraph::build(store_inst.conn())?;
        let lexical_inst = LexicalIndex::open_or_create(&root)?;
        let shadow = Arc::new(ShadowRunner::new(&root));
        let store = Arc::new(Mutex::new(store_inst));
        let index = Arc::new(Mutex::new(Index::open(&root)?));
        let lexical = Arc::new(RwLock::new(lexical_inst));
        let graph = Arc::new(RwLock::new(graph_inst));

        // Warm up BPE vocabulary in daemon memory
        let _ = rekh_pack::tokens::count("warmup");

        Ok(Self {
            root,
            store,
            index,
            lexical,
            graph,
            shadow,
            shutdown_flag: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn shadow(&self) -> Arc<ShadowRunner> {
        self.shadow.clone()
    }

    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        self.shutdown_flag.clone()
    }

    pub fn refresh_all(&self) -> Result<RefreshStats> {
        let stats = {
            let idx = self.index.lock().expect("lock poisoned");
            idx.refresh()?
        };
        let s = self.store.lock().expect("lock poisoned");
        let needs_code = stats.added > 0
            || stats.changed > 0
            || stats.removed > 0
            || {
                let count: i64 = s
                    .conn()
                    .query_row("SELECT count(*) FROM symbols", [], |r| r.get(0))
                    .unwrap_or(0);
                count == 0 && stats.total_files > 0
            }
            || (stats.total_files > 0 && rekh_search::LexicalIndex::tokenizer_stale(&self.root));
        if needs_code {
            index_code(&s, &self.root)?;
            {
                let lex = self.lexical.write().expect("lock poisoned");
                lex.build_index(&s, &self.root)?;
            }

            let new_graph = RefGraph::build(s.conn())?;
            {
                let mut g = self.graph.write().expect("lock poisoned");
                *g = new_graph;
            }
        }

        Ok(stats)
    }

    pub fn start_watcher(&self) -> Result<()> {
        let root = self.root.clone();
        let store = self.store.clone();
        let index = self.index.clone();
        let lexical = self.lexical.clone();
        let graph = self.graph.clone();
        let shadow = self.shadow.clone();
        let shutdown = self.shutdown_flag.clone();

        thread::spawn(move || {
            let (tx, rx) = channel::<notify::Result<Event>>();
            let mut watcher = match notify::recommended_watcher(move |res| {
                let _ = tx.send(res);
            }) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("Warning: daemon file watcher initialization failed: {e:#}");
                    return;
                }
            };

            if let Err(e) = watcher.watch(&root, RecursiveMode::Recursive) {
                eprintln!("Warning: daemon watcher failed to watch root: {e:#}");
                return;
            }

            // Keep watcher alive in this thread
            let _watcher = watcher;
            let debounce = Duration::from_millis(150);

            while !shutdown.load(Ordering::Relaxed) {
                // Wait for an event with timeout
                if let Ok(Ok(event)) = rx.recv_timeout(Duration::from_millis(500)) {
                    // Check if event is relevant (not in .git, .rekh, target, etc.)
                    let is_noise = event.paths.iter().any(|p| {
                        let s = p.to_string_lossy();
                        s.contains("/.git/")
                            || s.contains("/.rekh/")
                            || s.contains("/.rekh/")
                            || s.contains("/target/")
                            || s.contains("/bin/")
                            || s.contains("/obj/")
                            || s.contains("/node_modules/")
                    });
                    if is_noise {
                        continue;
                    }

                    // Drain additional events arriving within debounce window
                    let deadline = Instant::now() + debounce;
                    while Instant::now() < deadline {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if let Ok(Ok(_)) = rx.recv_timeout(remaining) {
                            // continue draining
                        }
                    }

                    // Sync changed files to shadow workspace and run background speculative check
                    let changed_paths = event.paths.clone();
                    let shadow_c = shadow.clone();
                    let root_c = root.clone();
                    thread::spawn(move || {
                        let _ = shadow_c.sync_changed_files(&changed_paths);
                        if let Ok(cache) = crate::speculative::run_speculative_cycle(
                            &root_c,
                            &shadow_c.shadow_root,
                            &changed_paths,
                        ) {
                            shadow_c.set_warm_diagnostics(cache.diagnostics);
                        } else {
                            let check_cmd = if root_c.join("Cargo.toml").exists() {
                                Some("cargo check")
                            } else if root_c.join("package.json").exists() {
                                Some("npm test")
                            } else {
                                None
                            };
                            if let Some(cmd) = check_cmd {
                                let _ = shadow_c.run_speculative_check(cmd);
                            }
                        }
                    });

                    // Trigger refresh
                    let mut needs_code = false;
                    if let Ok(idx) = index.lock() {
                        if let Ok(st) = idx.refresh() {
                            if st.added > 0 || st.changed > 0 || st.removed > 0 {
                                needs_code = true;
                            }
                        }
                    }
                    if needs_code {
                        if let Ok(s) = store.lock() {
                            let _ = index_code(&s, &root);
                            if let Ok(lex) = lexical.write() {
                                let _ = lex.build_index(&s, &root);
                            }
                            if let Ok(new_graph) = RefGraph::build(s.conn()) {
                                if let Ok(mut g) = graph.write() {
                                    *g = new_graph;
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(())
    }

    pub fn run(&self) -> Result<()> {
        let sock_path = socket_path(&self.root);
        if sock_path.exists() {
            let _ = fs::remove_file(&sock_path);
        }
        if let Some(parent) = sock_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let listener = UnixListener::bind(&sock_path)?;
        listener.set_nonblocking(true)?;

        self.start_watcher()?;

        use std::os::unix::io::AsRawFd;
        let mut pfd = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };

        while !self.shutdown_flag.load(Ordering::Relaxed) {
            let ret = unsafe { libc::poll(&mut pfd, 1, 100) };
            if ret > 0 && (pfd.revents & libc::POLLIN) != 0 {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
                        let root = self.root.clone();
                        let store = self.store.clone();
                        let index = self.index.clone();
                        let lexical = self.lexical.clone();
                        let graph = self.graph.clone();
                        let shadow = self.shadow.clone();
                        let shutdown = self.shutdown_flag.clone();

                        thread::spawn(move || {
                            let _ = handle_connection(
                                stream,
                                &ConnState {
                                    root: &root,
                                    store: &store,
                                    index: &index,
                                    lexical: &lexical,
                                    graph: &graph,
                                    shadow: &shadow,
                                    shutdown: &shutdown,
                                },
                            );
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        return Err(anyhow!("listener error: {e}"));
                    }
                }
            }
        }

        let _ = fs::remove_file(&sock_path);
        Ok(())
    }
}

/// Engine components shared by every client connection.
struct ConnState<'a> {
    root: &'a Path,
    store: &'a Mutex<Store>,
    index: &'a Mutex<Index>,
    lexical: &'a RwLock<LexicalIndex>,
    graph: &'a RwLock<RefGraph>,
    shadow: &'a Arc<ShadowRunner>,
    shutdown: &'a AtomicBool,
}

fn handle_connection(stream: UnixStream, state: &ConnState<'_>) -> Result<()> {
    let ConnState {
        root,
        store,
        index,
        lexical,
        graph,
        shadow,
        shutdown,
    } = *state;
    let reader_stream = stream.try_clone()?;
    let mut writer = stream;
    let reader = BufReader::new(reader_stream);

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(json!({}));

        let response = match method {
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "pong": true }
            }),
            "shutdown" => {
                shutdown.store(true, Ordering::Relaxed);
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "ok": true }
                })
            }
            "search" => {
                let query = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                let budget = params
                    .get("budget")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1500) as usize;
                let regex = params
                    .get("regex")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let scope = params.get("scope").and_then(|v| v.as_str());

                let s = store.lock().expect("lock poisoned");
                let lex = lexical.read().expect("lock poisoned");
                match rekh_search::search_with_params(
                    root,
                    &s,
                    &lex,
                    &rekh_search::SearchParams {
                        query,
                        limit,
                        budget,
                        force_regex: regex,
                        scope,
                        file_filter: None,
                    },
                ) {
                    Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "map" => {
                let budget = params
                    .get("budget")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(2000) as usize;
                let focus = params.get("focus").and_then(|v| v.as_str());
                let contracts = params
                    .get("contracts")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let scope = params.get("scope").and_then(|v| v.as_str());
                let workspace_path = params
                    .get("workspace_path")
                    .and_then(|v| v.as_str())
                    .map(Path::new);

                let target_root = match workspace_path {
                    Some(ws) if ws.exists() => ws,
                    _ => root,
                };

                let g = graph.read().expect("lock poisoned");
                let s = store.lock().expect("lock poisoned");
                match rekh_code::build_repo_map_scoped(
                    s.conn(),
                    &g,
                    budget,
                    &rekh_code::MapOptions {
                        focus,
                        churn: None,
                        contracts,
                        root: Some(target_root),
                        scope,
                        workspace_path,
                    },
                ) {
                    Ok(m) => json!({ "jsonrpc": "2.0", "id": id, "result": m }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "expand" => {
                let target = params.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let lines = params.get("lines").and_then(|v| v.as_str());
                let grep = params.get("grep").and_then(|v| v.as_str());

                let s = store.lock().expect("lock poisoned");
                let _ = s.record_handle_expand(target);
                match expand_target(root, &s, target, lines, grep) {
                    Ok(exp) => json!({ "jsonrpc": "2.0", "id": id, "result": exp }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "index.refresh" => {
                let workspace_path = params
                    .get("workspace_path")
                    .and_then(|v| v.as_str())
                    .map(Path::new);

                let stats = match workspace_path {
                    Some(ws) if ws != root && ws.exists() => {
                        let start = Instant::now();
                        match rekh_code::scan_worktree_overlay(ws) {
                            Ok(overlay) => {
                                let total_base = {
                                    let s = store.lock().expect("lock poisoned");
                                    let c: i64 = s
                                        .conn()
                                        .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
                                        .unwrap_or(0);
                                    c as usize
                                };
                                let added = overlay.modified_or_added.len();
                                let removed = overlay.deleted.len();
                                let net_files = total_base + added - removed.min(total_base);
                                Ok(RefreshStats {
                                    added,
                                    changed: added,
                                    removed,
                                    ms: start.elapsed().as_millis() as u64,
                                    incomplete: false,
                                    indexed_files: net_files,
                                    total_files: net_files,
                                })
                            }
                            Err(e) => Err(e),
                        }
                    }
                    _ => {
                        let idx = index.lock().expect("lock poisoned");
                        idx.refresh()
                    }
                };
                match stats {
                    Ok(s) => json!({ "jsonrpc": "2.0", "id": id, "result": s }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "brief" => {
                let task = params.get("task").and_then(|v| v.as_str()).unwrap_or("");
                let budget = params
                    .get("budget")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(2000) as usize;
                let run_cmd = params.get("run").and_then(|v| v.as_str());
                let workspace_path = params
                    .get("workspace_path")
                    .and_then(|v| v.as_str())
                    .map(Path::new);

                let target_root = match workspace_path {
                    Some(ws) if ws.exists() => ws,
                    _ => root,
                };

                let started = Instant::now();
                let mut sections = Vec::new();
                let mut raw = 0;

                let ws = workspace_section(target_root);
                sections.push(ws);

                if let Some(cmd) = run_cmd {
                    let is_primary = target_root == root;
                    let warm_report =
                        if is_primary && (cmd.contains("build") || cmd.contains("check")) {
                            if let Some(warm_diags) =
                                shadow.get_warm_diagnostics(Duration::from_secs(30))
                            {
                                let exit_code = if warm_diags.is_empty() {
                                    Some(0)
                                } else {
                                    Some(1)
                                };
                                let summary = if warm_diags.is_empty() {
                                    Some("Warm check passed (shadow runner)".to_string())
                                } else {
                                    Some(format!(
                                        "Warm check found {} diagnostics (shadow runner)",
                                        warm_diags.len()
                                    ))
                                };
                                Some(rekh_shell::RunReport {
                                    command: cmd.to_string(),
                                    exit_code,
                                    timed_out: false,
                                    elapsed_ms: 2,
                                    cached: true,
                                    tool: "daemon_shadow".to_string(),
                                    summary,
                                    diagnostics: warm_diags,
                                    failing_tests: Vec::new(),
                                    facts: Vec::new(),
                                    excerpt: None,
                                    raw_handle: None,
                                    raw_tokens: 0,
                                    delta: None,
                                    drain_delta: None,
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                    let report = if let Some(r) = warm_report {
                        Ok(r)
                    } else {
                        let opts = ExecOptions {
                            cwd: target_root.to_path_buf(),
                            timeout: Duration::from_secs(600),
                            use_cache: true,
                            allow_unsafe: false,
                            excerpt_budget: 1000,
                        };
                        let s = store.lock().expect("lock poisoned");
                        execute(Some(&s), cmd, &opts)
                    };

                    if let Ok(report) = report {
                        raw += report.raw_tokens;
                        sections.push(run_section(&report));
                    }
                }

                let depth = params.get("depth").and_then(|v| v.as_u64()).unwrap_or(2) as usize;
                {
                    let s = store.lock().expect("lock poisoned");
                    if let Some(shape_sec) = rekh_code::build_type_shapes_section(
                        s.conn(),
                        target_root,
                        &sections,
                        depth,
                        budget,
                    ) {
                        raw += rekh_pack::tokens::count(&shape_sec.items[0].text);
                        sections.push(shape_sec);
                    }
                }

                let elapsed = started.elapsed().as_millis() as u64;
                let b = assemble(task, sections, raw, budget, elapsed);
                json!({ "jsonrpc": "2.0", "id": id, "result": b })
            }
            "slice" => {
                let target = params.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let var = params.get("var").and_then(|v| v.as_str());
                let (path_str, line_str) = target.split_once(':').unwrap_or((target, "1"));
                let target_line: usize = line_str.parse().unwrap_or(1);
                let full_path = root.join(path_str);
                match rekh_code::slice::backward_slice_file(&full_path, target_line, var) {
                    Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "impact" => {
                let target = params.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let depth = params.get("depth").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
                let s = store.lock().expect("lock poisoned");
                match rekh_code::impact::analyze_impact(s.conn(), target, depth, 0.05) {
                    Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "graph" => {
                let s = store.lock().expect("lock poisoned");
                match rekh_code::scc::analyze_scc(s.conn()) {
                    Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "patch" => {
                let file = params.get("file").and_then(|v| v.as_str()).unwrap_or("");
                let diff = params.get("diff").and_then(|v| v.as_str()).unwrap_or("");
                let validate_ast = params
                    .get("validate_ast")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let force = params
                    .get("force")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let full_path = root.join(file);
                match rekh_code::patch::apply_and_validate_patch(
                    &full_path,
                    diff,
                    validate_ast,
                    force,
                ) {
                    Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "contracts" => {
                let target = params.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let full_path = root.join(target);
                match rekh_code::contracts::extract_contracts_file(&full_path) {
                    Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
                    Err(e) => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.to_string() } })
                    }
                }
            }
            "shadow.warm_diagnostics" => {
                let ttl_secs = params
                    .get("ttl_secs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(30);
                let warm = shadow.get_warm_diagnostics(Duration::from_secs(ttl_secs));
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "diagnostics": warm }
                })
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        let mut out = serde_json::to_string(&response)?;
        out.push('\n');
        writer.write_all(out.as_bytes())?;
        writer.flush()?;
    }
    Ok(())
}
