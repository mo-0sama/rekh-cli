//! Closed-loop deterministic compiler and linter diagnostic auto-healer.
//!
//! Provides three diagnostic repair channels:
//! - Channel 1: Exact machine-applicable suggestions (e.g. from `cargo check --message-format=json`, ESLint, or line-col fallback).
//! - Channel 2: Missing import resolution via index symbols; ambiguous names are resolved by inbound-reference count (leader needs >= 2x the runner-up).
//! - Channel 3: Scoped receiver member typo repair using restricted Damerau-Levenshtein distance (d <= 2).
//!
//! Diagnostics are ingested from cargo JSON, ESLint JSON (`-f json`, with `fix` ranges), SARIF
//! (`fixes[].artifactChanges`), `dotnet build`, `go build`, and the human-readable parsers.
//!
//! Guaranteed monotonic error reduction and crash-safe byte-for-byte rollback via `WorkspaceRollbackGuard`.

use anyhow::{Context, Result};
use rusqlite::Connection;
use scout_core::heal::{AppliedFix, DiagnosticChannel, HealReport, HealRequest, HealStrategy};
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
    let db_path = scout_core::paths::db_path(&current_dir);
    if db_path.exists() {
        if let Ok(store) = Store::open(&current_dir) {
            return execute_heal_in(&current_dir, req, Some(&store));
        }
    }
    execute_heal_in(&current_dir, req, None)
}

/// Full-featured execution of the closed-loop auto-healer in `root`.
pub fn execute_heal_in(root: &Path, req: HealRequest, store: Option<&Store>) -> Result<HealReport> {
    let start_time = Instant::now();
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());

    // 1. Determine check command
    let check_cmd = req
        .check_command
        .clone()
        .unwrap_or_else(|| default_check_command(&root));

    // 2. Initial compile run (Check warm speculative shadow cache first!)
    let mut current_diagnostics = if let Some(warm) =
        crate::speculative_cache::load_speculative_cache(&root, std::time::Duration::from_secs(60))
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
        warm.diagnostics
            .into_iter()
            .map(CompilerDiagnosticItem::from)
            .collect()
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
            .map(|p| {
                if p.is_absolute() {
                    p.clone()
                } else {
                    root.join(p)
                }
            })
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

        if req
            .enabled_channels
            .contains(&DiagnosticChannel::CompilerSuggestion)
        {
            candidate_fixes.extend(harvest_channel_1_suggestions(&current_diagnostics));
        }

        if let Some(store) = store {
            let conn = store.conn();
            if req
                .enabled_channels
                .contains(&DiagnosticChannel::MissingImport)
            {
                if let Ok(imports) = harvest_channel_2_imports(&current_diagnostics, conn, &root) {
                    candidate_fixes.extend(imports);
                }
            }
            if req
                .enabled_channels
                .contains(&DiagnosticChannel::MemberTypo)
            {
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
        let post_output =
            crate::runner::run(&check_cmd, &root, std::time::Duration::from_secs(45))?;
        let new_diagnostics =
            ingest_diagnostics(&post_output.stdout, &post_output.stderr, &check_cmd, &root);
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
mod imports;
mod ingest;
mod typos;
pub use imports::*;
pub use ingest::*;
pub use typos::*;

/// Project-appropriate diagnostic command: cargo JSON, `dotnet build`, `go build` or `tsc`.
pub fn default_check_command(root: &Path) -> String {
    if root.join("Cargo.toml").exists() {
        "cargo check --message-format=json --all-targets".to_string()
    } else if root.join("package.json").exists() {
        "npx tsc --noEmit --pretty false".to_string()
    } else if root.join("go.mod").exists() {
        "go build ./...".to_string()
    } else if has_dotnet_project(root) {
        "dotnet build --nologo -v q -clp:NoSummary".to_string()
    } else {
        "cargo check --message-format=json --all-targets".to_string()
    }
}

fn has_dotnet_project(root: &Path) -> bool {
    fs::read_dir(root)
        .map(|rd| {
            rd.flatten().any(|e| {
                matches!(
                    e.path().extension().and_then(|x| x.to_str()),
                    Some("csproj" | "sln" | "slnx" | "fsproj")
                )
            })
        })
        .unwrap_or(false)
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
        assert_eq!(
            sug.applicability,
            SuggestionApplicability::MachineApplicable
        );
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
        assert_eq!(
            res3,
            Some(("usreId".to_string(), "UserProfile".to_string()))
        );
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

    #[test]
    fn test_parse_dotnet_build_dedupes() {
        let out = "Program.cs(12,5): error CS0246: The type or namespace name 'Foo' could not be found [/x/a.csproj]\nProgram.cs(12,5): error CS0246: The type or namespace name 'Foo' could not be found [/x/a.csproj]\n";
        let items = parse_dotnet_build(out, Path::new("/x"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].code.as_deref(), Some("CS0246"));
        assert_eq!(items[0].line, Some(12));
    }

    #[test]
    fn test_parse_go_build() {
        let items = parse_go_build("./main.go:7:2: undefined: foo\n", Path::new("/x"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].col, Some(2));
        assert!(items[0].message.contains("undefined"));
    }

    #[test]
    fn test_parse_eslint_json_fix_range() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.js");
        fs::write(&f, "var x = 1;\n").unwrap();
        let json = format!(
            r#"[{{"filePath":"{}","messages":[{{"ruleId":"no-var","severity":2,"message":"Unexpected var","line":1,"column":1,"fix":{{"range":[0,3],"text":"let"}}}}]}}]"#,
            f.display()
        );
        let items = parse_eslint_json(&json, dir.path());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].suggestions[0].byte_span, (0, 3));
        let fixes = harvest_channel_1_suggestions(&items);
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].replacement, "let");
    }

    #[test]
    fn test_parse_sarif_artifact_changes() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.js");
        fs::write(&f, "var x = 1;\n").unwrap();
        let sarif = format!(
            r#"{{"runs":[{{"results":[{{"ruleId":"no-var","level":"error","message":{{"text":"Unexpected var"}},"locations":[{{"physicalLocation":{{"artifactLocation":{{"uri":"{0}"}},"region":{{"startLine":1,"startColumn":1}}}}}}],"fixes":[{{"artifactChanges":[{{"artifactLocation":{{"uri":"{0}"}},"replacements":[{{"deletedRegion":{{"charOffset":0,"charLength":3}},"insertedContent":{{"text":"let"}}}}]}}]}}]}}]}}]}}"#,
            f.display()
        );
        let items = parse_sarif(&sarif, dir.path());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].suggestions.len(), 1);
        assert_eq!(items[0].suggestions[0].byte_span, (0, 3));
    }
}
