//! Caller-side glue for the research features: green-run recording for the anti-cheat ledger,
//! the impacted-test mutation workflow and test-name driven fault localization. The CLI and
//! the MCP server both call these so their behaviour cannot drift.

use crate::localize::{run_localize, LocalizeOptions, LocalizeOutcome, LocalizeTest, SliceSeed};
use crate::mutate_runner::{
    git_diff_u0, impacted_test_command, run_diff_mutation, MutateOptions, MutationOutcome,
};
use crate::runner;
use crate::RunReport;
use anyhow::{bail, Result};
use scout_code::anti_cheat::{is_test_path, now_ms, record_green_test_run};
use scout_code::mutator::parse_diff_ranges;
use scout_store::Store;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Files auto-selected for instrumentation; every extra file costs one full test pass per test.
const MAX_AUTO_TARGET_FILES: usize = 4;

/// True when `command` looks like a test-suite invocation.
pub fn is_test_command(command: &str) -> bool {
    let c = command.trim();
    let mut words = c.split_whitespace();
    let first = words.next().unwrap_or("");
    let has = |w: &str| c.split_whitespace().any(|x| x == w);
    match first {
        "cargo" | "dotnet" | "go" | "npm" | "pnpm" | "yarn" | "bun" | "mvn" | "gradle"
        | "./gradlew" => has("test") || has("nextest"),
        "pytest" | "py.test" | "jest" | "vitest" | "phpunit" | "rspec" => true,
        "python" | "python3" => has("pytest") || has("unittest"),
        "npx" => has("jest") || has("vitest"),
        _ => false,
    }
}

/// Records a fresh green run in `test_verification_ledger`. Cached results, failures,
/// timeouts and non-test commands are ignored. Returns whether a row was written.
pub fn record_green_if_test_run(
    store: &Store,
    root: &Path,
    command: &str,
    report: &RunReport,
) -> bool {
    let green = report.exit_code == Some(0)
        && !report.timed_out
        && !report.cached
        && report.failing_tests.is_empty();
    if !green || !is_test_command(command) {
        return false;
    }
    let diff = git_diff_u0(root, "HEAD").unwrap_or_default();
    let diff_hash = blake3::hash(diff.as_bytes()).to_hex().to_string();
    let max_mtime = parse_diff_ranges(&diff)
        .keys()
        .filter_map(|rel| std::fs::metadata(root.join(rel)).ok()?.modified().ok())
        .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .max()
        .unwrap_or(0);
    let passed = report
        .summary
        .iter()
        .chain(report.facts.iter())
        .find_map(|t| {
            let words: Vec<&str> = t.split_whitespace().collect();
            words
                .windows(2)
                .find(|w| w[1].trim_end_matches([',', ';']) == "passed")
                .and_then(|w| w[0].parse::<u32>().ok())
        })
        .unwrap_or(0);
    record_green_test_run(
        store,
        root,
        now_ms(),
        &diff_hash,
        max_mtime,
        command,
        passed,
    )
    .is_ok()
}

/// Narrows `base_cmd` to a single test by name for the common runners.
pub fn test_filter_command(base_cmd: &str, test_name: &str) -> String {
    let base = base_cmd.trim();
    let quoted = format!("'{}'", test_name.replace('\'', "'\\''"));
    if base.starts_with("cargo") {
        format!("{base} {quoted}")
    } else if base.starts_with("dotnet") {
        format!("{base} --filter {quoted}")
    } else if base.starts_with("go test") {
        format!("{base} -run {quoted}")
    } else if base.starts_with("pytest") || base.contains("pytest") {
        format!("{base} -k {quoted}")
    } else if base.starts_with("mvn") || base.starts_with("./mvnw") {
        format!("{base} -Dtest={quoted}")
    } else if base.starts_with("gradle") || base.starts_with("./gradlew") {
        format!("{base} --tests {quoted}")
    } else if base.starts_with("npm ") || base.starts_with("yarn ") || base.starts_with("pnpm ") {
        format!("{base} -- -t {quoted}")
    } else if base.contains("jest") || base.contains("vitest") {
        format!("{base} -t {quoted}")
    } else {
        format!("{base} {quoted}")
    }
}

/// Differential mutation over the uncommitted diff, with the test command narrowed to the
/// tests impacted by the changed files.
pub fn run_mutate_diff(
    store: &Store,
    root: &Path,
    base_test_cmd: &str,
    max_mutants: usize,
    budget_tokens: usize,
) -> Result<MutationOutcome> {
    let diff = git_diff_u0(root, "HEAD")?;
    let changed: Vec<PathBuf> = parse_diff_ranges(&diff).into_keys().collect();
    let cmd = impacted_test_command(store, base_test_cmd, &changed);
    let mut opts = MutateOptions::new(root, cmd);
    opts.max_mutants = max_mutants;
    opts.budget_tokens = budget_tokens;
    run_diff_mutation(Some(store), &opts)
}

/// `(file, function)` pairs worth instrumenting for `test_name`: non-test functions the test
/// references (from the index), then functions modified in the uncommitted diff.
pub fn auto_localize_targets(
    store: &Store,
    root: &Path,
    test_name: &str,
) -> Result<Vec<(PathBuf, String)>> {
    let conn = store.conn();
    let leaf = test_name.rsplit("::").next().unwrap_or(test_name);
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    let push = |out: &mut Vec<(PathBuf, String)>, path: &str, name: &str| {
        if is_test_path(Path::new(path))
            || out.len() >= MAX_AUTO_TARGET_FILES
            || out.iter().any(|(p, _)| p == Path::new(path))
        {
            return;
        }
        out.push((PathBuf::from(path), name.to_string()));
    };

    let mut stmt =
        conn.prepare("SELECT path, line_start, line_end FROM symbols WHERE name = ?1 ORDER BY id")?;
    let tests: Vec<(String, i64, i64)> = stmt
        .query_map([leaf], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (path, a, b) in tests {
        let mut refs = conn.prepare(
            "SELECT DISTINCT r.name, s.path FROM refs r
             JOIN symbols s ON s.name = r.name AND s.kind IN ('function', 'method')
             WHERE r.path = ?1 AND r.line BETWEEN ?2 AND ?3 AND s.path != ?1
             ORDER BY r.line, r.name, s.path",
        )?;
        let rows: Vec<(String, String)> = refs
            .query_map(rusqlite::params![path, a, b], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (name, p) in rows {
            push(&mut out, &p, &name);
        }
    }
    if let Ok(diff) = scout_code::compute_symbol_diff(root, None, Some(conn)) {
        for item in diff.modified.iter().chain(diff.added.iter()) {
            if item.kind == "function" || item.kind == "method" {
                push(&mut out, &item.path, &item.name);
            }
        }
    }
    Ok(out)
}

/// Failure location from raw test output: Rust `panicked at path:line:col`, Python
/// `File "path", line N`. Only files that exist under `root` are accepted.
pub fn parse_failure_seed(root: &Path, output: &str) -> Option<SliceSeed> {
    let accept = |p: &str, line: usize| -> Option<SliceSeed> {
        let path = Path::new(p.trim());
        let rel = path.strip_prefix(root).unwrap_or(path);
        root.join(rel).is_file().then(|| SliceSeed {
            file: rel.to_path_buf(),
            line,
            var: None,
        })
    };
    for l in output.lines() {
        if let Some(pos) = l.find("panicked at ") {
            let rest = l[pos + "panicked at ".len()..].trim().trim_end_matches(':');
            let mut parts = rest.rsplitn(3, ':');
            let _col = parts.next();
            if let (Some(line), Some(file)) = (parts.next(), parts.next()) {
                if let Some(seed) = line.parse().ok().and_then(|n| accept(file, n)) {
                    return Some(seed);
                }
            }
        }
    }
    output
        .lines()
        .filter_map(|l| {
            let t = l.trim();
            let rest = t.strip_prefix("File \"")?;
            let (file, tail) = rest.split_once("\", line ")?;
            let n: usize = tail
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()?;
            accept(file, n)
        })
        .next_back()
}

/// Spectrum localization for one failing test by name, with optional comparison tests
/// (`also_tests`, expected to pass) and explicit targets (auto-discovered when empty).
pub fn run_localize_test(
    store: &Store,
    root: &Path,
    base_test_cmd: &str,
    failing_test: &str,
    also_tests: &[String],
    explicit_targets: Vec<(PathBuf, String)>,
    budget_tokens: usize,
) -> Result<LocalizeOutcome> {
    let failing_cmd = test_filter_command(base_test_cmd, failing_test);
    let probe = runner::run(&failing_cmd, root, Duration::from_secs(120))?;
    let seed = parse_failure_seed(root, &format!("{}\n{}", probe.stderr, probe.stdout));
    let targets = if explicit_targets.is_empty() {
        auto_localize_targets(store, root, failing_test)?
    } else {
        explicit_targets
    };
    if targets.is_empty() {
        bail!(
            "no instrumentable functions found for `{failing_test}`; pass --target path::function"
        );
    }
    let mut tests = vec![LocalizeTest {
        label: failing_test.to_string(),
        command: failing_cmd,
    }];
    for t in also_tests {
        tests.push(LocalizeTest {
            label: t.clone(),
            command: test_filter_command(base_test_cmd, t),
        });
    }
    let mut opts = LocalizeOptions::new(root, targets, tests);
    opts.slice_seed = seed;
    opts.budget_tokens = budget_tokens;
    run_localize(&opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_uses_each_runners_own_flag() {
        assert_eq!(test_filter_command("mvn test", "T"), "mvn test -Dtest='T'");
        assert_eq!(
            test_filter_command("gradle test", "T"),
            "gradle test --tests 'T'"
        );
        assert_eq!(test_filter_command("npm test", "T"), "npm test -- -t 'T'");
        assert_eq!(test_filter_command("npx jest", "T"), "npx jest -t 'T'");
    }

    #[test]
    fn test_command_detection() {
        assert!(is_test_command("cargo test --workspace"));
        assert!(is_test_command("dotnet test"));
        assert!(is_test_command("pytest -q"));
        assert!(is_test_command("npm run test"));
        assert!(!is_test_command("cargo build"));
        assert!(!is_test_command("ls test"));
    }

    #[test]
    fn filter_commands_per_runner() {
        assert_eq!(
            test_filter_command("cargo test", "a::b"),
            "cargo test 'a::b'"
        );
        assert!(test_filter_command("pytest", "t").ends_with("-k 't'"));
        assert!(test_filter_command("dotnet test", "t").contains("--filter"));
    }

    #[test]
    fn failure_seed_from_rust_and_python_output() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn x() {}\n").unwrap();
        std::fs::write(dir.path().join("m.py"), "x = 1\n").unwrap();
        let s = parse_failure_seed(
            dir.path(),
            "thread 't' panicked at src/lib.rs:7:9:\nassertion failed",
        )
        .unwrap();
        assert_eq!((s.file, s.line), (PathBuf::from("src/lib.rs"), 7));
        let p = parse_failure_seed(
            dir.path(),
            "Traceback:\n  File \"m.py\", line 12, in f\n    boom",
        )
        .unwrap();
        assert_eq!((p.file, p.line), (PathBuf::from("m.py"), 12));
        assert!(parse_failure_seed(dir.path(), "panicked at nope.rs:1:1:").is_none());
    }
}
