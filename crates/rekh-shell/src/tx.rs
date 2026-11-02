//! 9-stage atomic transactional execution pipeline (`scout tx`).
//!
//! Collapses the multi-turn patch -> format -> typecheck -> heal -> test -> trace loop
//! into a single native atomic transaction protected by `WorkspaceRollbackGuard`.
//!
//! Stages:
//! 1. Snapshot candidate files -> Arm WorkspaceRollbackGuard
//! 2. Apply semantic AST morphs (`scout-code::morph`)
//! 3. Apply patch operations (unified diff, span replace, file write, file delete)
//! 4. Fast-path in-memory Tree-sitter AST syntax & scope validation (<10ms)
//! 5. Code formatting (best-effort: rustfmt, gofmt, prettier, dotnet format)
//! 6. Incremental compilation + Closed-loop auto-heal (`scout-shell::heal`)
//! 7. Impact test minimization (`scout-code::impact`)
//! 8. Ephemeral runtime tracing on test failure (`scout-shell::trace_runner`)
//! 9. Disarm guard on full success and return `TxOutcome::Success` + `TxReceipt`

use anyhow::{Context, Result};
use scout_core::heal::{DiagnosticChannel, HealRequest};
use scout_core::tx::{MorphOp, PatchOp, TxOutcome, TxReceipt, TxRequest};
use scout_core::Lang;
use scout_store::snapshot::WorkspaceRollbackGuard;
use scout_store::Store;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::Instant;
use tree_sitter::Parser;

/// Primary entry point: executes the 9-stage atomic transaction in the current working directory.
pub fn execute_tx(req: TxRequest) -> Result<TxOutcome> {
    let current_dir = std::env::current_dir().context("Getting current directory")?;
    let db_path = scout_core::paths::db_path(&current_dir);
    let store = if db_path.exists() {
        Store::open(&current_dir).ok()
    } else {
        None
    };
    let receipt = execute_tx_in(&current_dir, store.as_ref(), req)?;
    Ok(receipt.outcome)
}

/// Full-featured execution: executes the 9-stage atomic transaction in `root` with optional SQLite store,
/// returning the complete execution receipt (`TxReceipt`) with telemetry and brief.
pub fn execute_tx_in(root: &Path, store: Option<&Store>, req: TxRequest) -> Result<TxReceipt> {
    let start_time = Instant::now();
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());

    // Concurrency Safety: acquire non-blocking file lock on .scout/tx.lock
    let _lock_file = acquire_tx_lock(&root)?;

    // =========================================================================
    // Stage 1: Snapshot Candidate Files -> Arm WorkspaceRollbackGuard
    // =========================================================================
    let mut candidate_paths = HashSet::new();

    for patch in &req.patches {
        let p = patch.path();
        let full = if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        };
        candidate_paths.insert(full);
    }

    for morph in &req.morph_ops {
        match morph {
            MorphOp::ExtractFn { path, .. } => {
                let full = if path.is_absolute() {
                    path.clone()
                } else {
                    root.join(path)
                };
                candidate_paths.insert(full);
            }
            MorphOp::Mimic { scope, .. } => {
                if let Some(s) = scope {
                    let full = if s.is_absolute() {
                        s.clone()
                    } else {
                        root.join(s)
                    };
                    candidate_paths.insert(full);
                }
            }
            MorphOp::AddParam { symbol, .. } | MorphOp::RmParam { symbol, .. } => {
                // If store is available, query symbols and refs to find affected files
                if let Some(store) = store {
                    let conn = store.conn();
                    if let Ok(mut stmt) = conn
                        .prepare("SELECT DISTINCT path FROM symbols WHERE name = ?1 OR parent = ?1")
                    {
                        if let Ok(rows) = stmt.query_map([symbol], |r| r.get::<_, String>(0)) {
                            for r in rows.flatten() {
                                candidate_paths.insert(root.join(r));
                            }
                        }
                    }
                    if let Ok(mut stmt) =
                        conn.prepare("SELECT DISTINCT path FROM refs WHERE name = ?1")
                    {
                        if let Ok(rows) = stmt.query_map([symbol], |r| r.get::<_, String>(0)) {
                            for r in rows.flatten() {
                                candidate_paths.insert(root.join(r));
                            }
                        }
                    }
                }
            }
            MorphOp::Custom { .. } => {}
        }
    }

    let mut existing_files = Vec::new();
    let mut new_candidate_files = Vec::new();

    for path in candidate_paths {
        if path.exists() && path.is_file() {
            existing_files.push(path);
        } else {
            new_candidate_files.push(path);
        }
    }

    let mut guard = WorkspaceRollbackGuard::snapshot(&existing_files)?;
    for new_file in &new_candidate_files {
        guard.record_created_file(new_file);
    }

    let mut modified_files = HashSet::new();
    let mut applied_morphs = 0;
    let mut applied_patches = 0;

    // =========================================================================
    // Stage 2: Morph Operations (`scout-code::morph`)
    // =========================================================================
    if !req.morph_ops.is_empty() {
        let temp_conn;
        let conn_ref = match store {
            Some(s) => s.conn(),
            None => {
                temp_conn = rusqlite::Connection::open_in_memory().ok();
                match &temp_conn {
                    Some(c) => c,
                    None => {
                        let _ = guard.rollback_now();
                        return Ok(failure_receipt(
                            TxOutcome::PatchFailed {
                                file: root.clone(),
                                message: "Database connection unavailable for morph operations"
                                    .into(),
                            },
                            applied_morphs,
                            applied_patches,
                            0,
                            start_time.elapsed().as_millis() as u64,
                            req.session_id.clone(),
                            None,
                        ));
                    }
                }
            }
        };

        for morph in &req.morph_ops {
            match scout_code::morph::run_morph(conn_ref, &root, morph) {
                Ok(res) => {
                    if !res.success {
                        let _ = guard.rollback_now();
                        return Ok(failure_receipt(
                            TxOutcome::PatchFailed {
                                file: root.clone(),
                                message: format!("Morph operation failed: {}", res.message),
                            },
                            applied_morphs,
                            applied_patches,
                            0,
                            start_time.elapsed().as_millis() as u64,
                            req.session_id.clone(),
                            None,
                        ));
                    }
                    for f in res.modified_files {
                        let full = if Path::new(&f).is_absolute() {
                            f
                        } else {
                            root.join(f)
                        };
                        modified_files.insert(full);
                    }
                    applied_morphs += 1;
                }
                Err(e) => {
                    let _ = guard.rollback_now();
                    return Ok(failure_receipt(
                        TxOutcome::PatchFailed {
                            file: root.clone(),
                            message: format!("Morph error: {e:#}"),
                        },
                        applied_morphs,
                        applied_patches,
                        0,
                        start_time.elapsed().as_millis() as u64,
                        req.session_id.clone(),
                        None,
                    ));
                }
            }
        }
    }

    // =========================================================================
    // Stage 3: Patch Operations (UnifiedDiff, SpanReplace, FileWrite, FileDelete)
    // =========================================================================
    for patch in &req.patches {
        match patch {
            PatchOp::UnifiedDiff { path, diff, force } => {
                let full_path = if path.is_absolute() {
                    path.clone()
                } else {
                    root.join(path)
                };

                if !full_path.exists() {
                    let _ = guard.rollback_now();
                    return Ok(failure_receipt(
                        TxOutcome::PatchFailed {
                            file: full_path.clone(),
                            message: format!(
                                "Target file '{}' does not exist",
                                full_path.display()
                            ),
                        },
                        applied_morphs,
                        applied_patches,
                        0,
                        start_time.elapsed().as_millis() as u64,
                        req.session_id.clone(),
                        None,
                    ));
                }

                match scout_code::patch::apply_and_validate_patch(&full_path, diff, true, *force) {
                    Ok(rep) => {
                        if !rep.validation.valid {
                            let _ = guard.rollback_now();
                            if rep.validation.syntax_errors_found || !rep.validation.scope_balanced
                            {
                                return Ok(failure_receipt(
                                    TxOutcome::RejectedInvalidSyntax {
                                        file: full_path,
                                        line: 1,
                                        message: rep.validation.error_message.unwrap_or_else(
                                            || {
                                                "Syntax validation failed on diff application"
                                                    .into()
                                            },
                                        ),
                                    },
                                    applied_morphs,
                                    applied_patches,
                                    0,
                                    start_time.elapsed().as_millis() as u64,
                                    req.session_id.clone(),
                                    None,
                                ));
                            } else {
                                return Ok(failure_receipt(
                                    TxOutcome::PatchFailed {
                                        file: full_path,
                                        message: rep
                                            .validation
                                            .error_message
                                            .unwrap_or_else(|| "Patch validation failed".into()),
                                    },
                                    applied_morphs,
                                    applied_patches,
                                    0,
                                    start_time.elapsed().as_millis() as u64,
                                    req.session_id.clone(),
                                    None,
                                ));
                            }
                        }
                        modified_files.insert(full_path);
                        applied_patches += 1;
                    }
                    Err(e) => {
                        let _ = guard.rollback_now();
                        return Ok(failure_receipt(
                            TxOutcome::PatchFailed {
                                file: full_path,
                                message: format!("Patch application error: {e:#}"),
                            },
                            applied_morphs,
                            applied_patches,
                            0,
                            start_time.elapsed().as_millis() as u64,
                            req.session_id.clone(),
                            None,
                        ));
                    }
                }
            }
            PatchOp::SpanReplace {
                path,
                start_byte,
                end_byte,
                replacement,
            } => {
                let full_path = if path.is_absolute() {
                    path.clone()
                } else {
                    root.join(path)
                };

                let Ok(mut bytes) = fs::read(&full_path) else {
                    let _ = guard.rollback_now();
                    return Ok(failure_receipt(
                        TxOutcome::PatchFailed {
                            file: full_path.clone(),
                            message: format!("Cannot read file '{}'", full_path.display()),
                        },
                        applied_morphs,
                        applied_patches,
                        0,
                        start_time.elapsed().as_millis() as u64,
                        req.session_id.clone(),
                        None,
                    ));
                };

                if *start_byte > *end_byte || *end_byte > bytes.len() {
                    let _ = guard.rollback_now();
                    return Ok(failure_receipt(
                        TxOutcome::PatchFailed {
                            file: full_path,
                            message: format!(
                                "SpanReplace out of bounds: [{}..{}] for length {}",
                                start_byte,
                                end_byte,
                                bytes.len()
                            ),
                        },
                        applied_morphs,
                        applied_patches,
                        0,
                        start_time.elapsed().as_millis() as u64,
                        req.session_id.clone(),
                        None,
                    ));
                }

                bytes.splice(
                    *start_byte..*end_byte,
                    replacement.as_bytes().iter().cloned(),
                );

                if let Err(e) = fs::write(&full_path, bytes) {
                    let _ = guard.rollback_now();
                    return Ok(failure_receipt(
                        TxOutcome::PatchFailed {
                            file: full_path,
                            message: format!("Failed writing span replacement: {e:#}"),
                        },
                        applied_morphs,
                        applied_patches,
                        0,
                        start_time.elapsed().as_millis() as u64,
                        req.session_id.clone(),
                        None,
                    ));
                }

                modified_files.insert(full_path);
                applied_patches += 1;
            }
            PatchOp::FileWrite { path, content } => {
                let full_path = if path.is_absolute() {
                    path.clone()
                } else {
                    root.join(path)
                };

                if !full_path.exists() {
                    guard.record_created_file(&full_path);
                }

                if let Some(parent) = full_path.parent() {
                    let _ = fs::create_dir_all(parent);
                }

                if let Err(e) = fs::write(&full_path, content) {
                    let _ = guard.rollback_now();
                    return Ok(failure_receipt(
                        TxOutcome::PatchFailed {
                            file: full_path,
                            message: format!("Failed writing file: {e:#}"),
                        },
                        applied_morphs,
                        applied_patches,
                        0,
                        start_time.elapsed().as_millis() as u64,
                        req.session_id.clone(),
                        None,
                    ));
                }

                modified_files.insert(full_path);
                applied_patches += 1;
            }
            PatchOp::FileDelete { path } => {
                let full_path = if path.is_absolute() {
                    path.clone()
                } else {
                    root.join(path)
                };

                if full_path.exists() {
                    let _ = fs::remove_file(&full_path);
                }

                modified_files.insert(full_path);
                applied_patches += 1;
            }
        }
    }

    // =========================================================================
    // Stage 4: AST Syntax Validation & Scope-Diff Integrity Check (<10ms)
    // =========================================================================
    for file in &modified_files {
        if !file.exists() {
            continue; // File was deleted
        }

        let Ok(content) = fs::read_to_string(file) else {
            continue;
        };

        // 1. Bracket scope balance check
        if !check_bracket_balance(&content) {
            let _ = guard.rollback_now();
            return Ok(failure_receipt(
                TxOutcome::RejectedInvalidSyntax {
                    file: file.clone(),
                    line: 1,
                    message: "Unbalanced brackets or unclosed block in modified file".into(),
                },
                applied_morphs,
                applied_patches,
                0,
                start_time.elapsed().as_millis() as u64,
                req.session_id.clone(),
                None,
            ));
        }

        // 2. Tree-sitter parse error check
        let lang = Lang::from_path(file);
        if let Some(ts_lang) = scout_code::get_language(lang) {
            let mut parser = Parser::new();
            if parser.set_language(&ts_lang).is_ok() {
                if let Some(tree) = parser.parse(&content, None) {
                    let root_node = tree.root_node();
                    if root_node.has_error() {
                        let (err_line, err_col, err_msg) = find_first_syntax_error(root_node)
                            .unwrap_or((1, 1, "Syntax error detected in AST".to_string()));
                        let _ = guard.rollback_now();
                        return Ok(failure_receipt(
                            TxOutcome::RejectedInvalidSyntax {
                                file: file.clone(),
                                line: err_line,
                                message: format!("{err_msg} at {}:{err_col}", file.display()),
                            },
                            applied_morphs,
                            applied_patches,
                            0,
                            start_time.elapsed().as_millis() as u64,
                            req.session_id.clone(),
                            None,
                        ));
                    }
                }
            }
        }
    }

    // =========================================================================
    // Stage 5: Deterministic Code Formatting (Best-Effort)
    // =========================================================================
    if req.auto_format {
        for file in &modified_files {
            if !file.exists() {
                continue;
            }
            let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
            match ext {
                "rs" => {
                    let _ = crate::runner::run(
                        &format!("rustfmt \"{}\"", file.display()),
                        &root,
                        std::time::Duration::from_secs(5),
                    );
                }
                "go" => {
                    let _ = crate::runner::run(
                        &format!("gofmt -w \"{}\"", file.display()),
                        &root,
                        std::time::Duration::from_secs(5),
                    );
                }
                "ts" | "js" | "json" => {
                    let _ = crate::runner::run(
                        &format!("npx prettier --write \"{}\"", file.display()),
                        &root,
                        std::time::Duration::from_secs(5),
                    );
                }
                _ => {}
            }
        }
    }

    // =========================================================================
    // Stage 6: Incremental Compilation + Closed-Loop Auto-Heal
    // =========================================================================
    let mut healed_diagnostics = 0;

    if let Some(check_cmd) = detect_check_command(&root) {
        let (mut diags, mut error_count) = if let Some(warm) =
            crate::speculative_cache::load_speculative_cache(
                &root,
                std::time::Duration::from_secs(60),
            ) {
            let count = warm
                .diagnostics
                .iter()
                .filter(|d| d.severity == scout_core::Severity::Error)
                .count();
            let items: Vec<crate::heal::CompilerDiagnosticItem> =
                warm.diagnostics.into_iter().map(From::from).collect();
            (items, count)
        } else {
            let build_out =
                crate::runner::run(&check_cmd, &root, std::time::Duration::from_secs(45))?;
            let d = crate::heal::ingest_diagnostics(
                &build_out.stdout,
                &build_out.stderr,
                &check_cmd,
                &root,
            );
            let c = d
                .iter()
                .filter(|x| x.severity == scout_core::Severity::Error)
                .count();
            (d, c)
        };

        if error_count > 0 && req.auto_heal {
            let heal_req = HealRequest {
                targets: modified_files.iter().cloned().collect(),
                enabled_channels: vec![
                    DiagnosticChannel::CompilerSuggestion,
                    DiagnosticChannel::MissingImport,
                    DiagnosticChannel::MemberTypo,
                ],
                max_iterations: 2,
                dry_run: false,
                check_command: Some(check_cmd.clone()),
                session_id: req.session_id.clone(),
            };

            if let Ok(heal_rep) = crate::heal::execute_heal_in(&root, heal_req, store) {
                if heal_rep.is_success() {
                    healed_diagnostics = heal_rep.errors_resolved();

                    // Re-verify compilation after healing
                    let post_heal_out =
                        crate::runner::run(&check_cmd, &root, std::time::Duration::from_secs(45))?;
                    diags = crate::heal::ingest_diagnostics(
                        &post_heal_out.stdout,
                        &post_heal_out.stderr,
                        &check_cmd,
                        &root,
                    );
                    error_count = diags
                        .iter()
                        .filter(|d| d.severity == scout_core::Severity::Error)
                        .count();
                }
            }
        }

        if error_count > 0 {
            // Build failed even after heal; synthesize diagnostic brief with backward slices
            let mut brief_lines = Vec::new();
            brief_lines.push(format!(
                "Build failed with {} errors after healing:",
                error_count
            ));

            for diag in diags.iter().take(3) {
                brief_lines.push(format!("- {}: {}", diag.file.display(), diag.message));
                if let Some(line) = diag.line {
                    if let Ok(content) = fs::read_to_string(&diag.file) {
                        let lang = Lang::from_path(&diag.file);
                        if let Ok(slice) =
                            scout_code::slice::backward_slice(&content, lang, line, None)
                        {
                            brief_lines.push(format!("  Slice at line {line}:"));
                            for l in slice.sliced_text.lines().take(5) {
                                brief_lines.push(format!("    | {l}"));
                            }
                        }
                    }
                }
            }

            let _ = guard.rollback_now();
            return Ok(failure_receipt(
                TxOutcome::BuildFailedAfterHeal {
                    healed_count: healed_diagnostics,
                    remaining_errors: error_count,
                },
                applied_morphs,
                applied_patches,
                healed_diagnostics,
                start_time.elapsed().as_millis() as u64,
                req.session_id.clone(),
                Some(brief_lines.join("\n")),
            ));
        }
    }

    // =========================================================================
    // Stage 7: Impact Testing (Selective Test Discovery & Execution)
    // =========================================================================
    let mut failing_tests: Vec<String> = Vec::new();

    if req.run_impacted_tests {
        let mut affected_tests: HashSet<String> = HashSet::new();

        if let Some(store) = store {
            let conn = store.conn();
            for file in &modified_files {
                let rel = file
                    .strip_prefix(&root)
                    .unwrap_or(file)
                    .to_string_lossy()
                    .to_string();
                if let Ok(impact) = scout_code::impact::analyze_impact(
                    conn,
                    &rel,
                    req.impact_config.max_depth,
                    req.impact_config.min_confidence,
                ) {
                    for t in impact.affected_tests {
                        affected_tests.insert(t);
                    }
                }
            }
        }

        if affected_tests.is_empty() {
            if let Some(warm) = crate::speculative_cache::load_speculative_cache(
                &root,
                std::time::Duration::from_secs(60),
            ) {
                for t in warm.impacted_tests {
                    affected_tests.insert(t);
                }
            }
        }

        if !affected_tests.is_empty() {
            let mut test_list: Vec<String> = affected_tests.into_iter().collect();
            if let Some(max_t) = req.impact_config.max_tests {
                test_list.truncate(max_t);
            }

            let base_test_cmd = req
                .impact_config
                .base_command
                .clone()
                .unwrap_or_else(|| detect_test_command(&root));

            let impact_cmd =
                scout_code::impact::build_impact_test_command(&base_test_cmd, &test_list);
            let timeout =
                std::time::Duration::from_secs(req.impact_config.timeout_secs.unwrap_or(30));
            let test_out = crate::runner::run(&impact_cmd, &root, timeout)?;

            let parsed_test = crate::parsers::parse(
                &impact_cmd,
                &format!("{}\n{}", test_out.stdout, test_out.stderr),
            );
            if test_out.exit_code != Some(0)
                || test_out.timed_out
                || !parsed_test.failing_tests.is_empty()
            {
                for ft in parsed_test.failing_tests {
                    failing_tests.push(ft.name);
                }
                if failing_tests.is_empty() {
                    failing_tests.extend(test_list);
                }
            }
        }
    }

    // =========================================================================
    // Stage 8: Ephemeral Runtime Tracing on Test Failure
    // =========================================================================
    if !failing_tests.is_empty() {
        let mut trace_attached = false;
        let mut brief_desc = format!("Impact tests failed: {}", failing_tests.join(", "));

        if req.auto_trace_on_test_failure {
            // Find first modified file and run trace
            if let Some(target_file) = modified_files
                .iter()
                .find(|p| p.extension().is_some_and(|e| e == "rs"))
            {
                let target_fn = failing_tests[0].clone();
                let test_cmd = format!("cargo test --test {}", failing_tests[0]);
                if let Ok(timeline) = crate::trace_runner::trace_failing_test(
                    target_file,
                    &target_fn,
                    &test_cmd,
                    &root,
                ) {
                    trace_attached = true;
                    brief_desc.push_str("\n\n");
                    brief_desc.push_str(&timeline.to_markdown_table());
                }
            }
        }

        let _ = guard.rollback_now();
        return Ok(failure_receipt(
            TxOutcome::TestsFailedWithTrace {
                failed_tests: failing_tests,
                trace_attached,
            },
            applied_morphs,
            applied_patches,
            healed_diagnostics,
            start_time.elapsed().as_millis() as u64,
            req.session_id.clone(),
            Some(brief_desc),
        ));
    }

    // =========================================================================
    // Stage 9: Disarm Guard on Full Success & Return Receipt
    // =========================================================================
    guard.disarm(); // Commit all modifications to disk!

    let elapsed_ms = start_time.elapsed().as_millis() as u64;
    let brief = format!(
        "Transaction succeeded: {} morphs, {} patches applied, {} diagnostics healed in {}ms.",
        applied_morphs, applied_patches, healed_diagnostics, elapsed_ms
    );

    Ok(TxReceipt {
        outcome: TxOutcome::Success,
        applied_morphs,
        applied_patches,
        healed_diagnostics,
        elapsed_ms,
        rolled_back: false,
        session_id: req.session_id,
        brief: Some(brief),
    })
}

fn acquire_tx_lock(root: &Path) -> Result<Option<fs::File>> {
    let _ = fs::create_dir_all(scout_core::paths::state_dir(root));
    let lock_path = scout_core::paths::tx_lock_path(root);

    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .context("Opening transaction lock file")?;

    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        // Non-blocking exclusive lock
        let fd = file.as_raw_fd();
        let ret = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if ret != 0 {
            let err = std::io::Error::last_os_error();
            anyhow::bail!("Workspace transaction lock is currently held by another process: {err}");
        }
    }

    Ok(Some(file))
}

fn detect_check_command(root: &Path) -> Option<String> {
    if root.join("Cargo.toml").exists() {
        Some("cargo check --message-format=json --all-targets".to_string())
    } else if root.join("package.json").exists() {
        Some("npx tsc --noEmit --pretty false".to_string())
    } else if root.join("go.mod").exists() {
        Some("go vet ./...".to_string())
    } else {
        None
    }
}

fn detect_test_command(root: &Path) -> String {
    if root.join("Cargo.toml").exists() {
        "cargo test".to_string()
    } else if root.join("package.json").exists() {
        "npm test".to_string()
    } else if root.join("go.mod").exists() {
        "go test ./...".to_string()
    } else {
        "cargo test".to_string()
    }
}

fn failure_receipt(
    outcome: TxOutcome,
    applied_morphs: usize,
    applied_patches: usize,
    healed_diagnostics: usize,
    elapsed_ms: u64,
    session_id: Option<String>,
    brief: Option<String>,
) -> TxReceipt {
    TxReceipt {
        outcome,
        applied_morphs,
        applied_patches,
        healed_diagnostics,
        elapsed_ms,
        rolled_back: true,
        session_id,
        brief,
    }
}

pub fn check_bracket_balance(source: &str) -> bool {
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escape = false;

    let chars: Vec<char> = source.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        let ch = chars[i];

        if escape {
            escape = false;
            i += 1;
            continue;
        }

        if ch == '\\' && in_string {
            escape = true;
            i += 1;
            continue;
        }

        if !in_string && ch == '/' && i + 1 < len {
            if chars[i + 1] == '/' {
                i += 2;
                while i < len && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            } else if chars[i + 1] == '*' {
                i += 2;
                while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
        }

        if ch == '"' {
            in_string = !in_string;
            i += 1;
            continue;
        }

        if in_string {
            i += 1;
            continue;
        }

        if ch == '\'' {
            // Check if this is a character literal vs a lifetime or label
            if i + 2 < len && chars[i + 2] == '\'' && chars[i + 1] != '\\' {
                // e.g. 'c'
                i += 3;
                continue;
            } else if i + 3 < len && chars[i + 1] == '\\' && chars[i + 3] == '\'' {
                // e.g. '\n' or '\''
                i += 4;
                continue;
            } else if i + 1 < len && chars[i + 1] == '\\' {
                // e.g. '\u{1f600}'
                let mut k = i + 2;
                while k < len && k < i + 12 && chars[k] != '\'' && chars[k] != '\n' {
                    k += 1;
                }
                if k < len && chars[k] == '\'' {
                    i = k + 1;
                    continue;
                }
            } else {
                // Lifetime or loop label: 'static, 'a, etc.
                i += 1;
                while i < len && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                continue;
            }
        }

        match ch {
            '{' | '(' | '[' => stack.push(ch),
            '}' => {
                if stack.pop() != Some('{') {
                    return false;
                }
            }
            ')' => {
                if stack.pop() != Some('(') {
                    return false;
                }
            }
            ']' => {
                if stack.pop() != Some('[') {
                    return false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    stack.is_empty() && !in_string
}

fn find_first_syntax_error(node: tree_sitter::Node) -> Option<(usize, usize, String)> {
    if node.is_error() || node.is_missing() {
        let pos = node.start_position();
        let msg = if node.is_missing() {
            format!("Missing expected syntax token at line {}", pos.row + 1)
        } else {
            format!(
                "Syntax error at line {}, column {}",
                pos.row + 1,
                pos.column + 1
            )
        };
        return Some((pos.row + 1, pos.column + 1, msg));
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(err) = find_first_syntax_error(child) {
            return Some(err);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn test_check_bracket_balance_valid_and_invalid() {
        assert!(check_bracket_balance("fn main() { let x = (1 + 2); }"));
        assert!(check_bracket_balance("let s = \"unclosed { in string\";"));
        assert!(check_bracket_balance(
            "pub fn foo() -> &'static str { \"ok\" }"
        ));
        assert!(check_bracket_balance(
            "let c = 'a'; let nl = '\\n'; let q = '\'';"
        ));
        assert!(check_bracket_balance(
            "// unclosed { in comment\nfn bar() {}"
        ));
        assert!(!check_bracket_balance("fn main() { let x = (1 + 2); ")); // missing '}'
        assert!(!check_bracket_balance("fn main() { let x = [1, 2); }")); // mismatched ')'
    }

    #[test]
    fn test_tx_successful_file_write_and_commit() {
        let tmp = tempdir().unwrap();
        let target_file = tmp.path().join("src/lib.rs");

        let req = TxRequest {
            patches: vec![PatchOp::file_write(
                "src/lib.rs",
                "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
            )],
            auto_format: false,
            auto_heal: false,
            run_impacted_tests: false,
            auto_trace_on_test_failure: false,
            ..Default::default()
        };

        let receipt = execute_tx_in(tmp.path(), None, req).unwrap();
        assert!(receipt.outcome.is_success());
        assert!(!receipt.rolled_back);
        assert_eq!(receipt.applied_patches, 1);
        assert!(target_file.exists());
        assert_eq!(
            fs::read_to_string(&target_file).unwrap(),
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n"
        );
    }

    #[test]
    fn test_tx_rollback_on_invalid_syntax() {
        let tmp = tempdir().unwrap();
        let lib_path = tmp.path().join("src/lib.rs");
        fs::create_dir_all(lib_path.parent().unwrap()).unwrap();
        fs::write(&lib_path, "pub fn original() {}\n").unwrap();

        let req = TxRequest {
            patches: vec![PatchOp::file_write(
                "src/lib.rs",
                "pub fn broken() { unclosed brace",
            )],
            auto_format: false,
            auto_heal: false,
            run_impacted_tests: false,
            auto_trace_on_test_failure: false,
            ..Default::default()
        };

        let receipt = execute_tx_in(tmp.path(), None, req).unwrap();
        assert!(receipt.rolled_back);
        match receipt.outcome {
            TxOutcome::RejectedInvalidSyntax { file, .. } => {
                let canonical_file = file.canonicalize().unwrap_or(file);
                let canonical_expected =
                    lib_path.canonicalize().unwrap_or_else(|_| lib_path.clone());
                assert_eq!(canonical_file, canonical_expected);
            }
            other => panic!("Expected RejectedInvalidSyntax, got: {:?}", other),
        }

        // File should be restored byte-for-byte to original
        assert_eq!(
            fs::read_to_string(&lib_path).unwrap(),
            "pub fn original() {}\n"
        );
    }

    #[test]
    fn test_tx_created_file_cleanup_on_rollback() {
        let tmp = tempdir().unwrap();
        let existing = tmp.path().join("src/lib.rs");
        fs::create_dir_all(existing.parent().unwrap()).unwrap();
        fs::write(&existing, "pub fn ok() {}\n").unwrap();

        let newly_created = tmp.path().join("src/new_mod.rs");

        let req = TxRequest {
            patches: vec![
                PatchOp::file_write("src/new_mod.rs", "pub fn new_code() {}\n"),
                PatchOp::file_write("src/lib.rs", "pub fn broken( { missing paren\n"),
            ],
            auto_format: false,
            auto_heal: false,
            run_impacted_tests: false,
            auto_trace_on_test_failure: false,
            ..Default::default()
        };

        let receipt = execute_tx_in(tmp.path(), None, req).unwrap();
        assert!(receipt.rolled_back);

        // Created file should be deleted upon rollback
        assert!(!newly_created.exists());
        // Existing file should be restored byte-for-byte
        assert_eq!(fs::read_to_string(&existing).unwrap(), "pub fn ok() {}\n");
    }

    #[test]
    fn test_tx_deleted_file_restoration_on_rollback() {
        let tmp = tempdir().unwrap();
        let victim = tmp.path().join("src/victim.rs");
        fs::create_dir_all(victim.parent().unwrap()).unwrap();
        fs::write(&victim, "pub fn victim() { println!(\"alive\"); }\n").unwrap();

        let req = TxRequest {
            patches: vec![
                PatchOp::FileDelete {
                    path: PathBuf::from("src/victim.rs"),
                },
                PatchOp::file_write("src/broken.rs", "invalid syntax (("),
            ],
            auto_format: false,
            auto_heal: false,
            run_impacted_tests: false,
            auto_trace_on_test_failure: false,
            ..Default::default()
        };

        let receipt = execute_tx_in(tmp.path(), None, req).unwrap();
        assert!(receipt.rolled_back);

        // Victim file must be restored byte-for-byte
        assert!(victim.exists());
        assert_eq!(
            fs::read_to_string(&victim).unwrap(),
            "pub fn victim() { println!(\"alive\"); }\n"
        );
    }
}
