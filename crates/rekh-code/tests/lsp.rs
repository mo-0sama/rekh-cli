//! LSP precision tests (feature `lsp`) against a fake language server written in Python.
//! They need `python3` and a Unix shell; they skip themselves when python3 is missing.
#![cfg(all(feature = "lsp", unix))]

use rusqlite::Connection;
use scout_code::impact::analyze_impact;
use scout_code::lsp::{references_for, refine_direct_callers_with};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::tempdir;

const FAKE_SERVER: &str = r#"
import sys, json, time

mode = sys.argv[1]

def read():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        k, v = line.decode().split(":", 1)
        headers[k.lower()] = v.strip()
    return json.loads(sys.stdin.buffer.read(int(headers["content-length"])))

def send(o):
    b = json.dumps(o).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(b) + b)
    sys.stdout.buffer.flush()

if mode == "crash":
    sys.exit(1)

while True:
    m = read()
    if m is None:
        break
    method = m.get("method")
    if method == "initialize":
        # a server->client request first, as real servers do; the client must answer it
        send({"jsonrpc": "2.0", "id": 900, "method": "client/registerCapability", "params": {}})
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"capabilities": {"referencesProvider": True}}})
    elif method == "textDocument/references":
        if mode == "slow":
            time.sleep(10)
        if mode == "garbage":
            send({"jsonrpc": "2.0", "id": m["id"], "result": "nope"})
            continue
        root = sys.argv[2]
        send({"jsonrpc": "2.0", "id": m["id"], "result": [
            {"uri": "file://" + root + "/src/real_caller.rs",
             "range": {"start": {"line": 3, "character": 4}, "end": {"line": 3, "character": 11}}}
        ]})
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": m["id"], "result": None})
    elif method == "exit":
        break
"#;

fn python3_available() -> bool {
    Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Workspace with `process` defined in src/lib.rs, plus the fake server script.
fn setup() -> (tempfile::TempDir, Vec<String>) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn process() {}\n").unwrap();
    let script = root.join("fake_lsp.py");
    fs::write(&script, FAKE_SERVER).unwrap();
    let cmd = vec![
        "python3".to_string(),
        script.to_string_lossy().into_owned(),
        "ok".to_string(),
        root.to_string_lossy().into_owned(),
    ];
    (dir, cmd)
}

fn with_mode(cmd: &[String], mode: &str) -> Vec<String> {
    let mut c = cmd.to_vec();
    c[2] = mode.to_string();
    c
}

fn impact_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE symbols (id INTEGER PRIMARY KEY, path TEXT NOT NULL, name TEXT NOT NULL,
             kind TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL,
             signature TEXT NOT NULL);
         CREATE TABLE refs (id INTEGER PRIMARY KEY, path TEXT NOT NULL, name TEXT NOT NULL,
             line INTEGER NOT NULL);
         INSERT INTO symbols (path, name, kind, line_start, line_end, signature)
             VALUES ('src/lib.rs', 'process', 'function', 1, 1, 'pub fn process()');
         -- a real call site and an unrelated function that merely shares the name
         INSERT INTO refs (path, name, line) VALUES ('src/real_caller.rs', 'process', 4);
         INSERT INTO refs (path, name, line) VALUES ('src/other_module.rs', 'process', 9);",
    )
    .unwrap();
    conn
}

#[test]
fn test_references_from_fake_server_including_server_requests() {
    if !python3_available() {
        eprintln!("skipping: python3 not found");
        return;
    }
    let (dir, cmd) = setup();
    let refs = references_for(
        &cmd,
        dir.path(),
        "src/lib.rs",
        1,
        "process",
        Duration::from_secs(5),
    )
    .expect("fake server should answer");
    assert_eq!(refs, vec![("src/real_caller.rs".to_string(), 4)]);
}

#[test]
fn test_slow_server_times_out_within_the_deadline() {
    if !python3_available() {
        return;
    }
    let (dir, cmd) = setup();
    let started = Instant::now();
    let res = references_for(
        &with_mode(&cmd, "slow"),
        dir.path(),
        "src/lib.rs",
        1,
        "process",
        Duration::from_secs(1),
    );
    assert!(res.is_err(), "a hung server must be an error");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "gave up after {:?}, expected about 1s",
        started.elapsed()
    );
}

#[test]
fn test_crashing_and_garbage_servers_are_errors() {
    if !python3_available() {
        return;
    }
    let (dir, cmd) = setup();
    for mode in ["crash", "garbage"] {
        let res = references_for(
            &with_mode(&cmd, mode),
            dir.path(),
            "src/lib.rs",
            1,
            "process",
            Duration::from_secs(3),
        );
        assert!(res.is_err(), "{mode} server should fail");
    }
    // a command that does not exist at all
    let res = references_for(
        &["definitely-not-a-language-server".to_string()],
        dir.path(),
        "src/lib.rs",
        1,
        "process",
        Duration::from_secs(1),
    );
    assert!(res.is_err());
}

#[test]
fn test_refine_drops_name_collisions_and_keeps_confirmed_callers() {
    if !python3_available() {
        return;
    }
    let (dir, cmd) = setup();
    let conn = impact_db();

    let mut report = analyze_impact(&conn, "process", 1, 0.05).unwrap();
    assert_eq!(
        report.direct_callers_count, 2,
        "tree-sitter matches both by name"
    );

    let refined =
        refine_direct_callers_with(&conn, dir.path(), &mut report, &cmd, Duration::from_secs(5))
            .unwrap();
    assert!(refined);
    let paths: Vec<&str> = report
        .upstream_dependents
        .iter()
        .map(|d| d.path.as_str())
        .collect();
    assert_eq!(
        paths,
        ["src/real_caller.rs"],
        "the same-named function must be dropped"
    );
    assert_eq!(report.direct_callers_count, 1);
    assert_eq!(report.upstream_dependents[0].confidence, 1.0);
    assert!(report.summary.contains("confirmed by language server"));
}

#[test]
fn test_failed_refinement_leaves_the_tree_sitter_report_untouched() {
    if !python3_available() {
        return;
    }
    let (dir, cmd) = setup();
    let conn = impact_db();

    let baseline = analyze_impact(&conn, "process", 1, 0.05).unwrap();
    for mode in ["crash", "garbage", "slow"] {
        let mut report = baseline.clone();
        let res = refine_direct_callers_with(
            &conn,
            Path::new(dir.path()),
            &mut report,
            &with_mode(&cmd, mode),
            Duration::from_secs(1),
        );
        assert!(res.is_err(), "{mode}");
        assert_eq!(
            report.direct_callers_count, baseline.direct_callers_count,
            "{mode}"
        );
        assert_eq!(
            report.upstream_dependents.len(),
            baseline.upstream_dependents.len(),
            "{mode}"
        );
        assert_eq!(report.summary, baseline.summary, "{mode}");
    }
}
