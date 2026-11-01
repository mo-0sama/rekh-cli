//! Closed-loop deterministic compiler and linter diagnostic auto-healer.
//!
//! Provides three diagnostic repair channels:
//! - Channel 1: Exact machine-applicable suggestions (e.g. from `cargo check --message-format=json`, ESLint, or line-col fallback).
//! - Channel 2: Missing import resolution via index symbols and PageRank ranking.
//! - Channel 3: Scoped receiver member typo repair using restricted Damerau-Levenshtein distance (d <= 2).
//!
//! Guaranteed monotonic error reduction and crash-safe byte-for-byte rollback via `WorkspaceRollbackGuard`.

use anyhow::{Context, Result};
use rusqlite::Connection;
use scout_core::heal::{
    AppliedFix, DiagnosticChannel, HealReport, HealRequest, HealStrategy,
};
use scout_core::{Diagnostic, Severity};
use scout_store::snapshot::WorkspaceRollbackGuard;
use scout_store::Store;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use xxhash_rust::xxh3::xxh3_64;

/// Structured compiler diagnostic item with resolved file and byte span.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CompilerDiagnosticItem {
    pub file: PathBuf,
    pub line: Option<usize>,
    pub col: Option<usize>,
    pub byte_span: Option<(usize, usize)>,
    pub code: Option<String>,
    pub severity: Severity,
    pub message: String,
    pub suggestions: Vec<CompilerSuggestion>,
}

impl From<Diagnostic> for CompilerDiagnosticItem {
    fn from(d: Diagnostic) -> Self {
        CompilerDiagnosticItem {
            file: d.file.map(PathBuf::from).unwrap_or_default(),
            line: d.line.map(|l| l as usize),
            col: d.col.map(|c| c as usize),
            byte_span: None,
            code: d.code,
            severity: d.severity,
            message: d.message,
            suggestions: Vec::new(),
        }
    }
}

impl From<CompilerDiagnosticItem> for Diagnostic {
    fn from(item: CompilerDiagnosticItem) -> Self {
        Diagnostic {
            severity: item.severity,
            message: item.message,
            file: Some(item.file.to_string_lossy().to_string()),
            line: item.line.map(|l| l as u32),
            col: item.col.map(|c| c as u32),
            code: item.code,
        }
    }
}

/// Machine-applicable suggestion harvested directly from compiler JSON or parser notes.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CompilerSuggestion {
    pub file: PathBuf,
    pub byte_span: (usize, usize),
    pub replacement: String,
    pub applicability: SuggestionApplicability,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SuggestionApplicability {
    MachineApplicable,
    MaybeIncorrect,
    HasPlaceholders,
    Unspecified,
}

/// Closed-loop deterministic auto-healer entry point adhering to PROJECT.md interface contract.
pub fn execute_heal(req: HealRequest) -> Result<HealReport> {
    let current_dir = std::env::current_dir().context("Getting current directory")?;
    let db_path = current_dir.join(".scout").join("scout.db");
    if db_path.exists() {
        if let Ok(store) = Store::open(&current_dir) {
            return execute_heal_in(&current_dir, req, Some(&store));
        }
    }
    execute_heal_in(&current_dir, req, None)
}

/// Full-featured execution of the closed-loop auto-healer in `root`.
pub fn execute_heal_in(
    root: &Path,
    req: HealRequest,
    store: Option<&Store>,
) -> Result<HealReport> {
    let start_time = Instant::now();
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());

    // 1. Determine check command
    let check_cmd = req.check_command.clone().unwrap_or_else(|| {
        if root.join("Cargo.toml").exists() {
            "cargo check --message-format=json --all-targets".to_string()
        } else if root.join("package.json").exists() {
            "npx tsc --noEmit --pretty false".to_string()
        } else if root.join("go.mod").exists() {
            "go vet ./...".to_string()
        } else {
            "cargo check --message-format=json --all-targets".to_string()
        }
    });

    // 2. Initial compile run (Check warm speculative shadow cache first!)
    let mut current_diagnostics = if let Some(warm) =
        crate::speculative::load_speculative_cache(&root, std::time::Duration::from_secs(60))
    {
        if warm.is_clean() {
            return Ok(HealReport {
                initial_error_count: 0,
                final_error_count: 0,
                applied_fixes: Vec::new(),
                rolled_back: false,
                elapsed_ms: start_time.elapsed().as_millis() as u64,
                remaining_diagnostics: Vec::new(),
            });
        }
        if req.dry_run {
            if let Some(mut rep) = warm.heal_report {
                rep.elapsed_ms = start_time.elapsed().as_millis() as u64;
                return Ok(rep);
            }
        }
        warm.diagnostics.into_iter().map(CompilerDiagnosticItem::from).collect()
    } else {
        let initial_output =
            crate::runner::run(&check_cmd, &root, std::time::Duration::from_secs(45))?;
        ingest_diagnostics(
            &initial_output.stdout,
            &initial_output.stderr,
            &check_cmd,
            &root,
        )
    };
    let initial_error_count = current_diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();

    if initial_error_count == 0 {
        return Ok(HealReport {
            initial_error_count: 0,
            final_error_count: 0,
            applied_fixes: Vec::new(),
            rolled_back: false,
            elapsed_ms: start_time.elapsed().as_millis() as u64,
            remaining_diagnostics: Vec::new(),
        });
    }

    // 3. Snapshot active target files via WorkspaceRollbackGuard
    let mut target_files: Vec<PathBuf> = if req.targets.is_empty() {
        current_diagnostics
            .iter()
            .map(|d| d.file.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect()
    } else {
        req.targets
            .iter()
            .map(|p| if p.is_absolute() { p.clone() } else { root.join(p) })
            .collect()
    };
    target_files.retain(|p: &PathBuf| p.exists() && p.is_file());

    let mut guard = WorkspaceRollbackGuard::snapshot(&target_files)?;
    let mut applied_fixes = Vec::new();
    let mut current_error_count = initial_error_count;
    let mut rolled_back = false;

    // 4. Circuit Breaker Check (if session_id provided)
    if let (Some(ref session_id), Some(store)) = (&req.session_id, store) {
        let conn = store.conn();
        let turn = store.advance_session_turn(session_id)?;

        let git_diff_hash = compute_git_diff_hash(&root);
        let error_codes: Vec<String> = current_diagnostics
            .iter()
            .filter_map(|d| d.code.clone())
            .collect();
        let error_sig_hash = compute_error_sig_hash(&error_codes);
        let top_error = error_codes.first().cloned();

        // Record turn state for historical circuit breaker tracking
        let state_record = scout_store::migrations::SessionTurnStateRecord {
            session_id: session_id.clone(),
            turn_seq: turn,
            git_diff_hash: git_diff_hash.clone(),
            error_signature_hash: error_sig_hash.clone(),
            top_error_code: top_error,
            error_count: initial_error_count,
            created_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
        };
        let _ = scout_store::migrations::insert_turn_state(conn, &state_record);

        // Check state oscillation (A -> B -> A)
        if let Ok(Some(_prev_turn)) = scout_store::migrations::check_state_oscillation(
            conn,
            session_id,
            turn,
            &git_diff_hash,
            &error_sig_hash,
        ) {
            let _ = guard.rollback_now();
            return Ok(HealReport {
                initial_error_count,
                final_error_count: initial_error_count,
                applied_fixes: Vec::new(),
                rolled_back: true,
                elapsed_ms: start_time.elapsed().as_millis() as u64,
                remaining_diagnostics: to_core_diagnostics(&current_diagnostics),
            });
        }

        // Check error stagnation (same code 2 turns in a row)
        if let Ok(Some(_)) =
            scout_store::migrations::check_error_stagnation(conn, session_id, turn, 2)
        {
            let _ = guard.rollback_now();
            return Ok(HealReport {
                initial_error_count,
                final_error_count: initial_error_count,
                applied_fixes: Vec::new(),
                rolled_back: true,
                elapsed_ms: start_time.elapsed().as_millis() as u64,
                remaining_diagnostics: to_core_diagnostics(&current_diagnostics),
            });
        }
    }

    // 5. Monotonic Verification Loop (max_iterations, default 2)
    for _iter in 0..req.max_iterations {
        let mut candidate_fixes = Vec::new();

        if req.enabled_channels.contains(&DiagnosticChannel::CompilerSuggestion) {
            candidate_fixes.extend(harvest_channel_1_suggestions(&current_diagnostics));
        }

        if let Some(store) = store {
            let conn = store.conn();
            if req.enabled_channels.contains(&DiagnosticChannel::MissingImport) {
                if let Ok(imports) = harvest_channel_2_imports(&current_diagnostics, conn, &root) {
                    candidate_fixes.extend(imports);
                }
            }
            if req.enabled_channels.contains(&DiagnosticChannel::MemberTypo) {
                if let Ok(typos) = harvest_channel_3_typos(&current_diagnostics, conn) {
                    candidate_fixes.extend(typos);
                }
            }
        }

        if candidate_fixes.is_empty() {
            break;
        }

        if req.dry_run {
            return Ok(HealReport {
                initial_error_count,
                final_error_count: current_error_count,
                applied_fixes: candidate_fixes,
                rolled_back: false,
                elapsed_ms: start_time.elapsed().as_millis() as u64,
                remaining_diagnostics: to_core_diagnostics(&current_diagnostics),
            });
        }

        // Apply edits grouped by file with reverse-byte-offset splice
        let mut file_groups: HashMap<PathBuf, Vec<AppliedFix>> = HashMap::new();
        for fix in candidate_fixes {
            file_groups.entry(fix.file.clone()).or_default().push(fix);
        }

        let mut round_applied = Vec::new();
        for (file_path, edits) in file_groups {
            let Ok(mut content) = fs::read(&file_path) else {
                continue;
            };
            let applied = apply_edits_to_buffer(&mut content, edits);
            if !applied.is_empty() && fs::write(&file_path, content).is_ok() {
                round_applied.extend(applied);
            }
        }

        if round_applied.is_empty() {
            break;
        }

        // Re-execute compiler check command
        let post_output = crate::runner::run(&check_cmd, &root, std::time::Duration::from_secs(45))?;
        let new_diagnostics = ingest_diagnostics(&post_output.stdout, &post_output.stderr, &check_cmd, &root);
        let new_error_count = new_diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();

        // Monotonic check: error count MUST strictly decrease
        if new_error_count >= current_error_count {
            // Rollback immediately
            let _ = guard.rollback_now();
            rolled_back = true;
            break;
        }

        // Monotonic reduction achieved
        current_error_count = new_error_count;
        current_diagnostics = new_diagnostics;
        applied_fixes.extend(round_applied);

        if current_error_count == 0 {
            break; // Clean build!
        }
    }

    // 6. Commit or Final Rollback
    if !rolled_back && current_error_count < initial_error_count {
        guard.disarm(); // Commit changes to disk
    } else if !rolled_back && current_error_count >= initial_error_count {
        let _ = guard.rollback_now();
        rolled_back = true;
    }

    Ok(HealReport {
        initial_error_count,
        final_error_count: if rolled_back {
            initial_error_count
        } else {
            current_error_count
        },
        applied_fixes: if rolled_back {
            Vec::new()
        } else {
            applied_fixes
        },
        rolled_back,
        elapsed_ms: start_time.elapsed().as_millis() as u64,
        remaining_diagnostics: to_core_diagnostics(&current_diagnostics),
    })
}

/// Ingest diagnostics from stdout/stderr, attempting JSON parsing first, falling back to human parsers.
pub fn ingest_diagnostics(
    stdout: &str,
    stderr: &str,
    cmd: &str,
    root: &Path,
) -> Vec<CompilerDiagnosticItem> {
    let mut items = parse_cargo_json(stdout, root);
    if items.is_empty() && stderr.contains("\"reason\":\"compiler-message\"") {
        items = parse_cargo_json(stderr, root);
    }

    if items.is_empty() {
        // Fall back to human-readable parser in scout_shell::parsers
        let combined = scout_pack::ansi::clean(&format!("{stdout}\n{stderr}"));
        let parsed = crate::parsers::parse(cmd, &combined);
        for diag in parsed.diagnostics {
            let file_path = match diag.file {
                Some(ref f) => {
                    let p = Path::new(f);
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        root.join(p)
                    }
                }
                None => continue,
            };

            let byte_span = if let (Some(l), Some(c)) = (diag.line, diag.col) {
                if let Ok(content) = fs::read_to_string(&file_path) {
                    line_col_to_byte_offset(&content, l as usize, c as usize)
                        .map(|o| (o, o))
                } else {
                    None
                }
            } else {
                None
            };

            items.push(CompilerDiagnosticItem {
                file: file_path,
                line: diag.line.map(|l| l as usize),
                col: diag.col.map(|c| c as usize),
                byte_span,
                code: diag.code,
                severity: diag.severity,
                message: diag.message,
                suggestions: Vec::new(),
            });
        }
    }

    items
}

/// Parse cargo check --message-format=json NDJSON stream.
pub fn parse_cargo_json(stdout: &str, root: &Path) -> Vec<CompilerDiagnosticItem> {
    let mut items = Vec::new();

    for line in stdout.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }

        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };

        if v.get("reason").and_then(|r| r.as_str()) != Some("compiler-message") {
            continue;
        }

        let Some(msg) = v.get("message") else {
            continue;
        };
        let level = msg.get("level").and_then(|l| l.as_str()).unwrap_or("");
        let severity = match level {
            "error" => Severity::Error,
            "warning" => Severity::Warning,
            _ => continue,
        };

        let message_text = msg
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        let code = msg
            .get("code")
            .and_then(|c| c.get("code"))
            .and_then(|c| c.as_str())
            .map(str::to_string);

        let mut primary_span = None;
        let mut primary_file = None;
        let mut line_no = None;
        let mut col_no = None;

        if let Some(spans) = msg.get("spans").and_then(|s| s.as_array()) {
            for span in spans {
                let is_primary = span
                    .get("is_primary")
                    .and_then(|p| p.as_bool())
                    .unwrap_or(false);
                if is_primary {
                    if let Some(f) = span.get("file_name").and_then(|f| f.as_str()) {
                        let p = Path::new(f);
                        primary_file = Some(if p.is_absolute() { p.to_path_buf() } else { root.join(p) });
                    }
                    let byte_start = span
                        .get("byte_start")
                        .and_then(|b| b.as_u64())
                        .map(|b| b as usize);
                    let byte_end = span
                        .get("byte_end")
                        .and_then(|b| b.as_u64())
                        .map(|b| b as usize);
                    if let (Some(s), Some(e)) = (byte_start, byte_end) {
                        primary_span = Some((s, e));
                    }
                    line_no = span
                        .get("line_start")
                        .and_then(|l| l.as_u64())
                        .map(|l| l as usize);
                    col_no = span
                        .get("column_start")
                        .and_then(|c| c.as_u64())
                        .map(|c| c as usize);
                    break;
                }
            }
        }

        let Some(file_path) = primary_file else {
            continue;
        };

        // Harvest children suggestions
        let mut suggestions = Vec::new();
        if let Some(children) = msg.get("children").and_then(|c| c.as_array()) {
            for child in children {
                let child_msg = child
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(str::to_string);
                if let Some(spans) = child.get("spans").and_then(|s| s.as_array()) {
                    for span in spans {
                        let app = span.get("suggestion_applicability").and_then(|a| a.as_str());
                        let applicability = match app {
                            Some("MachineApplicable") => SuggestionApplicability::MachineApplicable,
                            Some("MaybeIncorrect") => SuggestionApplicability::MaybeIncorrect,
                            Some("HasPlaceholders") => SuggestionApplicability::HasPlaceholders,
                            _ => SuggestionApplicability::Unspecified,
                        };

                        let repl = span.get("suggested_replacement").and_then(|r| r.as_str());
                        let span_file = span
                            .get("file_name")
                            .and_then(|f| f.as_str())
                            .map(|f| {
                                let p = Path::new(f);
                                if p.is_absolute() { p.to_path_buf() } else { root.join(p) }
                            });
                        let byte_start = span
                            .get("byte_start")
                            .and_then(|b| b.as_u64())
                            .map(|b| b as usize);
                        let byte_end = span
                            .get("byte_end")
                            .and_then(|b| b.as_u64())
                            .map(|b| b as usize);

                        if let (Some(r), Some(f), Some(s), Some(e)) =
                            (repl, span_file, byte_start, byte_end)
                        {
                            suggestions.push(CompilerSuggestion {
                                file: f,
                                byte_span: (s, e),
                                replacement: r.to_string(),
                                applicability,
                                message: child_msg.clone(),
                            });
                        }
                    }
                }
            }
        }

        items.push(CompilerDiagnosticItem {
            file: file_path,
            line: line_no,
            col: col_no,
            byte_span: primary_span,
            code,
            severity,
            message: message_text,
            suggestions,
        });
    }

    items
}

/// Convert 1-indexed (line, col) to 0-based byte offset in a UTF-8 buffer.
pub fn line_col_to_byte_offset(content: &str, line: usize, col: usize) -> Option<usize> {
    if line == 0 || col == 0 {
        return None;
    }
    let mut current_line = 1;
    let mut current_byte = 0;

    for (i, b) in content.as_bytes().iter().enumerate() {
        if current_line == line {
            let line_slice = &content[current_byte..];
            let char_offset = line_slice
                .chars()
                .take(col.saturating_sub(1))
                .map(|c| c.len_utf8())
                .sum::<usize>();
            return Some((current_byte + char_offset).min(content.len()));
        }
        if *b == b'\n' {
            current_line += 1;
            current_byte = i + 1;
        }
    }

    if current_line == line {
        let line_slice = &content[current_byte..];
        let char_offset = line_slice
            .chars()
            .take(col.saturating_sub(1))
            .map(|c| c.len_utf8())
            .sum::<usize>();
        return Some((current_byte + char_offset).min(content.len()));
    }
    None
}

// =========================================================================
// Channel 1: Compiler Machine-Applicable Suggestions & Reverse Splicing
// =========================================================================

pub fn harvest_channel_1_suggestions(diagnostics: &[CompilerDiagnosticItem]) -> Vec<AppliedFix> {
    let mut fixes = Vec::new();
    for diag in diagnostics {
        for s in &diag.suggestions {
            if s.applicability == SuggestionApplicability::MachineApplicable {
                fixes.push(AppliedFix {
                    file: s.file.clone(),
                    start_byte: s.byte_span.0,
                    end_byte: s.byte_span.1,
                    replacement: s.replacement.clone(),
                    strategy: HealStrategy::CompilerMachineApplicable,
                    diagnostic_code: diag.code.clone(),
                    description: s.message.clone().or_else(|| Some(diag.message.clone())),
                });
            }
        }
    }
    fixes
}

/// Apply a sequence of edits to a byte buffer descending by start byte,
/// automatically discarding overlapping edits to prevent offset drift and AST corruption.
pub fn apply_edits_to_buffer(source: &mut Vec<u8>, mut edits: Vec<AppliedFix>) -> Vec<AppliedFix> {
    AppliedFix::sort_reverse_offset(&mut edits);

    let mut applied = Vec::new();
    let mut last_start = usize::MAX;

    for edit in edits {
        if edit.end_byte <= last_start
            && edit.end_byte <= source.len()
            && edit.start_byte <= edit.end_byte
        {
            source.splice(
                edit.start_byte..edit.end_byte,
                edit.replacement.as_bytes().iter().cloned(),
            );
            last_start = edit.start_byte;
            applied.push(edit);
        }
    }
    applied
}

// =========================================================================
// Channel 2: Auto-Import Resolution via `scout-index`
// =========================================================================

pub fn harvest_channel_2_imports(
    diagnostics: &[CompilerDiagnosticItem],
    conn: &Connection,
    root: &Path,
) -> Result<Vec<AppliedFix>> {
    let mut fixes = Vec::new();
    let mut already_injected: HashSet<(PathBuf, String)> = HashSet::new();

    for diag in diagnostics {
        let Some(ref code) = diag.code else {
            continue;
        };
        let is_missing_import = match code.as_str() {
            "E0412" | "E0425" | "E0433" => true, // Rust
            "TS2304" | "TS2552" => true,          // TypeScript
            "CS0246" | "CS0103" => true,          // C#
            "F821" => true,                       // Python
            _ => false,
        };
        if !is_missing_import {
            continue;
        }

        let Some(symbol) = extract_unresolved_symbol(&diag.message) else {
            continue;
        };

        if already_injected.contains(&(diag.file.clone(), symbol.clone())) {
            continue;
        }

        // Query candidate exports from SQLite symbols table
        let mut stmt = conn.prepare(
            "SELECT path, name, kind, line_start, line_end, signature, parent 
             FROM symbols 
             WHERE name = ?1 
             ORDER BY (path NOT LIKE '%test%') DESC, (path NOT LIKE '%fixture%') DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![symbol], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;

        let candidates: Vec<(String, String, String)> = rows.flatten().collect();
        if candidates.is_empty() {
            continue;
        }

        // Disambiguation rule: pick single unique candidate or filter by directory proximity
        let chosen_path = if candidates.len() == 1 {
            &candidates[0].0
        } else {
            // Check if there is a dominant candidate with most references
            let mut top_cand: Option<&String> = None;
            let mut max_refs = 0;
            let mut tied = false;

            for (cand_path, cand_name, _) in &candidates {
                let cnt: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM refs WHERE path = ?1 AND name = ?2",
                        rusqlite::params![cand_path, cand_name],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                let cnt = cnt as usize;
                if cnt > max_refs {
                    max_refs = cnt;
                    top_cand = Some(cand_path);
                    tied = false;
                } else if cnt == max_refs && cnt > 0 {
                    tied = true;
                }
            }

            if tied || top_cand.is_none() {
                // Ambiguous: skip to prevent incorrect speculative imports
                continue;
            }
            top_cand.unwrap()
        };

        let target_content = fs::read_to_string(&diag.file).unwrap_or_default();
        let (insert_offset, import_stmt) =
            synthesize_import_statement(&diag.file, &target_content, &symbol, chosen_path, root);

        // Avoid duplicate imports
        if target_content.contains(import_stmt.trim()) {
            continue;
        }

        already_injected.insert((diag.file.clone(), symbol.clone()));

        fixes.push(AppliedFix {
            file: diag.file.clone(),
            start_byte: insert_offset,
            end_byte: insert_offset,
            replacement: import_stmt.clone(),
            strategy: HealStrategy::AutoImportInjection {
                symbol,
                import_stmt,
            },
            diagnostic_code: Some(code.clone()),
            description: Some(format!("Auto-imported from {chosen_path}")),
        });
    }

    Ok(fixes)
}

pub fn extract_unresolved_symbol(msg: &str) -> Option<String> {
    static RE_RUST_TYPE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_RUST_VAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_TS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_CS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_FALLBACK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let re_type =
        RE_RUST_TYPE.get_or_init(|| regex::Regex::new(r"cannot find type `([^`]+)`").unwrap());
    let re_val =
        RE_RUST_VAL.get_or_init(|| regex::Regex::new(r"cannot find value `([^`]+)`").unwrap());
    let re_ts =
        RE_TS.get_or_init(|| regex::Regex::new(r"Cannot find name '([^']+)'").unwrap());
    let re_cs = RE_CS.get_or_init(|| {
        regex::Regex::new(r"(?:type or namespace name|name) '([^']+)'").unwrap()
    });
    let re_fb = RE_FALLBACK.get_or_init(|| regex::Regex::new(r"`([^`]+)`|'([^']+)'").unwrap());

    if let Some(c) = re_type.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_val.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_ts.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_cs.captures(msg) {
        return Some(c[1].to_string());
    }
    if let Some(c) = re_fb.captures(msg) {
        if let Some(m) = c.get(1).or_else(|| c.get(2)) {
            return Some(m.as_str().to_string());
        }
    }
    None
}

pub fn synthesize_import_statement(
    target_file: &Path,
    target_content: &str,
    symbol: &str,
    source_rel_path: &str,
    _root: &Path,
) -> (usize, String) {
    let is_rust = target_file.extension().and_then(|e| e.to_str()) == Some("rs");
    let is_ts = target_file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e == "ts" || e == "tsx" || e == "js" || e == "jsx");

    if is_rust {
        // Module path synthesis: src/models/user.rs -> crate::models::user::Symbol
        let mod_path = source_rel_path
            .trim_start_matches("src/")
            .trim_end_matches(".rs")
            .replace('/', "::");
        let import_stmt = if mod_path.is_empty() || mod_path == "lib" || mod_path == "main" {
            format!("use crate::{symbol};\n")
        } else {
            format!("use crate::{mod_path}::{symbol};\n")
        };

        // Find insertion point: after last existing `use ...;` line
        let mut insert_offset = 0;
        let mut found_use = false;
        let mut byte_offset = 0;
        for line in target_content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("use ") && trimmed.ends_with(';') {
                insert_offset = byte_offset + line.len() + 1;
                found_use = true;
            }
            byte_offset += line.len() + 1;
        }

        // If no use statements found, insert after module doc comments/inner attributes
        if !found_use {
            byte_offset = 0;
            for line in target_content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("//!") || trimmed.starts_with("#![") {
                    byte_offset += line.len() + 1;
                    insert_offset = byte_offset;
                } else if !trimmed.is_empty() {
                    break;
                }
            }
        }

        (insert_offset.min(target_content.len()), import_stmt)
    } else if is_ts {
        let import_stmt = format!("import {{ {symbol} }} from './{source_rel_path}';\n");
        let mut insert_offset = 0;
        let mut byte_offset = 0;
        for line in target_content.lines() {
            let trimmed = line.trim();
            if (trimmed.starts_with("import ") || trimmed.starts_with("import {"))
                && (trimmed.ends_with(';') || trimmed.ends_with('\'') || trimmed.ends_with('"'))
            {
                insert_offset = byte_offset + line.len() + 1;
            }
            byte_offset += line.len() + 1;
        }
        (insert_offset.min(target_content.len()), import_stmt)
    } else {
        (0, format!("// import {symbol} from {source_rel_path}\n"))
    }
}

// =========================================================================
// Channel 3: Scoped Receiver Member Typo Repair (Damerau-Levenshtein d <= 2)
// =========================================================================

/// Restricted Damerau-Levenshtein edit distance supporting insertions, deletions,
/// substitutions, and adjacent character transpositions.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();

    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let mut dp = vec![vec![0usize; n + 1]; m + 1];

    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for (j, val) in dp[0].iter_mut().enumerate().take(n + 1) {
        *val = j;
    }

    for i in 1..=m {
        for j in 1..=n {
            let cost = if a_chars[i - 1] == b_chars[j - 1] {
                0
            } else {
                1
            };

            dp[i][j] = (dp[i - 1][j] + 1) // deletion
                .min(dp[i][j - 1] + 1) // insertion
                .min(dp[i - 1][j - 1] + cost); // substitution

            // Adjacent character transposition
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                dp[i][j] = dp[i][j].min(dp[i - 2][j - 2] + 1);
            }
        }
    }

    dp[m][n]
}

pub fn harvest_channel_3_typos(
    diagnostics: &[CompilerDiagnosticItem],
    conn: &Connection,
) -> Result<Vec<AppliedFix>> {
    let mut fixes = Vec::new();

    for diag in diagnostics {
        let Some(ref code) = diag.code else {
            continue;
        };
        let is_member_error = match code.as_str() {
            "E0599" | "E0609" => true,   // Rust method/field
            "TS2339" | "TS2551" => true, // TypeScript property
            "CS1061" => true,            // C# definition
            _ => false,
        };
        if !is_member_error {
            continue;
        }

        // Extract (wrong_name, receiver_type)
        let Some((wrong_name, receiver_type)) = extract_member_and_receiver(&diag.message) else {
            continue;
        };

        // Query member candidates from SQLite symbols table
        let mut stmt = conn.prepare(
            "SELECT name FROM symbols WHERE parent = ?1 AND kind IN ('function', 'field', 'method')",
        )?;
        let rows = stmt.query_map(rusqlite::params![receiver_type], |r| {
            r.get::<_, String>(0)
        })?;
        let candidates: HashSet<String> = rows.flatten().collect();

        if candidates.is_empty() {
            continue;
        }

        // Compute Damerau-Levenshtein distance with threshold min(2, len/3)
        let threshold = 2.min(wrong_name.len() / 3);
        if threshold == 0 {
            // Identifier too short (len < 3), skip to avoid false positives
            continue;
        }

        let mut best_match: Option<(String, usize)> = None;
        let mut tied = false;

        for cand in &candidates {
            let dist = damerau_levenshtein(&wrong_name, cand);
            if dist <= threshold {
                match best_match {
                    None => {
                        best_match = Some((cand.clone(), dist));
                        tied = false;
                    }
                    Some((_, best_dist)) if dist < best_dist => {
                        best_match = Some((cand.clone(), dist));
                        tied = false;
                    }
                    Some((_, best_dist)) if dist == best_dist => {
                        tied = true;
                    }
                    _ => {}
                }
            }
        }

        if tied || best_match.is_none() {
            continue;
        }

        let (fixed_name, distance) = best_match.unwrap();

        // Resolve exact byte span for the wrong identifier
        let target_content = fs::read_to_string(&diag.file).unwrap_or_default();
        let span = if let Some(s) = diag.byte_span {
            s
        } else if let (Some(l), Some(c)) = (diag.line, diag.col) {
            let offset = line_col_to_byte_offset(&target_content, l, c).unwrap_or(0);
            (offset, (offset + wrong_name.len()).min(target_content.len()))
        } else {
            continue;
        };

        fixes.push(AppliedFix {
            file: diag.file.clone(),
            start_byte: span.0,
            end_byte: span.1,
            replacement: fixed_name.clone(),
            strategy: HealStrategy::ScopedMemberTypo {
                wrong_name,
                fixed_name,
                distance: distance as u8,
            },
            diagnostic_code: Some(code.clone()),
            description: Some(format!("Corrected typo on {receiver_type}")),
        });
    }

    Ok(fixes)
}

pub fn extract_member_and_receiver(msg: &str) -> Option<(String, String)> {
    static RE_RUST_METHOD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_RUST_FIELD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_TS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let re_method = RE_RUST_METHOD.get_or_init(|| {
        regex::Regex::new(r"no method named `([^`]+)` found for (?:struct|enum|type) `([^`]+)`")
            .unwrap()
    });
    let re_field = RE_RUST_FIELD
        .get_or_init(|| regex::Regex::new(r"no field `([^`]+)` on type `([^`]+)`").unwrap());
    let re_ts = RE_TS.get_or_init(|| {
        regex::Regex::new(r"Property '([^']+)' does not exist on type '([^']+)'").unwrap()
    });

    if let Some(c) = re_method.captures(msg) {
        return Some((c[1].to_string(), c[2].to_string()));
    }
    if let Some(c) = re_field.captures(msg) {
        return Some((c[1].to_string(), c[2].to_string()));
    }
    if let Some(c) = re_ts.captures(msg) {
        return Some((c[1].to_string(), c[2].to_string()));
    }

    None
}

fn compute_git_diff_hash(root: &Path) -> String {
    let out = std::process::Command::new("git")
        .args(["diff", "HEAD", "--no-color"])
        .current_dir(root)
        .output();
    match out {
        Ok(o) if o.status.success() => format!("{:016x}", xxh3_64(&o.stdout)),
        _ => "0000000000000000".to_string(),
    }
}

fn compute_error_sig_hash(codes: &[String]) -> String {
    let mut sorted = codes.to_vec();
    sorted.sort();
    format!("{:016x}", xxh3_64(sorted.join(",").as_bytes()))
}

fn to_core_diagnostics(items: &[CompilerDiagnosticItem]) -> Vec<Diagnostic> {
    items
        .iter()
        .map(|item| Diagnostic {
            severity: item.severity,
            code: item.code.clone(),
            file: Some(item.file.to_string_lossy().to_string()),
            line: item.line.map(|l| l as u32),
            col: item.col.map(|c| c as u32),
            message: item.message.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cargo_json_machine_applicable() {
        let cargo_json = r#"{"reason":"compiler-message","package_id":"foo 0.1.0","target":{"kind":["lib"],"name":"foo"},"message":{"rendered":"error: unused variable\n","children":[{"message":"remove the unused variable","spans":[{"byte_end":12,"byte_start":8,"file_name":"src/lib.rs","is_primary":true,"line_end":2,"line_start":2,"suggested_replacement":"_x","suggestion_applicability":"MachineApplicable"}],"level":"help"}],"code":{"code":"unused_variables","explanation":null},"level":"warning","message":"unused variable: `x`","spans":[{"byte_end":12,"byte_start":8,"file_name":"src/lib.rs","is_primary":true,"line_end":2,"line_start":2}]}}"#;

        let root = Path::new("/tmp/test");
        let items = parse_cargo_json(cargo_json, root);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!(item.code.as_deref(), Some("unused_variables"));
        assert_eq!(item.suggestions.len(), 1);
        let sug = &item.suggestions[0];
        assert_eq!(sug.applicability, SuggestionApplicability::MachineApplicable);
        assert_eq!(sug.replacement, "_x");
        assert_eq!(sug.byte_span, (8, 12));
    }

    #[test]
    fn test_line_col_to_byte_offset_multibyte() {
        let content = "hello\n🦀 rocket 🚀\nworld";
        // Line 1: 'h' = byte 0
        assert_eq!(line_col_to_byte_offset(content, 1, 1), Some(0));
        // Line 2: start is byte 6 ('\n' is byte 5)
        assert_eq!(line_col_to_byte_offset(content, 2, 1), Some(6));
        // '🦀' is 4 bytes. col 2 points to space after crab -> byte 6 + 4 = 10
        assert_eq!(line_col_to_byte_offset(content, 2, 2), Some(10));
    }

    #[test]
    fn test_reverse_byte_offset_application_no_drift() {
        let original = b"fn main() { let a = 1; let b = 2; }".to_vec();
        let mut buffer = original;

        let edits = vec![
            AppliedFix {
                file: PathBuf::from("main.rs"),
                start_byte: 20,
                end_byte: 21,
                replacement: "100".into(),
                strategy: HealStrategy::CompilerMachineApplicable,
                diagnostic_code: None,
                description: None,
            },
            AppliedFix {
                file: PathBuf::from("main.rs"),
                start_byte: 31,
                end_byte: 32,
                replacement: "200".into(),
                strategy: HealStrategy::CompilerMachineApplicable,
                diagnostic_code: None,
                description: None,
            },
        ];

        let applied = apply_edits_to_buffer(&mut buffer, edits);
        assert_eq!(applied.len(), 2);
        assert_eq!(
            String::from_utf8(buffer).unwrap(),
            "fn main() { let a = 100; let b = 200; }"
        );
    }

    #[test]
    fn test_overlapping_edits_rejected() {
        let mut buffer = b"abcdefghij".to_vec();
        let edits = vec![
            AppliedFix {
                file: PathBuf::from("test.rs"),
                start_byte: 2,
                end_byte: 5, // "cde"
                replacement: "XXX".into(),
                strategy: HealStrategy::CompilerMachineApplicable,
                diagnostic_code: None,
                description: None,
            },
            AppliedFix {
                file: PathBuf::from("test.rs"),
                start_byte: 4,
                end_byte: 7, // "efg" overlaps with [2..5]
                replacement: "YYY".into(),
                strategy: HealStrategy::CompilerMachineApplicable,
                diagnostic_code: None,
                description: None,
            },
        ];

        let applied = apply_edits_to_buffer(&mut buffer, edits);
        // Only one of the overlapping edits should be accepted
        assert_eq!(applied.len(), 1);
        assert!(buffer.len() == 10);
    }

    #[test]
    fn test_damerau_levenshtein_transposition() {
        assert_eq!(damerau_levenshtein("execute", "execute"), 0);
        // Adjacent transposition: "exectue" -> "execute" (d = 1)
        assert_eq!(damerau_levenshtein("exectue", "execute"), 1);
        // Insertion: "excute" -> "execute" (d = 1)
        assert_eq!(damerau_levenshtein("excute", "execute"), 1);
        // Deletion: "execuute" -> "execute" (d = 1)
        assert_eq!(damerau_levenshtein("execuute", "execute"), 1);
        // Short word guard
        let wrong = "ex";
        assert_eq!(2.min(wrong.len() / 3), 0);
    }

    #[test]
    fn test_extract_member_and_receiver() {
        let msg1 = "no method named `exectue` found for struct `ScoutClient` in the current scope";
        let res1 = extract_member_and_receiver(msg1);
        assert_eq!(
            res1,
            Some(("exectue".to_string(), "ScoutClient".to_string()))
        );

        let msg2 = "no field `timout` on type `Config`";
        let res2 = extract_member_and_receiver(msg2);
        assert_eq!(res2, Some(("timout".to_string(), "Config".to_string())));

        let msg3 = "Property 'usreId' does not exist on type 'UserProfile'";
        let res3 = extract_member_and_receiver(msg3);
        assert_eq!(res3, Some(("usreId".to_string(), "UserProfile".to_string())));
    }

    #[test]
    fn test_synthesize_import_statement_rust() {
        let content = "//! Module doc\nuse std::io;\n\nfn run() {}\n";
        let (offset, stmt) = synthesize_import_statement(
            Path::new("src/main.rs"),
            content,
            "User",
            "src/models/user.rs",
            Path::new("."),
        );
        assert_eq!(stmt, "use crate::models::user::User;\n");
        assert!(offset > 0);
    }
}
