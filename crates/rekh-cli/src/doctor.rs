//! `doctor` health checks.

use crate::*;

#[derive(serde::Serialize)]
pub(crate) struct DoctorCheck {
    name: String,
    ok: bool,
    message: String,
    fix: Option<String>,
}

#[derive(serde::Serialize)]
pub(crate) struct DoctorReport {
    ok: bool,
    checks: Vec<DoctorCheck>,
}

pub(crate) fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                total += dir_size(&p);
            } else if let Ok(meta) = p.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

pub(crate) fn run_doctor(root: &Path, json: bool) -> Result<ExitCode> {
    let mut checks = Vec::new();

    // 1. Workspace root
    if root.exists() && root.is_dir() {
        checks.push(DoctorCheck {
            name: "workspace_root".into(),
            ok: true,
            message: root.display().to_string(),
            fix: None,
        });
    } else {
        checks.push(DoctorCheck {
            name: "workspace_root".into(),
            ok: false,
            message: format!("Directory does not exist: {}", root.display()),
            fix: Some("Run rekh inside a valid repository or pass --root <dir>".into()),
        });
    }

    // 2. Git availability
    let git_check = std::process::Command::new("git").arg("--version").output();
    match git_check {
        Ok(out) if out.status.success() => {
            let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
            checks.push(DoctorCheck {
                name: "git".into(),
                ok: true,
                message: ver,
                fix: None,
            });
        }
        _ => {
            checks.push(DoctorCheck {
                name: "git".into(),
                ok: false,
                message: "git command not found or failed".into(),
                fix: Some("Install git and ensure it is available on your PATH".into()),
            });
        }
    }

    // 3. Store path and size
    let store_dir = rekh_store::resolve_store_dir(root);
    if store_dir.exists() {
        let size = dir_size(&store_dir);
        let size_str = if size < 1024 * 1024 {
            format!("{:.1} KB ({} bytes)", size as f64 / 1024.0, size)
        } else {
            format!("{:.2} MB ({} bytes)", size as f64 / 1_048_576.0, size)
        };
        checks.push(DoctorCheck {
            name: "store".into(),
            ok: true,
            message: format!("{} ({})", store_dir.display(), size_str),
            fix: None,
        });
    } else {
        checks.push(DoctorCheck {
            name: "store".into(),
            ok: false,
            message: format!("Store directory '{}' does not exist", store_dir.display()),
            fix: Some("Run 'rekh index' to initialize the store".into()),
        });
    }

    // 4. Index freshness
    let db_path = store_dir.join("rekh.db");
    if db_path.exists() {
        if let Ok(conn) = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ) {
            let res: rusqlite::Result<(i64, Option<i64>)> =
                conn.query_row("SELECT count(*), max(indexed_at) FROM files", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                });
            match res {
                Ok((count, max_ts)) if count > 0 => {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    let age_str = if let Some(ts) = max_ts {
                        let diff: i64 = (now - ts).max(0);
                        if diff < 60 {
                            format!("{diff}s ago")
                        } else if diff < 3600 {
                            format!("{}m ago", diff / 60)
                        } else {
                            format!("{}h ago", diff / 3600)
                        }
                    } else {
                        "unknown age".into()
                    };
                    checks.push(DoctorCheck {
                        name: "index".into(),
                        ok: true,
                        message: format!("{count} files indexed (last updated {age_str})"),
                        fix: None,
                    });
                }
                _ => {
                    checks.push(DoctorCheck {
                        name: "index".into(),
                        ok: false,
                        message: "No files indexed in store".into(),
                        fix: Some("Run 'rekh index' to index the workspace".into()),
                    });
                }
            }
        } else {
            checks.push(DoctorCheck {
                name: "index".into(),
                ok: false,
                message: "Unable to read database rekh.db".into(),
                fix: Some("Run 'rekh index' to re-index the workspace".into()),
            });
        }
    } else {
        checks.push(DoctorCheck {
            name: "index".into(),
            ok: false,
            message: "Missing index database (rekh.db)".into(),
            fix: Some("Run 'rekh index' to index the workspace".into()),
        });
    }

    // 5. Daemon status
    let is_running = if let Some(client) =
        rekh_daemon::client::DaemonClient::connect(root, Duration::from_millis(50))
    {
        client.ping().unwrap_or(false)
    } else {
        false
    };
    let daemon_msg = if is_running {
        "running".to_string()
    } else {
        "stopped (optional background service)".to_string()
    };
    checks.push(DoctorCheck {
        name: "daemon".into(),
        ok: true,
        message: daemon_msg,
        fix: None,
    });

    // 6. Web search credentials presence
    let searxng_present = rekh_core::paths::env_var("REKH_SEARXNG_URL")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let brave_present = rekh_core::paths::env_var("REKH_BRAVE_API_KEY")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let web_msg = format!(
        "REKH_SEARXNG_URL: {}, REKH_BRAVE_API_KEY: {}",
        if searxng_present {
            "present"
        } else {
            "not set"
        },
        if brave_present { "present" } else { "not set" }
    );
    checks.push(DoctorCheck {
        name: "web_search_keys".into(),
        ok: true,
        message: web_msg,
        fix: None,
    });

    // 7. Supported grammars
    let grammars = rekh_code::supported_languages().join(", ");
    checks.push(DoctorCheck {
        name: "supported_grammars".into(),
        ok: true,
        message: grammars,
        fix: None,
    });

    // 8. MCP schema tokens
    let calc_tokens = |p: rekh_mcp::profiles::Profile| -> usize {
        let s = rekh_mcp::McpServer::with_profile(root.to_path_buf(), p, Vec::new()).unwrap();
        let tools_json =
            serde_json::to_string(&serde_json::json!({ "tools": s.list_tools() })).unwrap();
        rekh_pack::tokens::count(&tools_json)
    };
    let core_tokens = calc_tokens(rekh_mcp::profiles::Profile::Core);
    let debug_tokens = calc_tokens(rekh_mcp::profiles::Profile::Debug);
    let refactor_tokens = calc_tokens(rekh_mcp::profiles::Profile::Refactor);
    let full_tokens = calc_tokens(rekh_mcp::profiles::Profile::Full);

    checks.push(DoctorCheck {
        name: "mcp_schema_tokens".into(),
        ok: true,
        message: format!(
            "core={core_tokens} debug={debug_tokens} refactor={refactor_tokens} full={full_tokens}"
        ),
        fix: None,
    });

    let all_ok = checks.iter().all(|c| c.ok);
    let report = DoctorReport { ok: all_ok, checks };

    if json {
        println!("{}", json_out(&report)?);
    } else {
        println!("rekh Doctor:");
        for c in &report.checks {
            let display_name = if c.name == "mcp_schema_tokens" {
                "mcp schema tokens"
            } else {
                &c.name
            };
            if c.ok {
                println!("  [✓] {display_name}: {}", c.message);
            } else {
                println!("  [✗] {display_name}: {}", c.message);
                if let Some(ref fix) = c.fix {
                    println!("      Fix: {fix}");
                }
            }
        }
        if all_ok {
            println!("\nAll checks passed.");
        } else {
            let fail_count = report.checks.iter().filter(|c| !c.ok).count();
            println!("\n{fail_count} check(s) failed.");
        }
    }

    if all_ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}
