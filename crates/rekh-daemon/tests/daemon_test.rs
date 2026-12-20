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
        elapsed
            < Duration::from_millis(
                250 * if std::env::var_os("CI").is_some() {
                    10
                } else {
                    1
                }
            ),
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
        warm_brief_elapsed
            < Duration::from_millis(
                100 * if std::env::var_os("CI").is_some() {
                    10
                } else {
                    1
                }
            ),
        "Warm shadow diagnostics brief should be fast (target < 15ms), took {:?}",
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

#[test]
fn test_daemon_worktree_overlay_uncommitted_symbols() {
    use std::path::Path;
    use std::process::Command;

    let dir = tempdir().unwrap();
    let main_root = dir.path().join("main_repo");
    fs::create_dir_all(&main_root).unwrap();

    // 1. Initialize main git repository
    let run_git = |args: &[&str], cwd: &Path| {
        let out = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&["init"], &main_root);
    run_git(&["config", "user.name", "Rekh Tester"], &main_root);
    run_git(
        &["config", "user.email", "tester@rekh.internal"],
        &main_root,
    );

    // Initial base files on main branch
    let src_dir = main_root.join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("main.rs"),
        "pub struct MainService;\nimpl MainService { pub fn base_run(&self) {} }\n",
    )
    .unwrap();
    fs::write(src_dir.join("obsolete.rs"), "pub struct ObsoleteService;\n").unwrap();

    run_git(&["add", "."], &main_root);
    run_git(&["commit", "-m", "Initial commit"], &main_root);

    // 2. Create linked git worktree
    let worktree_root = dir.path().join("worktree_task_1");
    run_git(
        &[
            "worktree",
            "add",
            worktree_root.to_str().unwrap(),
            "-b",
            "feature/task-1",
        ],
        &main_root,
    );

    // 3. Start DaemonServer on main_root
    let server = Arc::new(DaemonServer::new(main_root.clone()).unwrap());
    server.refresh_all().unwrap();

    let srv = server.clone();
    let (run_tx, run_rx) = std::sync::mpsc::channel::<String>();
    let server_thread = thread::spawn(move || {
        if let Err(e) = srv.run() {
            let _ = run_tx.send(format!("{e:#}"));
        }
    });

    // 4. Connect DaemonClient to daemon socket
    let mut client = None;
    for _ in 0..1500 {
        if let Some(c) = DaemonClient::connect(&main_root, Duration::from_millis(50)) {
            client = Some(c);
            break;
        }
        if let Ok(err) = run_rx.try_recv() {
            panic!("daemon run() failed: {err}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let client = client.expect("daemon client should connect within 30s");

    // 5. Verify base map before worktree modifications
    let base_map = client.map(2000, None).unwrap();
    assert!(base_map.text.contains("MainService"));
    assert!(base_map.text.contains("base_run"));
    assert!(base_map.text.contains("ObsoleteService"));
    assert!(!base_map.text.contains("WorktreeService"));
    assert!(!base_map.text.contains("worktree_execute"));

    // 6. Make uncommitted changes inside the worktree:
    // a) Modify main.rs (replace base_run with worktree_execute)
    fs::write(
        worktree_root.join("src/main.rs"),
        "pub struct MainService;\nimpl MainService { pub fn worktree_execute(&self) {} }\n",
    )
    .unwrap();
    // b) Add new uncommitted file
    fs::write(
        worktree_root.join("src/worktree_feature.rs"),
        "pub struct WorktreeService;\nimpl WorktreeService { pub fn solve(&self) {} }\n",
    )
    .unwrap();
    // c) Delete obsolete.rs
    let _ = fs::remove_file(worktree_root.join("src/obsolete.rs"));

    // 7. Query daemon with workspace_path pointing to worktree_root
    let wt_map = client
        .map_with_workspace(
            2000,
            None,
            false,
            None,
            Some(worktree_root.to_str().unwrap()),
        )
        .unwrap();

    // Verify worktree overlay results:
    assert!(
        wt_map.text.contains("WorktreeService"),
        "Worktree map must contain uncommitted WorktreeService from new worktree file: {}",
        wt_map.text
    );
    assert!(
        wt_map.text.contains("worktree_execute"),
        "Worktree map must contain worktree_execute from modified worktree file: {}",
        wt_map.text
    );
    assert!(
        !wt_map.text.contains("base_run"),
        "Worktree map must NOT contain stale base_run symbol removed in worktree: {}",
        wt_map.text
    );
    assert!(
        !wt_map.text.contains("ObsoleteService"),
        "Worktree map must NOT contain ObsoleteService deleted in worktree: {}",
        wt_map.text
    );

    // 8. Verify base repository map remains pristine
    let base_map_again = client.map(2000, None).unwrap();
    assert!(
        !base_map_again.text.contains("WorktreeService"),
        "Base repo map must NOT contain uncommitted WorktreeService: {}",
        base_map_again.text
    );
    assert!(
        base_map_again.text.contains("base_run"),
        "Base repo map must still contain base_run: {}",
        base_map_again.text
    );
    assert!(
        base_map_again.text.contains("ObsoleteService"),
        "Base repo map must still contain ObsoleteService: {}",
        base_map_again.text
    );

    // 9. Verify SQLite database on main repo was NEVER mutated
    let store = rekh_store::Store::open(&main_root).unwrap();
    let count: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM symbols WHERE name = 'WorktreeService'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 0,
        "Base SQLite store must contain 0 worktree symbols (must be unmutated)"
    );

    // 10. Verify brief with workspace_path reflects worktree branch
    let brief = client
        .brief_with_workspace(
            "check worktree",
            2000,
            None,
            Some(worktree_root.to_str().unwrap()),
        )
        .unwrap();
    let brief_text = rekh_brief::render_markdown(&brief);
    assert!(
        brief_text.contains("feature/task-1"),
        "Brief must reflect the worktree branch feature/task-1: {}",
        brief_text
    );

    // Shutdown daemon
    server
        .shutdown_flag()
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = client.ping();
    let _ = server_thread.join();
}
