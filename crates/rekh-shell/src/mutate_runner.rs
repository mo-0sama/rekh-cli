//! Differential mutation verification loop (`rekh mutate --diff`).
//!
//! Harvests mutants from the uncommitted diff, runs the impacted tests once as a baseline,
//! then re-runs them per mutant. Every temporary source edit lives under a
//! [`WorkspaceRollbackGuard`], so a panic or early return leaves the worktree untouched.

use crate::runner::{self, RunOutput};
use anyhow::{bail, Context, Result};
use scout_code::mutator::{harvest_diff_mutants, kill_hint, parse_diff_ranges, splice_descending};
use scout_core::research::{MutantCandidate, MutantStatus, MutationReport};
use scout_core::Lang;
use scout_pack::budget::{self, Candidate};
use scout_store::{Store, WorkspaceRollbackGuard};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Mutant runs never get less than this, however fast the baseline was.
const MIN_MUTANT_TIMEOUT_MS: u64 = 2000;
/// Mutant timeout as a multiple of the baseline duration.
const TIMEOUT_FACTOR: f64 = 2.5;

#[derive(Debug, Clone)]
pub struct MutateOptions {
    pub root: PathBuf,
    /// Full test command (already narrowed to impacted tests, see [`impacted_test_command`]).
    pub test_command: String,
    pub max_mutants: usize,
    /// Ref to diff against; the uncommitted diff is `HEAD`.
    pub base_ref: String,
    /// Wall-clock limit for the single baseline run.
    pub baseline_timeout: Duration,
    /// Token budget for the rendered survivor section.
    pub budget_tokens: usize,
}

impl MutateOptions {
    pub fn new(root: impl Into<PathBuf>, test_command: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            test_command: test_command.into(),
            max_mutants: 10,
            base_ref: "HEAD".to_string(),
            baseline_timeout: Duration::from_secs(120),
            budget_tokens: 400,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MutationOutcome {
    pub run_id: String,
    pub git_diff_hash: String,
    pub report: MutationReport,
    pub uncompilable: usize,
    /// Compact Brief section; empty when nothing survived.
    pub markdown: String,
}

/// Narrows `base_cmd` to the tests impacted by `changed_files`, falling back to the full command.
pub fn impacted_test_command(store: &Store, base_cmd: &str, changed_files: &[PathBuf]) -> String {
    let mut tests: Vec<String> = Vec::new();
    for file in changed_files {
        if let Ok(rep) = scout_code::analyze_impact(store.conn(), &file.to_string_lossy(), 2, 0.1) {
            tests.extend(rep.affected_tests);
        }
    }
    tests.sort();
    tests.dedup();
    scout_code::build_impact_test_command(base_cmd, &tests)
}

/// Runs `git diff -U0` against `base_ref` in `root` (paths relative to `root`).
pub fn git_diff_u0(root: &Path, base_ref: &str) -> Result<String> {
    let out = Command::new("git")
        .args([
            "-c",
            "core.quotepath=off",
            "diff",
            "-U0",
            "--no-color",
            "--no-ext-diff",
            "--relative",
            base_ref,
            "--",
        ])
        .current_dir(root)
        .output()
        .context("running git diff")?;
    if !out.status.success() {
        bail!("git diff failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Splices `mutant` into `original` and evaluates it with `exec`, restoring the file on every
/// exit path (including a panic inside `exec`) via [`WorkspaceRollbackGuard`].
fn evaluate_mutant(
    abs_path: &Path,
    original: &str,
    mutant: &MutantCandidate,
    exec: &mut dyn FnMut() -> Result<RunOutput>,
) -> Result<MutantStatus> {
    let mutated = splice_descending(original, &[mutant])?;
    let guard = WorkspaceRollbackGuard::snapshot(&[abs_path.to_path_buf()])?;
    std::fs::write(abs_path, mutated).with_context(|| format!("writing {}", abs_path.display()))?;
    let result = exec();
    drop(guard);
    let restored = std::fs::read(abs_path)?;
    if restored != original.as_bytes() {
        bail!("{} was not restored byte-for-byte", abs_path.display());
    }
    Ok(classify(&result?))
}

fn classify(out: &RunOutput) -> MutantStatus {
    if out.timed_out {
        MutantStatus::TimedOut
    } else if out.exit_code == Some(0) {
        MutantStatus::Survived
    } else if looks_uncompilable(out) {
        MutantStatus::Uncompilable
    } else {
        MutantStatus::Killed
    }
}

/// A mutant that failed to build says nothing about test strength, so it is not a kill.
fn looks_uncompilable(out: &RunOutput) -> bool {
    let text = format!("{}\n{}", out.stderr, out.stdout);
    const MARKERS: [&str; 8] = [
        "could not compile",
        "error: aborting due to",
        "Build FAILED",
        "error: Compilation failed",
        "SyntaxError",
        "IndentationError",
        "[build failed]",
        "cannot find symbol",
    ];
    MARKERS.iter().any(|m| text.contains(m))
        || has_diagnostic_code(&text, "error CS")
        || has_diagnostic_code(&text, "error TS")
}

/// True when `text` contains `prefix` directly followed by a digit (e.g. `error CS1002`).
fn has_diagnostic_code(text: &str, prefix: &str) -> bool {
    text.match_indices(prefix).any(|(i, _)| {
        text[i + prefix.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })
}

fn mutant_timeout(baseline_ms: u64) -> Duration {
    let scaled = (baseline_ms as f64 * TIMEOUT_FACTOR).ceil() as u64;
    Duration::from_millis(scaled.max(MIN_MUTANT_TIMEOUT_MS))
}

/// Runs differential mutation verification on the uncommitted diff.
pub fn run_diff_mutation(store: Option<&Store>, opts: &MutateOptions) -> Result<MutationOutcome> {
    let started = Instant::now();
    let diff = git_diff_u0(&opts.root, &opts.base_ref)?;
    let diff_hash = blake3::hash(diff.as_bytes()).to_hex().to_string();

    // 1-2. Harvest mutants restricted to changed lines.
    let mut candidates: Vec<MutantCandidate> = Vec::new();
    let mut sources: std::collections::HashMap<PathBuf, String> = std::collections::HashMap::new();
    for (rel, ranges) in parse_diff_ranges(&diff) {
        if candidates.len() >= opts.max_mutants {
            break;
        }
        let lang = rel
            .extension()
            .and_then(|e| e.to_str())
            .map_or(Lang::Other, Lang::from_extension);
        let Some(language) = scout_code::get_language(lang) else {
            continue;
        };
        let abs = opts.root.join(&rel);
        let Ok(source) = std::fs::read_to_string(&abs) else {
            continue;
        };
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&language).is_err() {
            continue;
        }
        let Some(tree) = parser.parse(&source, None) else {
            continue;
        };
        let remaining = opts.max_mutants - candidates.len();
        for mut m in harvest_diff_mutants(&rel, &source, &tree, &ranges, remaining) {
            m.id = candidates.len() + 1;
            candidates.push(m);
        }
        sources.insert(rel, source);
    }

    if candidates.is_empty() {
        let report = build_report(&[], 0, started.elapsed());
        return finish(store, diff_hash, report, 0, &sources, opts);
    }

    // 3. Baseline: the suite must be green or mutant verdicts are meaningless.
    let base = runner::run(&opts.test_command, &opts.root, opts.baseline_timeout)?;
    if base.timed_out || base.exit_code != Some(0) {
        bail!("Cannot run mutation verification on a red test suite");
    }
    let timeout = mutant_timeout(base.elapsed_ms);

    // 4. Evaluate each mutant under a rollback guard.
    let mut results: Vec<(MutantCandidate, MutantStatus)> = Vec::with_capacity(candidates.len());
    for m in candidates {
        let Some(original) = sources.get(&m.file) else {
            continue;
        };
        let abs = opts.root.join(&m.file);
        let status = evaluate_mutant(&abs, original, &m, &mut || {
            runner::run(&opts.test_command, &opts.root, timeout)
        })?;
        results.push((m, status));
    }

    let uncompilable = results
        .iter()
        .filter(|(_, s)| *s == MutantStatus::Uncompilable)
        .count();
    let report = build_report(&results, uncompilable, started.elapsed());
    finish(store, diff_hash, report, uncompilable, &sources, opts)
}

/// Uncompilable mutants are excluded from the totals; timeouts count as not killed.
fn build_report(
    results: &[(MutantCandidate, MutantStatus)],
    uncompilable: usize,
    elapsed: Duration,
) -> MutationReport {
    let count = |s: MutantStatus| results.iter().filter(|(_, st)| *st == s).count();
    let killed = count(MutantStatus::Killed);
    let survived = count(MutantStatus::Survived);
    let timed_out = count(MutantStatus::TimedOut);
    let total = killed + survived + timed_out;
    debug_assert_eq!(total + uncompilable, results.len());
    MutationReport {
        total_evaluated: total,
        killed,
        survived,
        timed_out,
        mutation_score_pct: if total == 0 {
            100.0
        } else {
            killed as f64 * 100.0 / total as f64
        },
        survived_mutants: results
            .iter()
            .filter(|(_, s)| *s == MutantStatus::Survived)
            .map(|(m, _)| m.clone())
            .collect(),
        elapsed_ms: elapsed.as_millis() as u64,
    }
}

fn finish(
    store: Option<&Store>,
    git_diff_hash: String,
    report: MutationReport,
    uncompilable: usize,
    sources: &std::collections::HashMap<PathBuf, String>,
    opts: &MutateOptions,
) -> Result<MutationOutcome> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let run_id = format!("mut-{}-{now_ms}", &git_diff_hash[..12]);
    if let Some(store) = store {
        persist_run(store, &run_id, &git_diff_hash, &report, now_ms)?;
    }
    let markdown = render_survivors(&report, sources, opts.budget_tokens);
    Ok(MutationOutcome {
        run_id,
        git_diff_hash,
        report,
        uncompilable,
        markdown,
    })
}

/// Writes one row into `mutation_runs`.
pub fn persist_run(
    store: &Store,
    run_id: &str,
    git_diff_hash: &str,
    report: &MutationReport,
    now_ms: i64,
) -> Result<()> {
    store.conn().execute(
        "INSERT OR REPLACE INTO mutation_runs
         (run_id, git_diff_hash, total_mutants, killed_mutants, survived_mutants,
          mutation_score, survived_details_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            run_id,
            git_diff_hash,
            report.total_evaluated as i64,
            report.killed as i64,
            report.survived as i64,
            report.mutation_score_pct,
            serde_json::to_string(&report.survived_mutants)?,
            now_ms,
        ],
    )?;
    Ok(())
}

/// Compact Brief section listing survivors, trimmed to `budget_tokens` by value density.
pub fn render_survivors(
    report: &MutationReport,
    sources: &std::collections::HashMap<PathBuf, String>,
    budget_tokens: usize,
) -> String {
    if report.survived_mutants.is_empty() {
        return String::new();
    }
    let header = format!(
        "## Surviving mutants ({}/{} survived, score {:.0}%)\n",
        report.survived, report.total_evaluated, report.mutation_score_pct
    );
    let lines: Vec<String> = report
        .survived_mutants
        .iter()
        .map(|m| {
            let snippet = sources
                .get(&m.file)
                .and_then(|s| s.lines().nth(m.line.saturating_sub(1)))
                .map_or(String::new(), |l| format!(" `{}`", l.trim()));
            format!(
                "- {}:{}:{} `{}`->`{}` in `{}`{}: {}\n",
                m.file.display(),
                m.line,
                m.column,
                m.original_text,
                m.replacement_text,
                m.enclosing_symbol,
                snippet,
                kill_hint(m)
            )
        })
        .collect();
    let cands: Vec<Candidate> = lines
        .iter()
        .map(|l| Candidate {
            tokens: scout_pack::tokens::count(l),
            score: 1.0,
            pinned: false,
        })
        .collect();
    let keep = budget::select(
        &cands,
        budget_tokens.saturating_sub(scout_pack::tokens::count(&header)),
    );
    let mut out = header;
    let mut dropped = 0;
    for (line, k) in lines.iter().zip(keep) {
        if k {
            out.push_str(line);
        } else {
            dropped += 1;
        }
    }
    if dropped > 0 {
        out.push_str(&format!("- ... {dropped} more survivor(s) over budget\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    fn failed(stderr: &str) -> RunOutput {
        RunOutput {
            exit_code: Some(1),
            timed_out: false,
            stdout: String::new(),
            stderr: stderr.to_string(),
            elapsed_ms: 1,
        }
    }

    #[test]
    fn build_failures_in_other_languages_are_not_kills() {
        for text in [
            "Program.cs(3,1): error CS1002: ; expected",
            "src/a.ts(1,1): error TS2304: Cannot find name 'x'.",
            "Build FAILED.",
            "SyntaxError: invalid syntax",
        ] {
            assert_eq!(
                classify(&failed(text)),
                MutantStatus::Uncompilable,
                "{text}"
            );
        }
        assert_eq!(
            classify(&failed("assertion failed: left == right")),
            MutantStatus::Killed
        );
    }

    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Committed repo whose worktree then modifies the `>= 5` line.
    fn dirty_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        std::fs::write(
            root.join("lib.rs"),
            "pub fn gate(x: i32) -> bool {\n    x > 5\n}\n",
        )
        .unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "init"]);
        std::fs::write(
            root.join("lib.rs"),
            "pub fn gate(x: i32) -> bool {\n    x >= 5\n}\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn panic_mid_run_leaves_git_status_unchanged() {
        let dir = dirty_repo();
        let root = dir.path();
        let before = git(root, &["status", "--porcelain"]);
        let original = std::fs::read_to_string(root.join("lib.rs")).unwrap();
        let diff = git_diff_u0(root, "HEAD").unwrap();
        let ranges = parse_diff_ranges(&diff);
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&scout_code::get_language(Lang::Rust).unwrap())
            .unwrap();
        let tree = parser.parse(&original, None).unwrap();
        let ms = harvest_diff_mutants(
            Path::new("lib.rs"),
            &original,
            &tree,
            &ranges[Path::new("lib.rs")],
            5,
        );
        assert_eq!(ms.len(), 1);

        let abs = root.join("lib.rs");
        let seen_mutated = std::cell::Cell::new(false);
        let res = catch_unwind(AssertUnwindSafe(|| {
            evaluate_mutant(&abs, &original, &ms[0], &mut || {
                // The mutation is live on disk at this point.
                seen_mutated.set(std::fs::read_to_string(&abs).unwrap().contains("x > 5"));
                panic!("simulated interruption mid-run");
            })
        }));
        assert!(res.is_err(), "panic must propagate");
        assert!(seen_mutated.get(), "mutant was never applied");
        assert_eq!(std::fs::read_to_string(&abs).unwrap(), original);
        assert_eq!(git(root, &["status", "--porcelain"]), before);
        assert_eq!(git(root, &["diff", "--stat"]).lines().count(), 2);
    }

    #[test]
    fn end_to_end_kills_and_survives_and_persists() {
        let dir = dirty_repo();
        let root = dir.path();
        let before = git(root, &["status", "--porcelain"]);
        let store = Store::open(root).unwrap();

        // The "suite" asserts the boundary, so flipping `>=` to `>` is caught.
        let strong = MutateOptions::new(root, "grep -q 'x >= 5' lib.rs");
        let out = run_diff_mutation(Some(&store), &strong).unwrap();
        assert_eq!(out.report.total_evaluated, 1);
        assert_eq!(out.report.killed, 1);
        assert!((out.report.mutation_score_pct - 100.0).abs() < f64::EPSILON);
        assert!(out.markdown.is_empty());

        // A suite that never looks at the operator lets it survive.
        let weak = MutateOptions::new(root, "true");
        let out = run_diff_mutation(Some(&store), &weak).unwrap();
        assert_eq!(out.report.survived, 1);
        assert!(out.markdown.contains("lib.rs:2:7 `>=`->`>` in `gate`"));
        assert!(out.markdown.contains("exact boundary"));

        let (n, survived): (i64, i64) = store
            .conn()
            .query_row(
                "SELECT COUNT(*), SUM(survived_mutants) FROM mutation_runs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((n, survived), (2, 1));
        assert_eq!(git(root, &["status", "--porcelain"]), before);
        assert!(std::fs::read_to_string(root.join("lib.rs"))
            .unwrap()
            .contains("x >= 5"));
    }

    #[test]
    fn red_baseline_aborts_without_touching_files() {
        let dir = dirty_repo();
        let root = dir.path();
        let before = git(root, &["status", "--porcelain"]);
        let err = run_diff_mutation(None, &MutateOptions::new(root, "false")).unwrap_err();
        assert!(err.to_string().contains("red test suite"));
        assert_eq!(git(root, &["status", "--porcelain"]), before);
    }

    #[test]
    fn timeout_floor_and_scaling() {
        assert_eq!(mutant_timeout(100), Duration::from_millis(2000));
        assert_eq!(mutant_timeout(4000), Duration::from_millis(10000));
    }

    #[test]
    fn survivor_section_respects_budget() {
        let m = |id| MutantCandidate {
            id,
            file: PathBuf::from("a.rs"),
            line: id,
            column: 1,
            start_byte: 0,
            end_byte: 1,
            original_text: "<".into(),
            replacement_text: "<=".into(),
            operator: scout_core::research::MutationOperator::RelationalBoundary {
                original: "<".into(),
                mutated: "<=".into(),
            },
            enclosing_symbol: "f".into(),
        };
        let report = MutationReport {
            total_evaluated: 30,
            killed: 0,
            survived: 30,
            timed_out: 0,
            mutation_score_pct: 0.0,
            survived_mutants: (1..=30).map(m).collect(),
            elapsed_ms: 1,
        };
        let text = render_survivors(&report, &Default::default(), 120);
        assert!(scout_pack::tokens::count(&text) <= 160, "{text}");
        assert!(text.contains("over budget"));
    }
}
