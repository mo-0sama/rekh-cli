//! Speculative background shadow runner pre-computing compiler checks, candidate SpanEdits, and warm HealReports.

use anyhow::{anyhow, Result};
use scout_core::heal::HealReport;
use scout_core::{Diagnostic, Severity};
use scout_shell::heal::{
    harvest_channel_1_suggestions, harvest_channel_2_imports, harvest_channel_3_typos,
    ingest_diagnostics,
};
use scout_shell::speculative_cache::{
    compute_workspace_hash, precompute_impacted_tests, save_speculative_cache, SpeculativeCache,
};
use scout_store::Store;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Executes speculative compiler check and pre-computes healing artifacts in background.
pub fn run_speculative_cycle(
    primary_root: &Path,
    shadow_root: &Path,
    changed_files: &[PathBuf],
) -> Result<SpeculativeCache> {
    let start = Instant::now();

    // 1. Determine check command with JSON output
    let check_cmd = scout_shell::heal::default_check_command(primary_root);

    // 2. Execute compiler in shadow workspace
    let parts: Vec<&str> = check_cmd.split_whitespace().collect();
    if parts.is_empty() {
        return Err(anyhow!("Empty check command"));
    }

    let output = Command::new(parts[0])
        .args(&parts[1..])
        .current_dir(shadow_root)
        .output()?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    // 3. Ingest diagnostics
    let diagnostics = ingest_diagnostics(&stdout, &stderr, &check_cmd, primary_root);
    let error_count = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();

    // 4. Pre-compute candidate SpanEdits / fixes
    let mut candidate_edits = Vec::new();

    // Channel 1: Compiler suggestions
    let compiler_items = diagnostics.clone();
    candidate_edits.extend(harvest_channel_1_suggestions(&compiler_items));

    // Channel 2 & 3: Missing imports & Typos via Store if available
    let store_opt = Store::open(primary_root).ok();
    if let Some(ref store) = store_opt {
        let conn = store.conn();
        if let Ok(imports) = harvest_channel_2_imports(&compiler_items, conn, primary_root) {
            candidate_edits.extend(imports);
        }
        if let Ok(typos) = harvest_channel_3_typos(&compiler_items, conn) {
            candidate_edits.extend(typos);
        }
    }

    // 5. Pre-compute candidate HealReport if errors exist and edits are available
    let heal_report = if error_count > 0 && !candidate_edits.is_empty() {
        Some(HealReport {
            initial_error_count: error_count,
            final_error_count: error_count.saturating_sub(candidate_edits.len()),
            applied_fixes: candidate_edits.clone(),
            rolled_back: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
            remaining_diagnostics: Vec::new(),
        })
    } else if error_count == 0 {
        Some(HealReport {
            initial_error_count: 0,
            final_error_count: 0,
            applied_fixes: Vec::new(),
            rolled_back: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
            remaining_diagnostics: Vec::new(),
        })
    } else {
        None
    };

    // 6. Pre-compute impacted unit tests
    let impacted_tests = precompute_impacted_tests(primary_root, changed_files);

    // 7. Compute primary workspace BLAKE3 hash
    let workspace_hash = compute_workspace_hash(primary_root)?;

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    let cache = SpeculativeCache {
        workspace_hash,
        diagnostics: diagnostics.into_iter().map(Diagnostic::from).collect(),
        candidate_edits,
        heal_report,
        impacted_tests,
        timestamp_ms: now_ms,
    };

    // 8. Persist to .scout/speculative_cache.json
    let _ = save_speculative_cache(primary_root, &cache);

    Ok(cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_speculative_cache_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let primary = tmp.path();
        let shadow = tmp.path().join("shadow");
        fs::create_dir_all(&shadow).unwrap();

        // Create a dummy clean Rust workspace
        let src = primary.join("src");
        fs::create_dir_all(&src).unwrap();
        let main_file = src.join("main.rs");
        fs::write(&main_file, "fn main() {}\n#[test]\nfn test_dummy() {}\n").unwrap();

        let cargo_toml = primary.join("Cargo.toml");
        fs::write(
            &cargo_toml,
            "[package]\nname = \"dummy\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();

        // Copy to shadow
        let shadow_src = shadow.join("src");
        fs::create_dir_all(&shadow_src).unwrap();
        fs::write(
            shadow_src.join("main.rs"),
            "fn main() {}\n#[test]\nfn test_dummy() {}\n",
        )
        .unwrap();
        fs::write(
            shadow.join("Cargo.toml"),
            "[package]\nname = \"dummy\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();

        let res = run_speculative_cycle(primary, &shadow, &[main_file]);
        assert!(res.is_ok());
        let cache = res.unwrap();
        assert!(!cache.workspace_hash.is_empty());
        assert_eq!(cache.impacted_tests, vec!["test_dummy"]);
    }

    #[test]
    fn dotnet_projects_use_dotnet_build_and_surface_csharp_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let primary = tmp.path();
        fs::write(
            primary.join("App.csproj"),
            "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework></PropertyGroup></Project>",
        )
        .unwrap();
        assert!(
            scout_shell::heal::default_check_command(primary).starts_with("dotnet build"),
            "csproj workspaces must be checked with dotnet build"
        );

        // Running the real compiler needs the SDK; the command selection above does not.
        if Command::new("dotnet").arg("--version").output().is_err() {
            return;
        }
        fs::write(
            primary.join("Program.cs"),
            "class P { static void Main() { UnknownType x = null; } }\n",
        )
        .unwrap();
        let shadow = tmp.path().join("shadow");
        fs::create_dir_all(&shadow).unwrap();
        for f in ["App.csproj", "Program.cs"] {
            fs::copy(primary.join(f), shadow.join(f)).unwrap();
        }
        let cache = run_speculative_cycle(primary, &shadow, &[primary.join("Program.cs")]).unwrap();
        assert!(!cache.is_clean(), "diagnostics: {:?}", cache.diagnostics);
        assert!(
            cache
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("CS0246")),
            "expected CS0246, got {:?}",
            cache.diagnostics
        );
    }
}
