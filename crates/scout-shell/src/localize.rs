//! Hybrid Ochiai fault localization loop (`rekh localize`).
//!
//! Each target file is instrumented with the ephemeral trace probes (under a
//! [`WorkspaceRollbackGuard`]), every test command runs once with the probe file transport, and
//! the probe lines it hit become that run's spectrum. A run is "failing" when it exits non-zero.
//! Spectra are ranked with [`scout_code::spectrum`], boosted by the backward slice of the
//! reported failure line and by the uncommitted diff.
//!
//! Coverage granularity is the probe sites (function entry, assignments, branch arms, loop
//! bodies) of the target functions; only those statements can be ranked.

use crate::runner::{self, RunOutput};
use crate::trace_runner::{inject_ast_probes, parse_jsonl_events, wrap_command_env};
use anyhow::{bail, Context, Result};
use scout_code::mutator::parse_diff_ranges;
use scout_code::spectrum::{
    locs_from_lines, locs_in_ranges, rank_ochiai_suspects, RankedSuspect, StatementLoc,
};
use scout_core::Lang;
use scout_pack::budget::{self, Candidate};
use scout_store::WorkspaceRollbackGuard;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// One test invocation; classified by its exit code.
#[derive(Debug, Clone)]
pub struct LocalizeTest {
    pub label: String,
    pub command: String,
}

/// Where the failure surfaced; seeds the backward slice.
#[derive(Debug, Clone)]
pub struct SliceSeed {
    pub file: PathBuf,
    pub line: usize,
    pub var: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LocalizeOptions {
    pub root: PathBuf,
    /// `(file, function)` pairs to instrument. One function per file (the probe helper is
    /// appended once per file); extra entries for the same file are ignored.
    pub targets: Vec<(PathBuf, String)>,
    pub tests: Vec<LocalizeTest>,
    pub slice_seed: Option<SliceSeed>,
    pub base_ref: String,
    pub top_k: usize,
    pub test_timeout: Duration,
    /// In-process probe event cap per test run.
    pub max_events: usize,
    /// Token budget for the rendered section.
    pub budget_tokens: usize,
}

impl LocalizeOptions {
    pub fn new(
        root: impl Into<PathBuf>,
        targets: Vec<(PathBuf, String)>,
        tests: Vec<LocalizeTest>,
    ) -> Self {
        Self {
            root: root.into(),
            targets,
            tests,
            slice_seed: None,
            base_ref: "HEAD".to_string(),
            top_k: 10,
            test_timeout: Duration::from_secs(60),
            max_events: 2000,
            budget_tokens: 400,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LocalizeOutcome {
    pub suspects: Vec<RankedSuspect>,
    pub failing: usize,
    pub passing: usize,
    /// Runs that timed out and so were left out of the spectra.
    pub timed_out: usize,
    pub elapsed_ms: u64,
    /// Compact Brief section; empty when there is nothing to report.
    pub markdown: String,
}

enum Verdict {
    Pass,
    Fail,
    TimedOut,
}

fn verdict(out: &RunOutput) -> Verdict {
    if out.timed_out {
        Verdict::TimedOut
    } else if out.exit_code == Some(0) {
        Verdict::Pass
    } else {
        Verdict::Fail
    }
}

/// Instrumented code that does not build makes every run look failing; that is not signal.
fn looks_uncompilable(out: &RunOutput) -> bool {
    let text = format!("{}\n{}", out.stderr, out.stdout);
    text.contains("could not compile")
        || text.contains("error: aborting due to")
        || text.contains("SyntaxError")
        || text.contains("error CS")
}

fn unique_trace_file(n: usize) -> PathBuf {
    std::env::temp_dir().join(format!(
        "rekh-localize-{}-{}-{n}.jsonl",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

fn relative_to(root: &Path, p: &Path) -> PathBuf {
    p.strip_prefix(root).unwrap_or(p).to_path_buf()
}

/// Runs spectrum-based fault localization.
pub fn run_localize(opts: &LocalizeOptions) -> Result<LocalizeOutcome> {
    let started = Instant::now();
    if opts.tests.is_empty() {
        bail!("localize needs at least one test command");
    }
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let targets: Vec<(PathBuf, String)> = opts
        .targets
        .iter()
        .map(|(f, name)| (relative_to(&opts.root, f), name.clone()))
        .filter(|(f, _)| seen_files.insert(f.clone()))
        .collect();
    if targets.is_empty() {
        bail!("localize needs at least one target (file, function)");
    }

    // spectra[i] collects the probe lines test i hit, across all target files.
    let mut spectra: Vec<HashSet<StatementLoc>> = vec![HashSet::new(); opts.tests.len()];
    let mut verdicts: Vec<Option<bool>> = vec![None; opts.tests.len()]; // Some(true) = failing

    for (rel, fn_name) in &targets {
        let abs = opts.root.join(rel);
        let source =
            std::fs::read_to_string(&abs).with_context(|| format!("reading {}", abs.display()))?;
        let lang = Lang::from_path(&abs);
        let instrumented = inject_ast_probes(&source, lang, fn_name)?;

        let guard = WorkspaceRollbackGuard::snapshot(std::slice::from_ref(&abs))?;
        let pass = (|| -> Result<()> {
            std::fs::write(&abs, &instrumented)
                .with_context(|| format!("writing {}", abs.display()))?;
            for (i, test) in opts.tests.iter().enumerate() {
                let trace_file = unique_trace_file(i);
                let _ = std::fs::remove_file(&trace_file);
                let cmd = wrap_command_env(&test.command, &trace_file, opts.max_events);
                let out = runner::run(&cmd, &opts.root, opts.test_timeout);
                let text = std::fs::read_to_string(&trace_file).unwrap_or_default();
                let _ = std::fs::remove_file(&trace_file);
                let out = out?;
                let v = verdict(&out);
                if matches!(v, Verdict::Fail) && looks_uncompilable(&out) {
                    bail!(
                        "instrumented '{}' did not build; refusing to treat that as a test failure",
                        rel.display()
                    );
                }
                if verdicts[i].is_none() {
                    verdicts[i] = Some(match v {
                        Verdict::Pass => false,
                        Verdict::Fail => true,
                        Verdict::TimedOut => continue,
                    });
                }
                for ev in parse_jsonl_events(&text) {
                    spectra[i].insert(StatementLoc {
                        file: rel.clone(),
                        line: ev.line as usize,
                    });
                }
            }
            Ok(())
        })();
        drop(guard);
        let restored = std::fs::read(&abs)?;
        if restored != source.as_bytes() {
            bail!("{} was not restored byte-for-byte", abs.display());
        }
        pass?;
    }

    let mut failing_spectra = Vec::new();
    let mut passing_spectra = Vec::new();
    let mut timed_out = 0;
    for (spec, v) in spectra.into_iter().zip(&verdicts) {
        match v {
            Some(true) => failing_spectra.push(spec),
            Some(false) => passing_spectra.push(spec),
            None => timed_out += 1,
        }
    }
    if failing_spectra.is_empty() {
        bail!("No failing test run to localize (all runs passed or timed out)");
    }

    // Backward slice of the failure line, within its enclosing function.
    let slice_set = match &opts.slice_seed {
        Some(seed) => {
            let rel = relative_to(&opts.root, &seed.file);
            scout_code::slice::backward_slice_file(
                &opts.root.join(&rel),
                seed.line,
                seed.var.as_deref(),
            )
            .map(|s| locs_from_lines(&rel, &s.kept_lines))
            .unwrap_or_default()
        }
        None => HashSet::new(),
    };

    // Uncommitted diff, restricted to statements that were actually executed.
    let covered: HashSet<StatementLoc> = failing_spectra.iter().flatten().cloned().collect();
    let diff_set = crate::mutate_runner::git_diff_u0(&opts.root, &opts.base_ref)
        .map(|d| locs_in_ranges(&covered, &parse_diff_ranges(&d)))
        .unwrap_or_default();

    let suspects = rank_ochiai_suspects(
        &failing_spectra,
        &passing_spectra,
        &slice_set,
        &diff_set,
        opts.top_k,
    );
    let markdown = render_suspects(
        &suspects,
        failing_spectra.len(),
        passing_spectra.len(),
        &opts.root,
        opts.budget_tokens,
    );
    Ok(LocalizeOutcome {
        suspects,
        failing: failing_spectra.len(),
        passing: passing_spectra.len(),
        timed_out,
        elapsed_ms: started.elapsed().as_millis() as u64,
        markdown,
    })
}

/// Compact Brief section listing suspects in rank order, trimmed to `budget_tokens`.
pub fn render_suspects(
    suspects: &[RankedSuspect],
    failing: usize,
    passing: usize,
    root: &Path,
    budget_tokens: usize,
) -> String {
    if suspects.is_empty() {
        return String::new();
    }
    let header = format!("## Fault suspects ({failing} failing / {passing} passing runs)\n");
    let lines: Vec<String> = suspects
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let snippet = std::fs::read_to_string(root.join(&s.loc.file))
                .ok()
                .and_then(|t| {
                    t.lines()
                        .nth(s.loc.line.saturating_sub(1))
                        .map(|l| format!(" `{}`", l.trim()))
                })
                .unwrap_or_default();
            let mut tags = String::new();
            if s.in_backward_slice {
                tags.push_str(" [slice]");
            }
            if s.in_git_diff {
                tags.push_str(" [diff]");
            }
            format!(
                "{}. {}:{} score {:.2} (ef {}/{}, ep {}){}{}\n",
                i + 1,
                s.loc.file.display(),
                s.loc.line,
                s.final_score,
                s.executed_by_failing,
                failing,
                s.executed_by_passing,
                tags,
                snippet
            )
        })
        .collect();
    let cands: Vec<Candidate> = lines
        .iter()
        .zip(suspects)
        .map(|(l, s)| Candidate {
            tokens: scout_pack::tokens::count(l),
            score: s.final_score as f32,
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
        out.push_str(&format!("- ... {dropped} more suspect(s) over budget\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn python_available() -> bool {
        Command::new("python3").arg("--version").output().is_ok()
    }

    const GOOD: &str =
        "def f(x):\n    if x > 0:\n        r = x + 1\n    else:\n        r = 0\n    return r\n";
    const BAD: &str =
        "def f(x):\n    if x > 0:\n        r = x - 1\n    else:\n        r = 0\n    return r\n";

    #[test]
    fn localizes_buggy_branch_and_restores_worktree() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        std::fs::write(root.join("calc.py"), GOOD).unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "init"]);
        std::fs::write(root.join("calc.py"), BAD).unwrap();

        let tests = vec![
            LocalizeTest {
                label: "pos".into(),
                command: "python3 -c 'import calc; assert calc.f(5) == 6'".into(),
            },
            LocalizeTest {
                label: "neg".into(),
                command: "python3 -c 'import calc; assert calc.f(-1) == 0'".into(),
            },
        ];
        let mut opts = LocalizeOptions::new(
            root,
            vec![(PathBuf::from("calc.py"), "f".to_string())],
            tests,
        );
        opts.slice_seed = Some(SliceSeed {
            file: PathBuf::from("calc.py"),
            line: 6,
            var: Some("r".into()),
        });
        let out = run_localize(&opts).unwrap();

        assert_eq!((out.failing, out.passing), (1, 1));
        let top = &out.suspects[0];
        assert_eq!(top.loc.line, 3, "{:?}", out.suspects);
        assert!(top.in_git_diff, "diff {top:?}");
        assert!(top.in_backward_slice, "slice {top:?}");
        assert!((top.ochiai_base - 1.0).abs() < 1e-9);
        // The shared entry probe executes in both runs, so it ranks below the branch.
        assert!(out
            .suspects
            .iter()
            .any(|s| s.executed_by_passing == 1 && s.final_score < top.final_score));
        assert!(out.markdown.contains("calc.py:3"));
        assert_eq!(std::fs::read_to_string(root.join("calc.py")).unwrap(), BAD);
    }

    #[test]
    fn errors_without_a_failing_run() {
        if !python_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("calc.py"), GOOD).unwrap();
        let opts = LocalizeOptions::new(
            dir.path(),
            vec![(PathBuf::from("calc.py"), "f".to_string())],
            vec![LocalizeTest {
                label: "ok".into(),
                command: "python3 -c 'import calc; calc.f(1)'".into(),
            }],
        );
        let err = run_localize(&opts).unwrap_err().to_string();
        assert!(err.contains("No failing test run"), "{err}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("calc.py")).unwrap(),
            GOOD
        );
    }

    #[test]
    fn render_respects_budget() {
        let s: Vec<RankedSuspect> = (1..=30)
            .map(|i| RankedSuspect {
                loc: StatementLoc {
                    file: PathBuf::from("a.py"),
                    line: i,
                },
                ochiai_base: 1.0,
                final_score: 1.0 / i as f64,
                executed_by_failing: 1,
                executed_by_passing: 0,
                in_backward_slice: false,
                in_git_diff: false,
            })
            .collect();
        let md = render_suspects(&s, 1, 0, Path::new("."), 60);
        assert!(scout_pack::tokens::count(&md) <= 90, "{md}");
        assert!(md.contains("over budget"));
    }
}
