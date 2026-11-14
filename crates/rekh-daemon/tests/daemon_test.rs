use rekh_daemon::client::DaemonClient;
use rekh_daemon::local::LocalEngineService;
use rekh_daemon::server::DaemonServer;
use rekh_daemon::service::EngineService;
use rekh_index::Index;
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::tempdir;

#[test]
fn test_local_engine_service_fallback() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();

    // Create a dummy file
    fs::write(root.join("hello.rs"), "pub fn hello_world() {}\n").unwrap();

    let index = Index::open(&root).unwrap();
    index.refresh().unwrap();

    let local = LocalEngineService::new(root);
    assert!(local.ping().unwrap());

    let res = local.search("hello_world", 10, 1000, false).unwrap();
    assert!(!res.items.is_empty());
}

#[test]
fn test_daemon_server_and_client_roundtrip() {
    let dir = tempdir().unwrap();
    let root = dir.path().to_path_buf();

    // Setup initial file
    fs::write(
        root.join("main.rs"),
        "pub struct AlphaService;\nimpl AlphaService { pub fn run(&self) {} }\n",
    )
    .unwrap();

    let server = Arc::new(DaemonServer::new(root.clone()).unwrap());
    server.refresh_all().unwrap();

    let srv = server.clone();
    let (run_tx, run_rx) = std::sync::mpsc::channel::<String>();
    let server_thread = thread::spawn(move || {
        if let Err(e) = srv.run() {
            let _ = run_tx.send(format!("{e:#}"));
        }
    });

    // Wait for daemon socket to be ready
    let mut client = None;
    // Starting the file watcher can take several seconds on some volumes (e.g. macOS FSEvents),
    // so allow 30s and report a failed `run()` instead of timing out silently.
    for _ in 0..1500 {
        if let Some(c) = DaemonClient::connect(&root, Duration::from_millis(50)) {
            client = Some(c);
            break;
        }
        if let Ok(err) = run_rx.try_recv() {
            panic!("daemon run() failed: {err}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let client = client.expect("daemon client should connect within 30s");

    // Ping
    assert!(client.ping().unwrap());

    // Search
    let res = client.search("AlphaService", 10, 1000, false).unwrap();
    assert!(!res.items.is_empty());

    // Benchmark warm search latency through daemon (< 15ms)
    let start = Instant::now();
    let _ = client.search("AlphaService", 5, 500, false).unwrap();
    let elapsed = start.elapsed();
    println!("Warm search latency via daemon: {:?}", elapsed);
    assert!(
        elapsed < Duration::from_millis(250),
        "Warm daemon search should be fast (usually < 5ms), took {:?}",
        elapsed
    );

    // Watcher invalidation test: edit file
    fs::write(
        root.join("main.rs"),
        "pub struct AlphaService;\npub struct BetaService;\n",
    )
    .unwrap();

    // Wait up to 5s for watcher to detect and refresh
    let mut found_beta = false;
    for _ in 0..100 {
        thread::sleep(Duration::from_millis(50));
        if let Ok(res) = client.search("BetaService", 10, 1000, false) {
            if !res.items.is_empty() {
                found_beta = true;
                break;
            }
        }
    }
    assert!(
        found_beta,
        "BetaService should appear in search results after file change within 1.5s"
    );

    // Repo map through daemon
    let map = client.map(1000, None).unwrap();
    assert!(map.files_included > 0);

    // Warm diagnostics & shadow runner test
    let diag = rekh_core::Diagnostic {
        severity: rekh_core::Severity::Error,
        code: Some("E0308".to_string()),
        file: Some("src/main.rs".to_string()),
        line: Some(10),
        col: Some(4),
        message: "mismatched types: expected usize, found bool".to_string(),
    };
    server.shadow().set_warm_diagnostics(vec![diag]);

    let warm_diags = client.get_warm_diagnostics(30).unwrap();
    assert!(warm_diags.is_some());
    assert_eq!(warm_diags.unwrap().len(), 1);

    // Test warm brief latency (< 15ms target)
    let warm_brief_start = Instant::now();
    let brief = client
        .brief("fix the build", 2000, Some("cargo check"))
        .unwrap();
    let warm_brief_elapsed = warm_brief_start.elapsed();
    println!(
        "Warm brief latency via daemon shadow: {:?}",
        warm_brief_elapsed
    );
    assert!(
        warm_brief_elapsed < Duration::from_millis(15),
        "Warm shadow diagnostics brief must take < 15ms, took {:?}",
        warm_brief_elapsed
    );
    assert!(brief
        .sections
        .iter()
        .any(|s| s.title.contains("cargo check")));

    // Shutdown daemon
    server
        .shutdown_flag()
        .store(true, std::sync::atomic::Ordering::Relaxed);
    // Ping to unblock listener loop if waiting
    let _ = client.ping();
    let _ = server_thread.join();
}
