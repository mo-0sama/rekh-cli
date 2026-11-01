use anyhow::{anyhow, bail, Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
use rustyline::error::ReadlineError;
use rustyline::DefaultEditor;
use scout_brief::{
    apply_delta, assemble, render_compact, render_markdown, run_section, workspace_section,
    BriefSnapshot,
};
use scout_daemon::EngineService;
use scout_shell::{execute, ExecOptions, RunReport};
use scout_store::Store;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod hook;
use hook::HookAction;

pub mod commands;
use commands::standalone::{
    execute_archive_list, execute_archive_read, execute_audit_licenses, execute_http,
    execute_regex_test, ArchiveCmd, AuditLicensesArgs, HttpArgs, RegexCmd,
};
use commands::{
    run_bisect, run_db_env, run_fuzz_smoke, run_heal, run_hotspot, run_mimic, run_mock_gen,
    run_morph, run_quality, run_test_gen, run_trace, run_tx, run_vision, BisectArgs, DbEnvCmd,
    FuzzSmokeArgs, HealArgs, HotspotArgs, MimicArgs, MockGenArgs, MorphCmd, QualityCmd,
    TestGenArgs, TraceArgs, TxArgs, VisionCmd,
};

#[derive(
    Copy,
    Clone,
    Debug,
    PartialEq,
    Eq,
    clap::ValueEnum,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    #[default]
    Markdown,
    Compact,
}

static PRETTY_JSON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--json` output. Compact by default (indentation is pure token cost for an LLM reader);
/// `--pretty` restores indented output for humans.
fn json_out<T: serde::Serialize>(v: &T) -> serde_json::Result<String> {
    if PRETTY_JSON.load(std::sync::atomic::Ordering::Relaxed) {
        serde_json::to_string_pretty(v)
    } else {
        serde_json::to_string(v)
    }
}

pub fn render_brief(b: &scout_core::Brief, format: OutputFormat) -> String {
    let stable = std::env::var("SCOUT_CACHE_STABLE")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    if stable {
        let mut cloned = b.clone();
        scout_brief::apply_cache_stable(&mut cloned);
        match format {
            OutputFormat::Markdown => scout_brief::render_markdown_stable(&cloned),
            OutputFormat::Compact => scout_brief::render_compact_stable(&cloned),
        }
    } else {
        match format {
            OutputFormat::Markdown => render_markdown(b),
            OutputFormat::Compact => render_compact(b),
        }
    }
}

#[derive(Parser)]
#[command(
    name = "scout",
    version,
    about = "Does the deterministic legwork and briefs the LLM with the result"
)]
struct Cli {
    /// Workspace root (default: nearest git root above the current directory).
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    /// Custom .scout store directory (or SCOUT_STORE env var).
    #[arg(long, global = true)]
    store: Option<PathBuf>,
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    /// Comma-separated list of JSON fields to output (default: all).
    #[arg(long, global = true, default_value = "all")]
    json_fields: String,
    /// Output format for brief text (markdown or compact).
    #[arg(long, global = true, value_enum, default_value = "markdown")]
    format: OutputFormat,
    /// Indent `--json` output (default: compact, which costs fewer tokens).
    #[arg(long, global = true)]
    pretty: bool,
    /// Stable brief generation for prompt caching (sorts sections/items, moves volatile fields to footer).
    #[arg(long, global = true)]
    cache_stable: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a command; report parsed errors, failing tests and a summary instead of raw output.
    Run {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
        #[command(flatten)]
        exec: ExecArgs,
        /// Token budget for the report.
        #[arg(long)]
        budget: Option<usize>,
        /// Minimize test execution to only test fixtures impacted by uncommitted changes.
        #[arg(long)]
        impact: bool,
        /// Session identifier for tracking turn states and runbooks (or SCOUT_SESSION env var).
        #[arg(long)]
        session: Option<String>,
        /// Show full log output (disables run-to-run log delta compression).
        #[arg(long)]
        full: bool,
    },
    /// Run project tests (auto-detects cargo test, dotnet test, pytest, etc.) with optional impact minimization.
    Test {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
        #[command(flatten)]
        exec: ExecArgs,
        /// Token budget for the report.
        #[arg(long)]
        budget: Option<usize>,
        /// Minimize test execution to only test fixtures impacted by uncommitted changes.
        #[arg(long)]
        impact: bool,
        /// Session identifier for tracking turn states and runbooks (or SCOUT_SESSION env var).
        #[arg(long)]
        session: Option<String>,
    },
    /// Gather everything for a task and emit one token-budgeted Brief for an LLM.
    Brief {
        task: String,
        /// Explicit recipe name (e.g. explore, diagnose-build, find).
        #[arg(long)]
        recipe: Option<String>,
        /// Command to run and include (repeatable; runs in parallel).
        #[arg(long = "run", value_name = "CMD")]
        runs: Vec<String>,
        #[command(flatten)]
        exec: ExecArgs,
        #[arg(long)]
        budget: Option<usize>,
        /// Session identifier for delta briefs (or SCOUT_SESSION env var).
        #[arg(long)]
        session: Option<String>,
        /// Restrict brief generation to read-only operations without running commands or mutating workspace.
        #[arg(long)]
        read_only: bool,
        /// Maximum milliseconds to spend on indexing when --read-only is enabled.
        #[arg(long, default_value_t = 3000)]
        index_budget_ms: u64,
        /// Type-shape closure depth (1 or 2, default: 2).
        #[arg(long, default_value_t = 2)]
        typeshape_depth: usize,
    },
    /// Compress text from a file or stdin to fit a token budget.
    Pack {
        file: Option<PathBuf>,
        #[arg(long)]
        budget: Option<usize>,
        /// Redact API keys, private certificates, JWT tokens, AWS credentials, and passwords.
        #[arg(long)]
        redact_secrets: bool,
    },
    /// Count tokens (o200k) in a file or stdin.
    Tokens { file: Option<PathBuf> },
    /// Print the full content behind an expand handle.
    Expand {
        handle: String,
        /// Line range, 1-based inclusive: `40:80`, `40:` or `:80`.
        #[arg(long)]
        lines: Option<String>,
        /// Only lines matching this regex, with line numbers.
        #[arg(long)]
        grep: Option<String>,
        /// Session identifier for turn tracking and read deduplication (or SCOUT_SESSION env var).
        #[arg(long)]
        session: Option<String>,
    },
    /// Update or inspect the repository file index.
    Index,
    /// Search code using hybrid BM25 lexical, exact matching, and MMR reranking.
    Search {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        budget: Option<usize>,
        #[arg(long)]
        regex: bool,
        /// Scope search to a sub-project name or path prefix.
        #[arg(long)]
        scope: Option<String>,
        /// Enable conceptual/semantic search expansion.
        #[arg(long)]
        semantic: bool,
        /// Filter results to uncommitted changed files.
        #[arg(long)]
        changed: bool,
        /// Filter results to files changed since revision.
        #[arg(long)]
        since: Option<String>,
    },
    /// Emit a PageRank repo map under a token budget.
    Map {
        #[arg(long)]
        budget: Option<usize>,
        #[arg(long)]
        focus: Option<String>,
        #[arg(long)]
        contracts: bool,
        /// Scope repo map to a sub-project name or path prefix.
        #[arg(long)]
        scope: Option<String>,
    },
    /// List detected sub-projects in a multi-root workspace.
    Projects,
    /// Run as a Model Context Protocol (MCP) server over stdio.
    Mcp,
    /// Manage the background scout daemon.
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Store a memory with automatic deduplication, importance, and tags.
    Remember {
        content: String,
        #[arg(long)]
        key: Option<String>,
        #[arg(long, default_value = "semantic")]
        kind: String,
        #[arg(long, default_value_t = 1.0)]
        importance: f64,
        #[arg(long, default_value = "workspace")]
        scope: String,
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
    },
    /// Recall memories relevant to a query, scored by BM25, recency, and importance.
    Recall {
        query: String,
        #[arg(long, default_value_t = 8)]
        limit: usize,
        #[arg(long)]
        budget: Option<usize>,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long)]
        kind: Option<String>,
    },
    /// Consolidate and prune memories.
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Fetch web content or search the web with privacy providers.
    Web {
        #[command(subcommand)]
        action: WebAction,
    },
    /// Inspect or execute declarative task recipes.
    Recipe {
        #[command(subcommand)]
        action: RecipeAction,
    },
    /// Interactive REPL with auto-session persistence, command routing, and delta briefs.
    Repl {
        #[arg(long)]
        budget: Option<usize>,
        #[arg(long)]
        session: Option<String>,
    },
    /// Run token-savings and fact-retention evaluation across tasks from a TOML tasks file.
    Eval {
        /// Path to evaluation tasks TOML file (default: engine/eval/tasks.toml or eval/tasks.toml)
        #[arg(long)]
        tasks: Option<PathBuf>,
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Static program slice isolating causal lines or downstream dataflow for a bug.
    Slice {
        /// Target in format `path/to/file.ext:line`
        target: String,
        /// Target variable name to slice on (optional)
        #[arg(long)]
        var: Option<String>,
        /// Forward slice tracing downstream dataflow instead of backward slice
        #[arg(long)]
        forward: bool,
        /// Include one-hop caller sites of the enclosing function
        #[arg(long)]
        callers: bool,
    },
    /// Transitive impact analysis and blast radius for a symbol or file.
    Impact {
        /// Symbol name or file path
        target: String,
        /// Maximum search depth
        #[arg(long, default_value_t = 3)]
        depth: usize,
        /// Token budget for report
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Code dependency graph analysis (Tarjan's SCC and cycle detection).
    Graph {
        #[command(subcommand)]
        action: GraphAction,
    },
    /// AST-validated code patching and verification.
    Patch {
        #[command(subcommand)]
        action: PatchAction,
    },
    /// Symbolic contracts, panic sites, and guard annotations.
    Contracts {
        /// File path or symbol
        target: String,
    },
    /// Automated regression blame correlator connecting failures to recent diffs.
    Regression {
        /// Optional stack trace or failure log file
        #[arg(long)]
        trace: Option<PathBuf>,
    },
    /// 3-way AST merge: merge non-overlapping symbol additions and resolve git conflicts.
    Merge {
        /// Conflicted file path to resolve in-place, or base file when using 3-way options.
        file: Option<PathBuf>,
        /// Common ancestor file for 3-way merge.
        #[arg(long)]
        base: Option<PathBuf>,
        /// Current branch version (ours) for 3-way merge.
        #[arg(long)]
        ours: Option<PathBuf>,
        /// Incoming branch version (theirs) for 3-way merge.
        #[arg(long)]
        theirs: Option<PathBuf>,
        /// Output file path (defaults to in-place edit of file/ours).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Generate shell completions for bash, zsh, fish, powershell, or elvish.
    Completions {
        /// Shell to generate completions for
        shell: clap_complete::Shell,
    },
    /// Generate man page for scout.
    Man,
    /// Run diagnostic health checks on workspace, store, index, git, and configuration.
    Doctor,
    /// Manage Claude Code PreToolUse agent hooks.
    Hook {
        #[command(subcommand)]
        action: HookAction,
    },
    /// Show file or directory outline: signatures only with expand handles [h:...] for folded bodies.
    Outline {
        /// Target file or directory path
        path: PathBuf,
        /// Maximum token budget for the outline (default: 1500)
        #[arg(long, default_value_t = 1500)]
        budget: usize,
        /// Session identifier for turn tracking and read deduplication (or SCOUT_SESSION env var).
        #[arg(long)]
        session: Option<String>,
    },
    /// Compact view of JSON / NDJSON / CSV / TSV / TOML / YAML: schema, jq-style query, structural diff.
    Data {
        /// File to read (default: stdin), or "diff" subcommand
        file: Option<PathBuf>,
        /// Optional second file to diff against (e.g. `scout data <a> --diff-with <b>`)
        #[arg(long)]
        diff_with: Option<PathBuf>,
        /// Extra positional arguments (e.g. for `scout data diff <a> <b>`)
        #[arg(trailing_var_arg = true)]
        extra: Vec<String>,
        /// Print the inferred schema (types, enums, ranges, optional fields) instead of rows.
        #[arg(long)]
        shape: bool,
        /// jq-style query, e.g. `.items[] | select(.status == "failed") | {id, error}`.
        #[arg(long, short = 'q')]
        query: Option<String>,
        /// Output encoding: auto (fewest tokens), toon, json, csv.
        #[arg(long, default_value = "auto")]
        encoding: String,
        /// Keep exactly this many rows (head, tail, anomalies, representatives).
        #[arg(long)]
        sample: Option<usize>,
        #[arg(long)]
        budget: Option<usize>,
        /// Do not redact secrets before encoding.
        #[arg(long)]
        no_redact: bool,
    },
    /// Read a file the cheapest faithful way: outline, data shape, lockfile summary, log templates, doc tree.
    Read {
        path: PathBuf,
        #[arg(long)]
        budget: Option<usize>,
        /// Focus prose on this query.
        #[arg(long, short = 'q')]
        query: Option<String>,
        /// Read minified or oversized files anyway.
        #[arg(long)]
        force: bool,
        /// Session identifier for read deduplication (or SCOUT_SESSION env var).
        #[arg(long)]
        session: Option<String>,
    },
    /// Answer a factual question from the index or a data file, with no LLM: where a symbol is
    /// defined, who calls it, which tests reach it, its history, row counts. English and Arabic.
    Ask {
        /// The question, e.g. "who calls parse_config" or "how many rows where status=failed in out.json"
        question: Vec<String>,
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Git changes with the noise removed: lockfile churn as version lists, generated files counted,
    /// reformatting named, moves detected, the rest ranked by risk, plus a commit-subject draft.
    Changes {
        /// Compare against this revision (default: working tree vs HEAD, including untracked files).
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Git history of a symbol or `file:line`: the commits that touched it, with short hunks.
    History {
        /// Symbol name or `path/to/file.ext:line`
        target: String,
        /// Maximum number of commits to show
        #[arg(long, default_value_t = 10)]
        max_commits: usize,
        /// Token budget for the report
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Symbol-level git diff summary (added, removed, modified functions/types with caller counts).
    Diff {
        /// Git revision to diff against (default: HEAD).
        rev: Option<String>,
        /// Token budget for the summary.
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Show token-savings statistics across scout commands (raw vs compressed output).
    Gain {
        /// Session identifier to filter statistics.
        #[arg(long)]
        session: Option<String>,
        /// Show only invocations from the last N days (default: 30).
        #[arg(long, default_value_t = 30)]
        since: u64,
    },
    /// Offline API lookup: inspect signatures, doc comments and source definitions from locked dependencies.
    Api {
        /// Fully qualified or bare symbol name (e.g. `serde_json::from_str`, `axios.get`).
        name: String,
        /// Target ecosystem / language (rust, ts, py).
        #[arg(long)]
        lang: Option<String>,
        /// Token budget for doc comment and signature rendering.
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Detect duplicate code functions across the codebase using simhash.
    Dupes {
        /// Token budget for report.
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Find unused exported symbols with zero references across the codebase.
    Unused {
        /// Token budget for report.
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Atomic 9-stage code transaction pipeline with rollback guarantee.
    Tx(TxArgs),
    /// Closed-loop compiler diagnostic auto-healer with monotonic reduction.
    Heal(HealArgs),
    /// Ephemeral AST runtime tracer with probe injection and anomaly detection.
    Trace(TraceArgs),
    /// Regression bisector with call-graph filtering and AST hunk isolation.
    Bisect(BisectArgs),
    /// Branch-boundary parameterized test generator.
    TestGen(TestGenArgs),
    /// 128-vector adversarial smoke fuzzer for crash detection.
    FuzzSmoke(FuzzSmokeArgs),
    /// AST-aware signature morphing updating all workspace call-sites.
    #[command(subcommand)]
    Morph(MorphCmd),
    /// AST structural pattern replication and stub generation.
    Mimic(MimicArgs),
    /// Synthetic in-memory fake/spy generation for traits.
    MockGen(MockGenArgs),
    /// Static code quality, SemVer wire-breaking, and complexity checks.
    #[command(subcommand)]
    Quality(QualityCmd),
    /// Evolutionary git hotspot radar and hidden co-change coupling.
    Hotspot(HotspotArgs),
    /// Database schema, N+1 query, env drift, and polyglot bridge verification.
    #[command(subcommand)]
    DbEnv(DbEnvCmd),
    /// AI vision grid snapping, 64-bit dHash, and visual regression diffing.
    #[command(subcommand)]
    Vision(VisionCmd),
    /// HTTP client with secret redaction and store persistence.
    Http(HttpArgs),
    /// Regular expression tester with ReDoS nested repetition detection.
    #[command(subcommand)]
    Regex(RegexCmd),
    /// Inspect or read zip/tar/tgz archives in-memory without disk extraction.
    #[command(subcommand)]
    Archive(ArchiveCmd),
    /// Dependency license compliance auditor against deny-lists.
    AuditLicenses(AuditLicensesArgs),
}

#[derive(Subcommand)]
enum GraphAction {
    /// Detect strongly connected components and circular dependency cycles.
    Scc,
    /// Report circular dependency cycles and suggested topological order.
    Cycles,
}

#[derive(Subcommand)]
enum PatchAction {
    /// Apply patch diff to a file with AST syntax and scope verification.
    Apply {
        /// Target file to patch
        file: PathBuf,
        /// Unified diff file or replacement hunk file
        diff: PathBuf,
        /// Validate AST before writing to disk
        #[arg(long, default_value_t = true)]
        validate_ast: bool,
        /// Force apply even if language grammar is unsupported
        #[arg(long, default_value_t = false)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum RecipeAction {
    /// List all available built-in, global, and workspace recipes.
    List,
    /// Run a specific recipe by name.
    Run {
        name: String,
        #[arg(default_value = "")]
        task: String,
        #[arg(long, default_value_t = 4000)]
        budget: usize,
        #[arg(long)]
        session: Option<String>,
    },
}

#[derive(Subcommand)]
enum WebAction {
    /// Fetch and extract clean Markdown from a web URL, reduced to fit token budget.
    Fetch {
        url: String,
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 1200)]
        budget: usize,
    },
    /// Search the web with privacy-respecting search providers and optionally fetch results.
    Search {
        query: String,
        #[arg(long, default_value_t = 3)]
        fetch: usize,
        #[arg(long, default_value_t = 2000)]
        budget: usize,
    },
}

#[derive(Subcommand)]
enum MemoryAction {
    /// Consolidate old episodic memories into semantic ones and prune dead memories.
    Consolidate,
}

#[derive(Subcommand)]
enum DaemonAction {
    /// Start the background daemon.
    Start {
        /// Run in foreground instead of spawning background process.
        #[arg(long)]
        foreground: bool,
    },
    /// Stop the background daemon.
    Stop,
    /// Check if the daemon is currently running.
    Status,
}

#[derive(clap::Args)]
struct ExecArgs {
    /// Seconds before the command's process group is killed.
    #[arg(long, default_value_t = 600)]
    timeout: u64,
    /// Always run, even if an identical workspace state has a cached result.
    #[arg(long)]
    no_cache: bool,
    /// Skip the destructive-command guard.
    #[arg(long)]
    allow_unsafe: bool,
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("scout: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn real_main() -> Result<ExitCode> {
    let cli = Cli::parse();
    PRETTY_JSON.store(cli.pretty, std::sync::atomic::Ordering::Relaxed);
    if cli.cache_stable {
        std::env::set_var("SCOUT_CACHE_STABLE", "1");
    }
    if let Some(ref s) = cli.store {
        std::env::set_var("SCOUT_STORE", s);
    }
    let cwd = std::env::current_dir()?;
    let root = cli
        .root
        .clone()
        .unwrap_or_else(|| scout_core::find_root(&cwd));
    let config = scout_core::ScoutConfig::load(&root);

    match cli.cmd {
        Cmd::Run {
            command,
            exec,
            budget,
            impact,
            session,
            full,
        } => {
            let budget = scout_core::resolve_budget(budget, "run", &config, 800);
            let store = Store::open(&root)?;
            let cmd_str = command.join(" ");
            let mut effective_cmd = cmd_str.clone();

            if impact {
                if let Ok(output) = std::process::Command::new("git")
                    .args(["diff", "--name-only", "HEAD"])
                    .current_dir(&root)
                    .output()
                {
                    if output.status.success() {
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        let changed_files: Vec<&str> = stdout
                            .lines()
                            .map(|l| l.trim())
                            .filter(|l| !l.is_empty())
                            .collect();
                        let mut affected_tests = std::collections::HashSet::new();
                        for cf in changed_files {
                            if let Ok(rep) = scout_code::analyze_impact(store.conn(), cf, 2, 0.1) {
                                for t in rep.affected_tests {
                                    affected_tests.insert(t);
                                }
                            }
                        }
                        if !affected_tests.is_empty() {
                            let mut tests_vec: Vec<String> = affected_tests.into_iter().collect();
                            tests_vec.sort();
                            eprintln!(
                                "scout impact: targeting {} affected test fixture(s): {}",
                                tests_vec.len(),
                                tests_vec.join(", ")
                            );
                            effective_cmd =
                                scout_code::build_impact_test_command(&cmd_str, &tests_vec);
                        } else {
                            eprintln!("scout impact: no affected tests mapped from git diff; falling back to full suite");
                        }
                    }
                }
            }

            let started = Instant::now();
            let mut report = execute(Some(&store), &effective_cmd, &exec.options(cwd, budget / 2))?;

            let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());
            if let Some(ref sid) = session_id {
                let _ =
                    scout_shell::compute_and_record_run_delta(&store, sid, &cmd_str, &mut report);
                if !full
                    && (report.excerpt.is_some()
                        || (report.diagnostics.is_empty() && report.failing_tests.is_empty()))
                {
                    let raw_text = report
                        .raw_handle
                        .as_deref()
                        .and_then(|h| store.get(h.trim_start_matches("h:")).ok().flatten())
                        .map(|(_, b)| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_else(|| {
                            format!(
                                "{}\n{}",
                                report.summary.as_deref().unwrap_or(""),
                                report.excerpt.as_deref().unwrap_or("")
                            )
                        });
                    let turn = store.get_session_turn(sid).unwrap_or(1);
                    if let Ok(dd) = scout_shell::compute_and_record_drain_delta(
                        &store, sid, &cmd_str, &raw_text, turn,
                    ) {
                        report.drain_delta = dd;
                    }
                }
                let exit_code = report.exit_code.unwrap_or(0);
                let mut text_lines = Vec::new();
                for d in &report.diagnostics {
                    text_lines.push(format!(
                        "error[{}] {}",
                        d.code.as_deref().unwrap_or(""),
                        d.message
                    ));
                }
                for t in &report.failing_tests {
                    text_lines.push(format!("test {} failed", t.name));
                }
                let sigs = scout_memory::extract_diagnostic_signatures(&text_lines);
                let _ =
                    scout_memory::auto_harvest_runbook(store.conn(), &root, sid, exit_code, &sigs);
            }

            let brief = assemble(
                &report.command,
                vec![run_section(&report)],
                report.raw_tokens,
                budget,
                ms(started),
            );
            let rendered = render_brief(&brief, cli.format);
            let out_tokens = scout_pack::tokens::count(&rendered);
            let _ =
                store.record_telemetry(session_id.as_deref(), "run", report.raw_tokens, out_tokens);

            if cli.json {
                println!("{}", json_out(&report)?);
            } else {
                print!("{rendered}");
            }
            Ok(exit_code_of(&report))
        }
        Cmd::Test {
            args,
            exec,
            budget,
            impact,
            session,
        } => {
            let budget = scout_core::resolve_budget(budget, "test", &config, 800);
            let project_info = scout_recipes::detect_project(&root);
            let test_cmd = if !args.is_empty() {
                args
            } else if let Some(cmd) = project_info.test_command {
                cmd.split_whitespace().map(|s| s.to_string()).collect()
            } else {
                vec!["cargo".to_string(), "test".to_string()]
            };

            let store = Store::open(&root)?;
            let cmd_str = test_cmd.join(" ");
            let mut effective_cmd = cmd_str.clone();

            if impact {
                if let Ok(output) = std::process::Command::new("git")
                    .args(["diff", "--name-only", "HEAD"])
                    .current_dir(&root)
                    .output()
                {
                    if output.status.success() {
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        let changed_files: Vec<&str> = stdout
                            .lines()
                            .map(|l| l.trim())
                            .filter(|l| !l.is_empty())
                            .collect();
                        let mut affected_tests = std::collections::HashSet::new();
                        for cf in changed_files {
                            if let Ok(rep) = scout_code::analyze_impact(store.conn(), cf, 2, 0.1) {
                                for t in rep.affected_tests {
                                    affected_tests.insert(t);
                                }
                            }
                        }
                        if !affected_tests.is_empty() {
                            let mut tests_vec: Vec<String> = affected_tests.into_iter().collect();
                            tests_vec.sort();
                            eprintln!(
                                "scout impact: targeting {} affected test fixture(s): {}",
                                tests_vec.len(),
                                tests_vec.join(", ")
                            );
                            effective_cmd =
                                scout_code::build_impact_test_command(&cmd_str, &tests_vec);
                        } else {
                            eprintln!("scout impact: no affected tests mapped from git diff; falling back to full suite");
                        }
                    }
                }
            }

            let started = Instant::now();
            let mut report = execute(Some(&store), &effective_cmd, &exec.options(cwd, budget / 2))?;

            let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());
            if let Some(ref sid) = session_id {
                let _ =
                    scout_shell::compute_and_record_run_delta(&store, sid, &cmd_str, &mut report);
                let exit_code = report.exit_code.unwrap_or(0);
                let mut text_lines = Vec::new();
                for d in &report.diagnostics {
                    text_lines.push(format!(
                        "error[{}] {}",
                        d.code.as_deref().unwrap_or(""),
                        d.message
                    ));
                }
                for t in &report.failing_tests {
                    text_lines.push(format!("test {} failed", t.name));
                }
                let sigs = scout_memory::extract_diagnostic_signatures(&text_lines);
                let _ =
                    scout_memory::auto_harvest_runbook(store.conn(), &root, sid, exit_code, &sigs);
            }

            let brief = assemble(
                &report.command,
                vec![run_section(&report)],
                report.raw_tokens,
                budget,
                ms(started),
            );
            let rendered = render_brief(&brief, cli.format);
            let out_tokens = scout_pack::tokens::count(&rendered);
            let _ = store.record_telemetry(
                session_id.as_deref(),
                "test",
                report.raw_tokens,
                out_tokens,
            );

            if cli.json {
                println!("{}", json_out(&report)?);
            } else {
                print!("{rendered}");
            }
            Ok(exit_code_of(&report))
        }
        Cmd::Brief {
            task,
            recipe,
            runs,
            exec,
            budget,
            session,
            read_only,
            index_budget_ms,
            typeshape_depth,
        } => {
            let budget = scout_core::resolve_budget(budget, "brief", &config, 4000);
            if read_only && !runs.is_empty() {
                anyhow::bail!("--run cannot be used with --read-only");
            }
            let started = Instant::now();
            let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());

            let mut brief = if runs.is_empty() {
                // Route through declarative recipes or run explicitly requested recipe
                scout_recipes::run_recipe_or_route_with_index_budget(
                    &root,
                    &task,
                    recipe.as_deref(),
                    budget,
                    read_only,
                    Some(index_budget_ms),
                )?
            } else {
                // Explicit parallel multi-command run
                let per_cmd = (budget / (runs.len().max(1) * 2)).max(150);
                let opts = exec.options(cwd, per_cmd);
                let (root_ref, opts_ref) = (&root, &opts);
                let reports: Vec<Result<RunReport>> = std::thread::scope(|s| {
                    let handles: Vec<_> = runs
                        .iter()
                        .map(|c| {
                            s.spawn(move || execute(Some(&Store::open(root_ref)?), c, opts_ref))
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join()
                                .unwrap_or_else(|_| bail!("command thread panicked"))
                        })
                        .collect()
                });

                let mut sections = vec![workspace_section(&root)];
                let mut raw = 0;
                for r in reports {
                    let r = r?;
                    raw += r.raw_tokens;
                    sections.push(run_section(&r));
                }
                assemble(&task, sections, raw, budget, ms(started))
            };

            // Delta brief handling
            if let Some(ref sid) = session_id {
                if let Ok(store) = Store::open(&root) {
                    // Loop detection & circuit breaker
                    let mut diag_codes = Vec::new();
                    for s in &brief.sections {
                        for item in &s.items {
                            if item.text.contains("error[")
                                || item.text.contains("CS")
                                || item.text.contains("TS")
                            {
                                diag_codes.push(item.text.chars().take(40).collect());
                            }
                        }
                    }
                    if let Ok(alert) = scout_brief::record_and_check_loop(
                        store.conn(),
                        sid,
                        &root,
                        &diag_codes,
                        &task,
                    ) {
                        if alert.detected {
                            if let Some(warn) = alert.warning_markdown {
                                let mut alert_sec =
                                    scout_core::Section::new("Circuit Breaker", false);
                                alert_sec.items.push(scout_core::Item::pinned(warn));
                                brief.sections.insert(0, alert_sec);
                            }
                        }
                    }

                    if let Ok(Some(prev_json)) = store.get_session_brief(sid) {
                        if let Ok(prev_snap) = serde_json::from_str::<BriefSnapshot>(&prev_json) {
                            apply_delta(&mut brief, &prev_snap);
                        }
                    }
                    let snap = BriefSnapshot::from_brief(&brief);
                    if let Ok(snap_json) = serde_json::to_string(&snap) {
                        let _ = store.set_session_brief(sid, &snap_json);
                    }

                    // Auto-harvest runbook when failing signatures from earlier turn turn green
                    let mut brief_exit_code = 0;
                    let mut brief_err_lines = Vec::new();
                    for s in &brief.sections {
                        if s.title.starts_with("$ ") {
                            if let Some(pos) = s.title.find("· exit ") {
                                if let Some(num_str) = s.title[pos + 7..].split_whitespace().next()
                                {
                                    if let Ok(code) = num_str.parse::<i32>() {
                                        if code != 0 {
                                            brief_exit_code = code;
                                        }
                                    }
                                }
                            }
                        }
                        for item in &s.items {
                            if item.text.contains("error")
                                || item.text.contains("CS")
                                || item.text.contains("TS")
                                || item.text.contains("failed")
                            {
                                for line in item.text.lines() {
                                    if line.contains("error") || line.contains("FAILED") {
                                        brief_err_lines.push(line.to_string());
                                    }
                                }
                            }
                        }
                    }
                    let brief_sigs = scout_memory::extract_diagnostic_signatures(&brief_err_lines);
                    let _ = scout_memory::auto_harvest_runbook(
                        store.conn(),
                        &root,
                        sid,
                        brief_exit_code,
                        &brief_sigs,
                    );
                }
            }

            // High-signal architectural enhancements: Co-Change warnings & Type Shapes
            if let Ok(store) = Store::open(&root) {
                let mut active_files = Vec::new();
                for s in &brief.sections {
                    for item in &s.items {
                        if let Some(scout_core::Provenance::File { path, .. }) = &item.source {
                            active_files.push(path.clone());
                        }
                    }
                }
                if let Ok(warnings) =
                    scout_index::query_coupling_warnings(store.conn(), &active_files)
                {
                    if !warnings.is_empty() {
                        let mut coup_sec =
                            scout_core::Section::new("Co-Change Temporal Coupling", false);
                        for w in warnings {
                            coup_sec.items.push(scout_core::Item::new(w, 8.0));
                        }
                        brief.sections.push(coup_sec);
                    }
                }

                // Type-shape closure triggered from resolved symbols in brief
                if let Some(shape_sec) = scout_code::build_type_shapes_section(
                    store.conn(),
                    &root,
                    &brief.sections,
                    typeshape_depth,
                    budget,
                ) {
                    let raw = brief.stats.raw_tokens
                        + scout_pack::tokens::count(&shape_sec.items[0].text);
                    let mut all_sections = brief.sections;
                    all_sections.push(shape_sec);
                    brief = assemble(&task, all_sections, raw, budget, brief.stats.elapsed_ms);
                }

                // Episodic Runbook Historical Fix matching
                let mut runbook_hint = None;
                for s in &brief.sections {
                    if runbook_hint.is_some() {
                        break;
                    }
                    for item in &s.items {
                        if item.text.contains("error[")
                            || item.text.contains("CS")
                            || item.text.contains("TS")
                            || item.text.contains("failed")
                        {
                            for line in item.text.lines() {
                                if line.contains("error") || line.contains("FAILED") {
                                    let trimmed = line.trim();
                                    let code = if let Some(start) = trimmed.find("error[") {
                                        trimmed[start..]
                                            .split(']')
                                            .next()
                                            .map(|c| c.trim_start_matches("error["))
                                            .unwrap_or("")
                                    } else if let Some(idx) = trimmed.find("CS") {
                                        trimmed[idx..]
                                            .split(|c: char| !c.is_ascii_alphanumeric())
                                            .next()
                                            .unwrap_or("")
                                    } else {
                                        ""
                                    };
                                    if let Ok(Some(matched_rb)) =
                                        scout_memory::find_matching_runbook(
                                            store.conn(),
                                            code,
                                            trimmed,
                                        )
                                    {
                                        runbook_hint =
                                            Some(scout_memory::format_runbook_hint(&matched_rb));
                                        break;
                                    }
                                }
                            }
                        }
                        if runbook_hint.is_some() {
                            break;
                        }
                    }
                }
                if let Some(hint_md) = runbook_hint {
                    let mut rb_sec = scout_core::Section::new("Historical Fixes & Runbooks", false);
                    rb_sec.items.push(scout_core::Item::new(hint_md, 9.0));
                    brief.sections.push(rb_sec);
                }
                if let Ok(store) = Store::open(&root) {
                    let r_name = recipe.as_deref().unwrap_or("custom");
                    scout_recipes::record_and_apply_markov_inlining(
                        Some(&store),
                        r_name,
                        &mut brief,
                        budget,
                    );
                }
            }

            let rendered = render_brief(&brief, cli.format);
            let out_tokens = scout_pack::tokens::count(&rendered);
            if let Ok(store) = Store::open(&root) {
                let _ = store.record_telemetry(
                    session_id.as_deref(),
                    "brief",
                    brief.stats.raw_tokens,
                    out_tokens,
                );
            }

            if cli.json {
                brief.markdown = Some(rendered);
                print_brief_json(&brief, &cli.json_fields)?;
            } else {
                print!("{rendered}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Pack {
            file,
            budget,
            redact_secrets,
        } => {
            let budget = scout_core::resolve_budget(budget, "pack", &config, 1000);
            let mut text = read_input(file)?;
            if redact_secrets {
                text = scout_pack::redact_secrets(&text);
            }
            let c = match scout_data::process(
                &text,
                &scout_data::Options {
                    budget,
                    redact: false,
                    ..Default::default()
                },
            ) {
                Ok(d) => scout_pack::compress::Compressed {
                    text: d.text,
                    raw_tokens: d.raw_tokens,
                    tokens: d.tokens,
                },
                Err(_) => scout_pack::compress::compress(&text, budget),
            };
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({ "text": c.text, "raw_tokens": c.raw_tokens, "tokens": c.tokens })
                );
            } else {
                println!("{}", c.text);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Tokens { file } => {
            let n = scout_pack::tokens::count(&read_input(file)?);
            if cli.json {
                println!("{}", serde_json::json!({ "tokens": n }));
            } else {
                println!("{n}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Expand {
            handle,
            lines,
            grep,
            session,
        } => {
            let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());
            let store = Store::open(&root).ok();
            if let Some(ref s) = store {
                let _ = s.record_handle_expand(&handle);
            }
            let service = scout_daemon::get_service(&root);
            let expanded = service.expand(&handle, lines.as_deref(), grep.as_deref())?;

            if let (Some(sid), Some(s)) = (session_id, store.as_ref()) {
                let current_turn = s.advance_session_turn(&sid)?;
                let content_hash = format!(
                    "{:016x}",
                    xxhash_rust::xxh3::xxh3_64(expanded.text.as_bytes())
                );
                let blob_handle = s.put("expand", &handle, expanded.text.as_bytes())?;
                if let Some(prev) = s.check_or_record_session_read(
                    &sid,
                    &handle,
                    &content_hash,
                    &blob_handle,
                    current_turn,
                )? {
                    let msg = format!("unchanged since turn {} [{}]", prev.turn, prev.handle);
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "target": handle,
                                "status": "unchanged",
                                "since_turn": prev.turn,
                                "handle": prev.handle,
                                "message": msg,
                            })
                        );
                    } else {
                        println!("{msg}");
                    }
                    return Ok(ExitCode::SUCCESS);
                }
            }

            if cli.json {
                println!("{}", json_out(&expanded)?);
            } else {
                io::stdout().write_all(expanded.text.as_bytes())?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Index => {
            let service = scout_daemon::get_service(&root);
            let stats = service.refresh()?;
            if cli.json {
                println!("{}", json_out(&stats)?);
            } else {
                println!(
                    "Indexed files in {}ms (+{}, ~{}, -{})",
                    stats.ms, stats.added, stats.changed, stats.removed
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Search {
            query,
            limit,
            budget,
            regex,
            scope,
            semantic: _,
            changed,
            since,
        } => {
            let budget = scout_core::resolve_budget(budget, "search", &config, 1500);
            let file_filter = if changed || since.is_some() {
                Some(scout_search::git_changed_files(
                    &root,
                    changed,
                    since.as_deref(),
                )?)
            } else {
                None
            };
            let service = scout_daemon::get_service(&root);
            let res = service.search_filtered(
                &query,
                limit,
                budget,
                regex,
                scope.as_deref(),
                file_filter.as_ref(),
            )?;
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                let has_evidence = !res.items.is_empty();
                let section = scout_core::Section {
                    title: format!(
                        "Search: \"{}\" ({} results, {}ms)",
                        res.query,
                        res.items.len(),
                        res.elapsed_ms
                    ),
                    stable: false,
                    items: res.items,
                    handle: None,
                    elided: 0,
                };
                let brief = scout_core::Brief {
                    task: format!("search \"{query}\""),
                    sections: vec![section],
                    stats: scout_core::Stats {
                        raw_tokens: 0,
                        packed_tokens: res.packed_tokens,
                        budget,
                        elapsed_ms: res.elapsed_ms,
                    },
                    evidence: has_evidence,
                    markdown: None,
                };
                print!("{}", render_brief(&brief, cli.format));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Map {
            budget,
            focus,
            contracts,
            scope,
        } => {
            let budget = scout_core::resolve_budget(budget, "map", &config, 2000);
            let service = scout_daemon::get_service(&root);
            let map = service.map_scoped(budget, focus.as_deref(), contracts, scope.as_deref())?;
            if cli.json {
                println!("{}", json_out(&map)?);
            } else {
                print!("{}", map.text);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Projects => {
            let subprojects = scout_code::detect_subprojects(&root);
            if cli.json {
                println!("{}", json_out(&subprojects)?);
            } else {
                println!("Detected {} sub-projects:", subprojects.len());
                for sp in subprojects {
                    println!(
                        "- {} [{}] ({}) -> {}",
                        sp.name, sp.project_type, sp.path, sp.manifest
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Mcp => {
            let server = scout_mcp::McpServer::new(root);
            server.run_stdio()?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Daemon { action } => match action {
            DaemonAction::Start { foreground } => {
                if foreground {
                    println!("Starting scout daemon on {}...", root.display());
                    let server = scout_daemon::server::DaemonServer::new(root)?;
                    server.run()?;
                } else {
                    let exe = std::env::current_exe()?;
                    let child = std::process::Command::new(exe)
                        .arg("--root")
                        .arg(&root)
                        .arg("daemon")
                        .arg("start")
                        .arg("--foreground")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()?;

                    let wait_start = Instant::now();
                    while wait_start.elapsed() < Duration::from_secs(2) {
                        if let Some(client) = scout_daemon::client::DaemonClient::connect(
                            &root,
                            Duration::from_millis(50),
                        ) {
                            if client.ping().unwrap_or(false) {
                                break;
                            }
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    println!("Scout daemon spawned in background (pid: {}).", child.id());
                }
                Ok(ExitCode::SUCCESS)
            }
            DaemonAction::Stop => {
                if let Some(client) =
                    scout_daemon::client::DaemonClient::connect(&root, Duration::from_millis(100))
                {
                    // Send shutdown via client
                    let _ = client.shutdown();
                    println!("Daemon stopped.");
                } else {
                    println!("Daemon is not running.");
                }
                Ok(ExitCode::SUCCESS)
            }
            DaemonAction::Status => {
                if let Some(client) =
                    scout_daemon::client::DaemonClient::connect(&root, Duration::from_millis(50))
                {
                    if client.ping().unwrap_or(false) {
                        println!("Scout daemon is running for {}", root.display());
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                println!("Scout daemon is not running.");
                Ok(ExitCode::SUCCESS)
            }
        },
        Cmd::Remember {
            content,
            key,
            kind,
            importance,
            scope,
            tags,
        } => {
            let mem_store = if scope == "global" {
                scout_memory::MemoryStore::open_global()?
            } else {
                scout_memory::MemoryStore::open_workspace(&root)?
            };

            let mem = mem_store.remember(scout_memory::RememberOptions {
                scope,
                kind,
                key,
                content,
                tags,
                importance,
            })?;

            if cli.json {
                println!("{}", json_out(&mem)?);
            } else {
                println!(
                    "Stored memory '{}' (id: {}, access_count: {})",
                    mem.key, mem.id, mem.access_count
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Recall {
            query,
            limit,
            budget,
            scope,
            kind,
        } => {
            let budget = scout_core::resolve_budget(budget, "recall", &config, 500);
            let mem_store = if scope.as_deref() == Some("global") {
                scout_memory::MemoryStore::open_global()?
            } else {
                scout_memory::MemoryStore::open_workspace(&root)?
            };

            let memories = mem_store.recall(scout_memory::RecallOptions {
                query,
                scope,
                kind,
                limit,
                budget,
            })?;

            if cli.json {
                println!("{}", json_out(&memories)?);
            } else {
                println!("Recalled {} memories:", memories.len());
                for mem in &memories {
                    let score = mem
                        .score
                        .map(|s| format!("score: {:.2}, ", s))
                        .unwrap_or_default();
                    println!(
                        "- [{}] {} ({}{}accesses): {}",
                        mem.kind, mem.key, score, mem.access_count, mem.content
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Memory { action } => match action {
            MemoryAction::Consolidate => {
                let mem_store = scout_memory::MemoryStore::open_workspace(&root)?;
                let rep = mem_store.consolidate()?;
                if cli.json {
                    println!("{}", json_out(&rep)?);
                } else {
                    println!(
                        "Consolidation complete: {} episodic entries merged, {} pruned.",
                        rep.consolidated, rep.pruned
                    );
                }
                Ok(ExitCode::SUCCESS)
            }
        },
        Cmd::Web { action } => match action {
            WebAction::Fetch { url, query, budget } => {
                let store = Store::open(&root).ok();
                let res =
                    scout_web::fetch_and_extract(&url, query.as_deref(), budget, store.as_ref())?;
                if cli.json {
                    println!("{}", json_out(&res)?);
                } else {
                    println!("{}", res.markdown);
                }
                Ok(ExitCode::SUCCESS)
            }
            WebAction::Search {
                query,
                fetch,
                budget,
            } => {
                let store = Store::open(&root).ok();
                let res = scout_web::web_search(&query, fetch, budget, store.as_ref())?;
                if cli.json {
                    println!("{}", json_out(&res)?);
                } else {
                    println!(
                        "Search: \"{}\" ({} hits, {} pages fetched)\n",
                        res.query,
                        res.hits.len(),
                        res.pages.len()
                    );
                    for hit in &res.hits {
                        println!("- [{}]({}): {}\n", hit.title, hit.url, hit.snippet);
                    }
                    for page in &res.pages {
                        println!(
                            "\n---\n### [{}]({})\n\n{}\n",
                            page.title, page.url, page.markdown
                        );
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
        },
        Cmd::Recipe { action } => match action {
            RecipeAction::List => {
                let recipes = scout_recipes::load_all_recipes(&root);
                if cli.json {
                    println!("{}", json_out(&recipes)?);
                } else {
                    println!("Available Scout recipes ({}):", recipes.len());
                    for r in recipes {
                        println!("  {:16} {}", r.name, r.description);
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
            RecipeAction::Run {
                name,
                task,
                budget,
                session,
            } => {
                let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());
                let task_str = if task.trim().is_empty() {
                    format!("recipe: {}", name)
                } else {
                    task
                };
                let mut brief = scout_recipes::run_recipe_or_route(
                    &root,
                    &task_str,
                    Some(&name),
                    budget,
                    false,
                )?;

                if let Some(ref sid) = session_id {
                    if let Ok(store) = Store::open(&root) {
                        if let Ok(Some(prev_json)) = store.get_session_brief(sid) {
                            if let Ok(prev_snap) = serde_json::from_str::<BriefSnapshot>(&prev_json)
                            {
                                apply_delta(&mut brief, &prev_snap);
                            }
                        }
                        let snap = BriefSnapshot::from_brief(&brief);
                        if let Ok(snap_json) = serde_json::to_string(&snap) {
                            let _ = store.set_session_brief(sid, &snap_json);
                        }
                    }
                }

                if cli.json {
                    brief.markdown = Some(render_brief(&brief, cli.format));
                    print_brief_json(&brief, &cli.json_fields)?;
                } else {
                    print!("{}", render_brief(&brief, cli.format));
                }
                Ok(ExitCode::SUCCESS)
            }
        },
        Cmd::Repl { budget, session } => {
            let budget = scout_core::resolve_budget(budget, "repl", &config, 4000);
            run_repl(&root, budget, session, cli.format)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Eval { tasks, budget } => {
            let budget = scout_core::resolve_budget(budget, "eval", &config, 2000);
            let tasks_path = tasks
                .or_else(|| {
                    let p1 = root.join("engine/eval/tasks.toml");
                    if p1.exists() {
                        Some(p1)
                    } else {
                        let p2 = root.join("eval/tasks.toml");
                        if p2.exists() {
                            Some(p2)
                        } else {
                            None
                        }
                    }
                })
                .context("Could not find evaluation tasks TOML file. Specify --tasks <path>.")?;

            let content = std::fs::read_to_string(&tasks_path)
                .with_context(|| format!("Reading tasks from {}", tasks_path.display()))?;
            let tasks_file: EvalTasksFile = toml::from_str(&content)
                .with_context(|| format!("Parsing {}", tasks_path.display()))?;

            run_eval(&root, tasks_file.task, budget, cli.json, cli.format)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Slice {
            target,
            var,
            forward,
            callers,
        } => {
            let (path_str, line_str) = target
                .split_once(':')
                .ok_or_else(|| anyhow!("target must be path:line"))?;
            let line_num: usize = line_str
                .parse()
                .map_err(|_| anyhow!("invalid line number"))?;
            let full_path = root.join(path_str);
            let mut res = if forward {
                scout_code::forward_slice_file(&full_path, line_num, var.as_deref())?
            } else {
                scout_code::backward_slice_file(&full_path, line_num, var.as_deref())?
            };
            if callers {
                if let Ok(store) = Store::open(&root) {
                    res = scout_code::attach_caller_slices(store.conn(), &root, res)?;
                }
            }
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                let mode_label = if forward {
                    "Forward Slice"
                } else {
                    "Backward Slice"
                };
                println!(
                    "### {} `{}` (line {} -> {} kept)\n```{}\n{}\n```",
                    mode_label,
                    res.function_name,
                    line_num,
                    res.kept_lines_count,
                    scout_core::Lang::from_path(&full_path),
                    res.sliced_text
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Impact {
            target,
            depth,
            budget,
        } => {
            let budget = scout_core::resolve_budget(budget, "impact", &config, 1500);
            let store = Store::open(&root)?;
            let report =
                scout_code::analyze_impact_precise(store.conn(), &root, &target, depth, 0.05)?;
            if cli.json {
                println!("{}", json_out(&report)?);
            } else {
                let md = scout_code::format_impact_markdown(&report);
                let section = scout_core::Section::new(format!("Impact: {}", report.target), false);
                let _brief = assemble(
                    &format!("impact {}", report.target),
                    vec![section],
                    0,
                    budget,
                    0,
                );
                print!("{md}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Graph { action } => {
            let store = Store::open(&root)?;
            let scc_report = scout_code::analyze_scc(store.conn())?;
            match action {
                GraphAction::Scc => {
                    if cli.json {
                        println!("{}", json_out(&scc_report)?);
                    } else {
                        println!(
                            "### Strongly Connected Components ({} components across {} files)",
                            scc_report.total_sccs, scc_report.total_nodes
                        );
                        println!(
                            "- Circular dependency cycles detected: {}",
                            scc_report.cycles.len()
                        );
                    }
                }
                GraphAction::Cycles => {
                    if cli.json {
                        println!("{}", json_out(&scc_report.cycles)?);
                    } else {
                        println!(
                            "### Circular Dependency Cycles ({} detected)",
                            scc_report.cycles.len()
                        );
                        for (i, c) in scc_report.cycles.iter().enumerate() {
                            println!(
                                "{}. Cycle between {} files: {}",
                                i + 1,
                                c.len(),
                                c.join(" <-> ")
                            );
                        }
                        if !scc_report.topological_order.is_empty() {
                            println!("\n### Suggested Topological Compilation Order:");
                            for (i, layer) in
                                scc_report.topological_order.iter().take(10).enumerate()
                            {
                                println!("  Layer {}: {}", i + 1, layer.join(", "));
                            }
                        }
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Patch { action } => {
            match action {
                PatchAction::Apply {
                    file,
                    diff,
                    validate_ast,
                    force,
                } => {
                    let full_file = root.join(&file);
                    let diff_text = std::fs::read_to_string(&diff)?;
                    let report = scout_code::apply_and_validate_patch(
                        &full_file,
                        &diff_text,
                        validate_ast,
                        force,
                    )?;
                    if cli.json {
                        println!("{}", json_out(&report)?);
                    } else if report.validation.valid {
                        println!(
                            "Patch successfully verified and applied to `{}`",
                            full_file.display()
                        );
                    } else {
                        eprintln!(
                            "Patch rejected for `{}`: {:?}",
                            full_file.display(),
                            report.validation.error_message
                        );
                        return Ok(ExitCode::from(1));
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Contracts { target } => {
            let full_path = root.join(&target);
            let contracts = if full_path.is_file() {
                scout_code::extract_contracts_file(&full_path)?
            } else {
                Vec::new()
            };
            if cli.json {
                println!("{}", json_out(&contracts)?);
            } else {
                println!("### Symbolic Contracts for `{target}`\n");
                for c in &contracts {
                    println!(
                        "- `{}` (lines {}-{}):\n  `{}`",
                        c.function_name, c.line_start, c.line_end, c.summary_annotation
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Regression { trace } => {
            let store = Store::open(&root)?;
            let failure_locations = if let Some(tr) = trace {
                let content = std::fs::read_to_string(tr)?;
                let parsed = scout_shell::parsers::parse("failure", &content);
                parsed
                    .diagnostics
                    .into_iter()
                    .filter_map(|d| d.file.map(|f| (f, d.line)))
                    .collect()
            } else {
                Vec::new()
            };
            let report =
                scout_shell::correlate_regression(&root, Some(store.conn()), &failure_locations)?;
            if cli.json {
                println!("{}", json_out(&report)?);
            } else {
                print!("{}", scout_shell::format_regression_markdown(&report));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Merge {
            file,
            base,
            ours,
            theirs,
            output,
        } => {
            let report = if let (Some(o), Some(t)) = (&ours, &theirs) {
                let full_o = if o.is_absolute() {
                    o.clone()
                } else {
                    root.join(o)
                };
                let full_t = if t.is_absolute() {
                    t.clone()
                } else {
                    root.join(t)
                };
                let full_out = output.as_ref().map(|p| {
                    if p.is_absolute() {
                        p.clone()
                    } else {
                        root.join(p)
                    }
                });

                if full_o.exists() && full_t.exists() {
                    let full_b = if let Some(b) = &base {
                        if b.is_absolute() {
                            b.clone()
                        } else {
                            root.join(b)
                        }
                    } else {
                        full_o.clone()
                    };
                    scout_code::merge_3way_files(&full_b, &full_o, &full_t, full_out.as_deref())?
                } else if let Some(f) = &file {
                    let o_str = o.to_string_lossy();
                    let t_str = t.to_string_lossy();
                    scout_code::merge_branches(f, &o_str, &t_str, full_out.as_deref(), &root)?
                } else {
                    anyhow::bail!("missing file path for branch merge: specify scout merge <file> --ours <branch> --theirs <branch>");
                }
            } else if let Some(f) = file {
                let full_f = if f.is_absolute() {
                    f.clone()
                } else {
                    root.join(f)
                };
                scout_code::merge_conflicted_file(&full_f)?
            } else {
                let status_out = std::process::Command::new("git")
                    .args(["diff", "--name-only", "--diff-filter=U"])
                    .current_dir(&root)
                    .output();
                let mut conflicted_files = Vec::new();
                if let Ok(out) = status_out {
                    for line in String::from_utf8_lossy(&out.stdout).lines() {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            conflicted_files.push(root.join(trimmed));
                        }
                    }
                }
                if conflicted_files.is_empty() {
                    println!("No unmerged conflict files detected.");
                    return Ok(ExitCode::SUCCESS);
                }
                let mut total_resolved = 0;
                let mut total_remaining = 0;
                for cf in &conflicted_files {
                    if let Ok(rep) = scout_code::merge_conflicted_file(cf) {
                        total_resolved += rep.conflicts_resolved;
                        total_remaining += rep.conflicts_remaining;
                    }
                }
                println!(
                    "Processed {} conflicted files: {} conflicts resolved, {} remaining.",
                    conflicted_files.len(),
                    total_resolved,
                    total_remaining
                );
                return Ok(if total_remaining == 0 {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                });
            };

            if cli.json {
                println!("{}", json_out(&report)?);
            } else {
                println!("Merge report for `{}`:", report.file_path);
                println!("  Conflicts found: {}", report.conflicts_found);
                println!("  Resolved cleanly via AST: {}", report.conflicts_resolved);
                println!("  Real conflicts remaining: {}", report.conflicts_remaining);
                if report.success {
                    println!("Result: All conflicts resolved successfully.");
                } else {
                    println!("Result: Real conflicts left untouched for manual review.");
                }
            }

            if report.success {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::FAILURE)
            }
        }
        Cmd::Completions { shell } => {
            let mut cmd = Cli::command();
            if cli.json {
                let mut buf = Vec::new();
                clap_complete::generate(shell, &mut cmd, "scout", &mut buf);
                let text = String::from_utf8_lossy(&buf);
                println!(
                    "{}",
                    json_out(&serde_json::json!({
                        "shell": format!("{:?}", shell).to_lowercase(),
                        "completions": text,
                    }))?
                );
            } else {
                clap_complete::generate(shell, &mut cmd, "scout", &mut io::stdout());
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Man => {
            let cmd = Cli::command();
            if cli.json {
                let mut buf = Vec::new();
                clap_mangen::Man::new(cmd).render(&mut buf)?;
                let text = String::from_utf8_lossy(&buf);
                println!(
                    "{}",
                    json_out(&serde_json::json!({
                        "man": text,
                    }))?
                );
            } else {
                clap_mangen::Man::new(cmd).render(&mut io::stdout())?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Doctor => run_doctor(&root, cli.json),
        Cmd::Hook { action } => match action {
            HookAction::Install {
                print,
                settings,
                budget,
                auto_allow,
                ..
            } => {
                let settings_path =
                    settings.unwrap_or_else(|| hook::get_default_settings_path(&root));
                hook::install_hook(&settings_path, print, budget, auto_allow)?;
                Ok(ExitCode::SUCCESS)
            }
            HookAction::Uninstall { settings, .. } => {
                let settings_path =
                    settings.unwrap_or_else(|| hook::get_default_settings_path(&root));
                hook::uninstall_hook(&settings_path)?;
                Ok(ExitCode::SUCCESS)
            }
            HookAction::Rewrite { budget, auto_allow } => {
                let mut input = String::new();
                io::stdin().read_to_string(&mut input)?;
                // No output means "no opinion": Claude Code's normal permission flow decides.
                if let Some(output) = hook::handle_rewrite(&input, budget, auto_allow)? {
                    println!("{output}");
                }
                Ok(ExitCode::SUCCESS)
            }
        },
        Cmd::History {
            target,
            max_commits,
            budget,
        } => {
            let budget = scout_core::resolve_budget(budget, "history", &config, 1000);
            let store = Store::open(&root).ok();
            let conn = store.as_ref().map(|s| s.conn());
            let report = scout_code::symbol_history(&root, conn, &target, max_commits)?;
            if cli.json {
                println!("{}", json_out(&report)?);
            } else {
                let brief = scout_brief::format_history_brief(&report, budget);
                print!("{}", render_brief(&brief, cli.format));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Outline {
            path,
            budget,
            session,
        } => {
            let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());
            let budget = scout_core::config::resolve_budget(Some(budget), "outline", &config, 1500);
            let store = Store::open(&root).ok();
            let res = scout_code::outline_target(&path, &root, store.as_ref(), budget)?;

            if let (Some(sid), Some(s)) = (session_id, store.as_ref()) {
                let current_turn = s.advance_session_turn(&sid)?;
                let path_str = path.to_string_lossy().to_string();
                let content_hash =
                    format!("{:016x}", xxhash_rust::xxh3::xxh3_64(res.text().as_bytes()));
                let blob_handle = s.put("outline", &path_str, res.text().as_bytes())?;
                if let Some(prev) = s.check_or_record_session_read(
                    &sid,
                    &path_str,
                    &content_hash,
                    &blob_handle,
                    current_turn,
                )? {
                    let msg = format!("unchanged since turn {} [{}]", prev.turn, prev.handle);
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "target": path_str,
                                "status": "unchanged",
                                "since_turn": prev.turn,
                                "handle": prev.handle,
                                "message": msg,
                            })
                        );
                    } else {
                        println!("{msg}");
                    }
                    return Ok(ExitCode::SUCCESS);
                }
            }

            if cli.json {
                match res {
                    scout_code::OutlineResult::File(f) => {
                        println!("{}", json_out(&f)?);
                    }
                    scout_code::OutlineResult::Directory(d) => {
                        println!("{}", json_out(&d)?);
                    }
                }
            } else {
                println!("{}", res.text());
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Data {
            file,
            diff_with,
            extra,
            shape,
            query,
            encoding,
            sample,
            budget,
            no_redact,
        } => {
            let budget = scout_core::resolve_budget(budget, "data", &config, 1500);

            // Check if diff mode is requested either via `scout data diff <a> <b>` or `scout data <a> --diff-with <b>`
            let diff_pair: Option<(PathBuf, PathBuf)> = if file.as_deref().and_then(|p| p.to_str())
                == Some("diff")
            {
                if extra.len() >= 2 {
                    Some((PathBuf::from(&extra[0]), PathBuf::from(&extra[1])))
                } else {
                    bail!("scout data diff requires two file arguments: scout data diff <a> <b>");
                }
            } else if let (Some(fa), Some(fb)) = (file.as_ref(), diff_with.as_ref()) {
                Some((fa.clone(), fb.clone()))
            } else {
                None
            };

            if let Some((path_a, path_b)) = diff_pair {
                let resolved_a = scout_read::resolve_in_root(&path_a, &root)?;
                let resolved_b = scout_read::resolve_in_root(&path_b, &root)?;
                let raw_a = std::fs::read_to_string(&resolved_a)
                    .with_context(|| format!("cannot read {}", path_a.display()))?;
                let raw_b = std::fs::read_to_string(&resolved_b)
                    .with_context(|| format!("cannot read {}", path_b.display()))?;

                let ext_a = resolved_a.extension().and_then(|e| e.to_str());
                let ext_b = resolved_b.extension().and_then(|e| e.to_str());

                let parsed_a = scout_data::parse_with_hint(&raw_a, ext_a).ok_or_else(|| {
                    anyhow!("cannot parse structured data from {}", path_a.display())
                })?;
                let parsed_b = scout_data::parse_with_hint(&raw_b, ext_b).ok_or_else(|| {
                    anyhow!("cannot parse structured data from {}", path_b.display())
                })?;

                let diff_res = scout_data::diff_values_with(
                    &parsed_a.value,
                    &parsed_b.value,
                    budget,
                    !no_redact,
                );
                let raw_tokens =
                    scout_pack::tokens::count(&raw_a) + scout_pack::tokens::count(&raw_b);
                let out_tokens = diff_res.tokens;

                let handle = if let Ok(store) = Store::open(&root) {
                    let _ = store.record_telemetry(None, "data", raw_tokens, out_tokens);
                    if diff_res.total_differences > 0 {
                        store
                            .put(
                                "data_diff",
                                &format!("{}:{}", path_a.display(), path_b.display()),
                                diff_res.changes.join("\n").as_bytes(),
                            )
                            .ok()
                    } else {
                        None
                    }
                } else {
                    None
                };

                if cli.json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "file_a": path_a.to_string_lossy(),
                            "file_b": path_b.to_string_lossy(),
                            "differences": diff_res.total_differences,
                            "changes": diff_res.changes,
                            "text": diff_res.text,
                            "handle": handle,
                        })
                    );
                } else {
                    println!("{}", diff_res.text);
                    if let Some(h) = handle {
                        if diff_res.text.contains("omitted") {
                            println!("[full diff: {h}]");
                        }
                    }
                }
                return Ok(ExitCode::SUCCESS);
            }

            let raw = read_input(file)?;
            let opts = scout_data::Options {
                budget,
                encoding: encoding.parse()?,
                query,
                shape,
                sample,
                redact: !no_redact,
            };
            match scout_data::process(&raw, &opts) {
                Ok(out) => {
                    let raw_tokens = scout_pack::tokens::count(&raw);
                    if let Ok(store) = Store::open(&root) {
                        let _ = store.record_telemetry(None, "data", raw_tokens, out.tokens);
                    }
                    let lossy = out.omitted_rows > 0 || shape || opts.query.is_some();
                    let handle = if lossy {
                        Store::open(&root)
                            .ok()
                            .and_then(|s| s.put("data", "stdin", raw.as_bytes()).ok())
                    } else {
                        None
                    };
                    if cli.json {
                        let mut v = serde_json::to_value(&out)?;
                        v["handle"] = serde_json::json!(handle);
                        println!("{v}");
                    } else {
                        println!("{}", out.text);
                        if let Some(h) = handle {
                            println!("[full input: {h}]");
                        }
                    }
                }
                Err(e) if opts.query.is_none() && !shape => {
                    eprintln!("scout: {e}; falling back to text compression");
                    let c = scout_pack::compress::compress(&raw, budget);
                    println!("{}", c.text);
                }
                Err(e) => return Err(e),
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Read {
            path,
            budget,
            query,
            force,
            session,
        } => {
            let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());
            let budget = scout_core::resolve_budget(budget, "read", &config, 1500);
            let store = Store::open(&root).ok();

            // P1: peek at previous read record BEFORE reading, so we can build a delta if changed.
            let prev_read = session_id
                .as_deref()
                .zip(store.as_ref())
                .and_then(|(sid, s)| {
                    let target = path.to_string_lossy().to_string();
                    s.get_session_read(sid, &target).ok().flatten()
                });

            let res = scout_read::read_path(
                &path,
                &root,
                store.as_ref(),
                &scout_read::ReadOptions {
                    budget,
                    query: query.as_deref(),
                    force,
                },
            )?;
            if let (Some(ref sid), Some(s)) = (&session_id, store.as_ref()) {
                let turn = s.advance_session_turn(sid)?;
                let target = path.to_string_lossy().to_string();
                // Raw bytes are kept only for code, which the symbol delta needs. Every other kind
                // stores what was shown: an env file's raw content must never sit behind a handle
                // that `unchanged since turn N [h:…]` prints.
                let raw_file = if res.kind == "code" {
                    std::fs::read_to_string(root.join(&path)).ok()
                } else {
                    None
                };
                let hash = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(res.text.as_bytes()));
                let stored_bytes = raw_file.as_deref().unwrap_or(&res.text).as_bytes();
                // Raw code gets its own kind so a delta is only ever computed against raw code: records
                // from before the delta existed hold outline text under "read".
                let blob_kind = if res.kind == "code" {
                    "read-raw"
                } else {
                    "read"
                };
                let blob = s.put(blob_kind, &target, stored_bytes)?;
                if let Some(prev) =
                    s.check_or_record_session_read(sid, &target, &hash, &blob, turn)?
                {
                    let msg = format!("unchanged since turn {} [{}]", prev.turn, prev.handle);
                    let _ = s.record_telemetry(
                        Some(sid),
                        "read",
                        res.raw_tokens,
                        scout_pack::tokens::count(&msg),
                    );
                    if cli.json {
                        println!(
                            "{}",
                            serde_json::json!({ "target": target, "status": "unchanged", "since_turn": prev.turn, "handle": prev.handle, "message": msg })
                        );
                    } else {
                        println!("{msg}");
                    }
                    return Ok(ExitCode::SUCCESS);
                }
                // P1: file changed — try to emit a symbol-level delta instead of full content.
                if let Some(prev_rec) = prev_read {
                    let lang = scout_core::Lang::from_path(&path);
                    if lang != scout_core::Lang::Other {
                        // Only a raw-code blob is a valid base; older records hold outline text.
                        if let Ok(Some((_meta, old_bytes))) = s
                            .get(prev_rec.handle.trim_start_matches("h:"))
                            .map(|o| o.filter(|(m, _)| m.kind == "read-raw"))
                        {
                            let old_text = String::from_utf8_lossy(&old_bytes).into_owned();
                            let file_str = path.to_string_lossy();
                            let curr_file_text = raw_file.as_deref().unwrap_or(&res.text);
                            if let Some(delta) = scout_code::diff_content_by_symbols(
                                &old_text,
                                curr_file_text,
                                lang,
                                &file_str,
                                prev_rec.turn,
                            ) {
                                let _ = s.record_telemetry(
                                    Some(sid),
                                    "read",
                                    res.raw_tokens,
                                    scout_pack::tokens::count(&delta),
                                );
                                if cli.json {
                                    println!(
                                        "{}",
                                        serde_json::json!({
                                            "target": target,
                                            "status": "changed_delta",
                                            "text": delta,
                                            "tokens": scout_pack::tokens::count(&delta),
                                        })
                                    );
                                } else {
                                    println!("{delta}");
                                }
                                return Ok(ExitCode::SUCCESS);
                            }
                        }
                    }
                }
            }
            if let Some(ref s) = store {
                let _ =
                    s.record_telemetry(session_id.as_deref(), "read", res.raw_tokens, res.tokens);
            }
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                println!("{}", res.text);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Ask { question, budget } => {
            let budget = scout_core::resolve_budget(budget, "ask", &config, 1200);
            let store = Store::open(&root).ok();
            let res = scout_read::ask::ask(&root, store.as_ref(), &question.join(" "), budget)?;
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                println!("{}", res.text);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Changes { since, budget } => {
            let budget = scout_core::resolve_budget(budget, "changes", &config, 1500);
            let store = Store::open(&root).ok();
            let res = scout_read::changes::changes(
                &root,
                store.as_ref(),
                &scout_read::changes::ChangesOptions {
                    rev: since.as_deref(),
                    budget,
                },
            )?;
            if cli.json {
                println!("{}", json_out(&res)?);
            } else {
                println!("{}", res.text);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Diff { rev, budget } => {
            let budget = scout_core::resolve_budget(budget, "diff", &config, 1200);
            let store = Store::open(&root).ok();
            let conn = store.as_ref().map(|s| s.conn());
            let summary = scout_code::compute_symbol_diff(&root, rev.as_deref(), conn)?;
            if cli.json {
                println!("{}", json_out(&summary)?);
            } else {
                let brief = scout_brief::format_diff_brief(&summary, budget);
                print!("{}", render_brief(&brief, cli.format));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Gain { session, since } => {
            let session_id = session.or_else(|| std::env::var("SCOUT_SESSION").ok());
            let store = Store::open(&root)?;
            let rows = store.query_telemetry(session_id.as_deref(), since)?;
            if rows.is_empty() {
                println!(
                    "No telemetry recorded in the last {since} days. Run scout commands first."
                );
                return Ok(ExitCode::SUCCESS);
            }
            let mut lines = vec![format!("# Scout token savings (last {since} days)\n")];
            lines.push(format!(
                "{:<12} {:>6} {:>10} {:>10} {:>8}",
                "command", "calls", "raw_tok", "out_tok", "saved%"
            ));
            lines.push("-".repeat(52));
            let mut total_raw = 0usize;
            let mut total_out = 0usize;
            for r in &rows {
                let pct = if r.total_raw_tokens > 0 {
                    100.0 - (r.total_out_tokens as f64 / r.total_raw_tokens as f64 * 100.0)
                } else {
                    0.0
                };
                lines.push(format!(
                    "{:<12} {:>6} {:>10} {:>10} {:>7.1}%",
                    r.cmd, r.invocations, r.total_raw_tokens, r.total_out_tokens, pct
                ));
                total_raw += r.total_raw_tokens;
                total_out += r.total_out_tokens;
            }
            lines.push("-".repeat(52));
            let total_pct = if total_raw > 0 {
                100.0 - (total_out as f64 / total_raw as f64 * 100.0)
            } else {
                0.0
            };
            lines.push(format!(
                "{:<12} {:>6} {:>10} {:>10} {:>7.1}%",
                "TOTAL",
                rows.iter().map(|r| r.invocations).sum::<usize>(),
                total_raw,
                total_out,
                total_pct
            ));

            // Expand rate from handle_telemetry
            let expand_rate = store.get_overall_expand_rate().unwrap_or(0.0);
            lines.push(format!("\nExpand rate: {:.1}%", expand_rate));

            // Top 5 re-read files from session_reads
            let top_rereads = store
                .top_re_read_files(session_id.as_deref(), 5)
                .unwrap_or_default();
            if !top_rereads.is_empty() {
                lines.push("\nTop re-read files:".to_string());
                for (target, count) in &top_rereads {
                    lines.push(format!("  {} ({} reads)", target, count));
                }
            }

            let report = lines.join("\n");
            if cli.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "rows": rows.iter().map(|r| serde_json::json!({
                            "cmd": r.cmd,
                            "invocations": r.invocations,
                            "raw_tokens": r.total_raw_tokens,
                            "out_tokens": r.total_out_tokens,
                        })).collect::<Vec<_>>(),
                        "expand_rate": expand_rate,
                        "top_rereads": top_rereads.iter().map(|(t, c)| serde_json::json!({ "target": t, "count": c })).collect::<Vec<_>>(),
                        "report": report
                    })
                );
            } else {
                println!("{report}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Api { name, lang, budget } => {
            let budget = scout_core::resolve_budget(budget, "api", &config, 1500);
            let opts = scout_read::api::ApiLookupOptions {
                lang: lang.as_deref(),
                budget,
            };
            let res = scout_read::api::lookup_api(&root, &name, &opts)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("{}", res.render(budget));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Dupes { budget } => {
            let budget = scout_core::resolve_budget(budget, "dupes", &config, 1500);
            let rep = scout_code::find_duplicates(&root)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!("{}", rep.render(budget));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Unused { budget } => {
            let budget = scout_core::resolve_budget(budget, "unused", &config, 1500);
            let store = Store::open(&root)?;
            let rep = scout_code::find_unused_symbols(&root, &store)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!("{}", rep.render(budget));
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Tx(args) => {
            let text = run_tx(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Heal(args) => {
            let text = run_heal(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Trace(args) => {
            let text = run_trace(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Bisect(args) => {
            let text = run_bisect(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::TestGen(args) => {
            let text = run_test_gen(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::FuzzSmoke(args) => {
            let text = run_fuzz_smoke(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Morph(cmd) => {
            let text = run_morph(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Mimic(args) => {
            let text = run_mimic(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::MockGen(args) => {
            let text = run_mock_gen(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Quality(cmd) => {
            let text = run_quality(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Hotspot(args) => {
            let text = run_hotspot(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::DbEnv(cmd) => {
            let text = run_db_env(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Vision(cmd) => {
            let text = run_vision(&root, &cmd)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Http(args) => {
            let text = execute_http(&args, &root)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Regex(RegexCmd::Test(args)) => {
            let text = execute_regex_test(&args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Archive(ArchiveCmd::List { path, budget }) => {
            let text = execute_archive_list(&path, budget)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Archive(ArchiveCmd::Read { path, inner_file, budget }) => {
            let text = execute_archive_read(&path, &inner_file, budget)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AuditLicenses(args) => {
            let text = execute_audit_licenses(&root, &args)?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
    }
}

impl ExecArgs {
    fn options(&self, cwd: PathBuf, excerpt_budget: usize) -> ExecOptions {
        ExecOptions {
            cwd,
            timeout: Duration::from_secs(self.timeout),
            use_cache: !self.no_cache,
            allow_unsafe: self.allow_unsafe,
            excerpt_budget,
        }
    }
}

/// Mirror the command's status so `scout run cargo test && …` behaves; 124 on timeout like `timeout(1)`.
fn exit_code_of(r: &RunReport) -> ExitCode {
    match (r.timed_out, r.exit_code) {
        (true, _) => ExitCode::from(124),
        (false, Some(code)) => ExitCode::from(code.clamp(0, 255) as u8),
        (false, None) => ExitCode::from(137),
    }
}

fn read_input(file: Option<PathBuf>) -> Result<String> {
    match file {
        Some(path) if path.as_os_str() != "-" => {
            std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
        }
        _ => {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s)?;
            Ok(s)
        }
    }
}

fn ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

fn run_repl(
    root: &Path,
    default_budget: usize,
    session: Option<String>,
    format: OutputFormat,
) -> Result<()> {
    let mut rl = DefaultEditor::new()?;
    let session_id = session
        .or_else(|| std::env::var("SCOUT_SESSION").ok())
        .unwrap_or_else(|| format!("repl-{}", std::process::id()));
    let mut budget = default_budget;
    let mut json_mode = false;

    eprintln!("Scout REPL (session: {})", session_id);
    eprintln!("Type subcommands ('search <q>', 'map'), free-text tasks, or ':quit'");
    eprintln!("Commands: :budget <N>, :json, :expand <target>, :help, :quit\n");

    loop {
        let readline = rl.readline("scout> ");
        match readline {
            Ok(line) => {
                let line_str = line.trim();
                if line_str.is_empty() {
                    continue;
                }
                let _ = rl.add_history_entry(line_str);

                if line_str == ":quit"
                    || line_str == ":exit"
                    || line_str == "quit"
                    || line_str == "exit"
                {
                    break;
                }
                if line_str == ":help" {
                    println!("Special commands:");
                    println!(
                        "  :budget <N>   - Set default token budget (current: {})",
                        budget
                    );
                    println!(
                        "  :json         - Toggle JSON output (current: {})",
                        json_mode
                    );
                    println!("  :expand <tgt> - Expand handle or file/symbol");
                    println!("  :quit         - Exit REPL");
                    println!(
                        "Any other input is executed as a subcommand or routed as a task brief."
                    );
                    continue;
                }
                if line_str == ":json" {
                    json_mode = !json_mode;
                    println!("JSON output: {}", json_mode);
                    continue;
                }
                if let Some(rest) = line_str.strip_prefix(":budget ") {
                    if let Ok(b) = rest.trim().parse::<usize>() {
                        budget = b;
                        println!("Budget set to {}", budget);
                    } else {
                        println!("Invalid budget number");
                    }
                    continue;
                }
                if let Some(rest) = line_str.strip_prefix(":expand ") {
                    let store = Store::open(root).ok();
                    if let Some(ref s) = store {
                        match scout_code::expand_target(root, s, rest.trim(), None, None) {
                            Ok(exp) => println!("{}", exp.text),
                            Err(e) => println!("Error expanding: {}", e),
                        }
                    }
                    continue;
                }

                let brief_result = if let Some(q) = line_str.strip_prefix("search ") {
                    scout_recipes::run_recipe_or_route(
                        root,
                        &format!("search for {}", q.trim()),
                        Some("find"),
                        budget,
                        false,
                    )
                } else if line_str == "map" || line_str.starts_with("map ") {
                    scout_recipes::run_recipe_or_route(
                        root,
                        "code map and architecture",
                        Some("explore"),
                        budget,
                        false,
                    )
                } else {
                    scout_recipes::run_recipe_or_route(root, line_str, None, budget, false)
                };

                match brief_result {
                    Ok(mut brief) => {
                        if let Ok(store) = Store::open(root) {
                            if let Ok(Some(prev_json)) = store.get_session_brief(&session_id) {
                                if let Ok(prev_snap) =
                                    serde_json::from_str::<BriefSnapshot>(&prev_json)
                                {
                                    apply_delta(&mut brief, &prev_snap);
                                }
                            }
                            let snap = BriefSnapshot::from_brief(&brief);
                            if let Ok(snap_json) = serde_json::to_string(&snap) {
                                let _ = store.set_session_brief(&session_id, &snap_json);
                            }
                        }

                        if json_mode {
                            println!("{}", json_out(&brief).unwrap_or_default());
                        } else {
                            print!("{}", render_brief(&brief, format));
                        }
                    }
                    Err(e) => {
                        println!("Error: {}", e);
                    }
                }
            }
            Err(ReadlineError::Interrupted) | Err(ReadlineError::Eof) => {
                break;
            }
            Err(err) => {
                println!("Error: {:?}", err);
                break;
            }
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
pub struct EvalTasksFile {
    pub task: Vec<EvalTask>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct EvalTask {
    pub id: String,
    pub query: String,
    #[serde(default)]
    pub recipe: Option<String>,
    #[serde(default)]
    pub expected_recipe: Option<String>,
    #[serde(default)]
    pub naive_files: Vec<String>,
    #[serde(default)]
    pub naive_commands: Vec<String>,
    #[serde(default)]
    pub naive_tokens: usize,
    pub expected_facts: Vec<String>,
}

#[derive(serde::Serialize)]
struct EvalResult {
    id: String,
    recipe: String,
    expected_recipe: Option<String>,
    route_matched: bool,
    naive_tokens: usize,
    brief_tokens: usize,
    reduction_pct: f64,
    facts_met: bool,
    missing_facts: Vec<String>,
}

fn run_eval(
    root: &Path,
    tasks: Vec<EvalTask>,
    default_budget: usize,
    json_mode: bool,
    format: OutputFormat,
) -> Result<()> {
    let mut results = Vec::new();
    let mut total_reduction = Vec::new();
    let mut facts_met_count = 0;
    let mut routing_correct_count = 0;

    let all_recipes = scout_recipes::load_all_recipes(root);

    for t in &tasks {
        // Compute naive baseline by counting real tokens in naive_files and naive_commands
        let mut naive_tokens = 0;
        for file in &t.naive_files {
            let p = root.join(file);
            let content = std::fs::read_to_string(&p).map_err(|e| {
                anyhow!(
                    "eval error: naive file '{}' cannot be read: {}",
                    p.display(),
                    e
                )
            })?;
            naive_tokens += scout_pack::tokens::count(&content);
        }
        for cmd in &t.naive_commands {
            let output = std::process::Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .current_dir(root)
                .output()
                .map_err(|e| anyhow!("eval error: naive command '{}' failed: {}", cmd, e))?;
            let text = String::from_utf8_lossy(&output.stdout);
            naive_tokens += scout_pack::tokens::count(&text);
        }
        if naive_tokens == 0 && t.naive_tokens > 0 {
            naive_tokens = t.naive_tokens;
        }
        if naive_tokens < 500 {
            anyhow::bail!(
                "eval error: naive baseline for task '{}' is too small ({} < 500 tokens)",
                t.id,
                naive_tokens
            );
        }

        // Run with forced recipe if explicitly specified, otherwise exercise intent routing
        let (selected_recipe, brief) = if let Some(ref forced) = t.recipe {
            let b = scout_recipes::run_recipe_or_route(
                root,
                &t.query,
                Some(forced),
                default_budget,
                false,
            )
            .unwrap_or_else(|e| {
                let section = scout_core::Section {
                    title: "Error".to_string(),
                    stable: false,
                    items: vec![scout_core::Item::new(
                        format!("Error evaluating task: {}", e),
                        1.0,
                    )],
                    handle: None,
                    elided: 0,
                };
                assemble(&t.query, vec![section], naive_tokens, default_budget, 0)
            });
            (forced.clone(), b)
        } else {
            let chosen = match scout_recipes::route_intent(&t.query, &all_recipes) {
                scout_recipes::RouteDecision::Selected { recipe, .. } => recipe.name,
                scout_recipes::RouteDecision::Ambiguous { .. } => "ambiguous".to_string(),
            };
            let b = scout_recipes::run_recipe_or_route(
                root,
                &t.query,
                if chosen == "ambiguous" {
                    None
                } else {
                    Some(&chosen)
                },
                default_budget,
                false,
            )
            .unwrap_or_else(|e| {
                let section = scout_core::Section {
                    title: "Error".to_string(),
                    stable: false,
                    items: vec![scout_core::Item::new(
                        format!("Error evaluating task: {}", e),
                        1.0,
                    )],
                    handle: None,
                    elided: 0,
                };
                assemble(&t.query, vec![section], naive_tokens, default_budget, 0)
            });
            (chosen, b)
        };

        let target_expected = t.expected_recipe.as_ref().or(t.recipe.as_ref());
        let route_matched = match target_expected {
            Some(exp) => exp == &selected_recipe,
            None => true,
        };
        if route_matched {
            routing_correct_count += 1;
        }

        let rendered = render_brief(&brief, format);
        let brief_tokens = scout_pack::tokens::count(&rendered);

        // Fact matching runs on the rendered Brief minus its title line (# Brief: <query>)
        let rendered_body = match rendered.find('\n') {
            Some(idx) => &rendered[idx + 1..],
            None => "",
        };
        let body_lower = rendered_body.to_lowercase();

        let mut missing = Vec::new();
        for f in &t.expected_facts {
            if !body_lower.contains(&f.to_lowercase()) {
                missing.push(f.clone());
            }
        }
        let facts_met = missing.is_empty();
        if facts_met {
            facts_met_count += 1;
        }

        let reduction_pct = if naive_tokens > 0 {
            ((naive_tokens.saturating_sub(brief_tokens)) as f64 / naive_tokens as f64) * 100.0
        } else {
            0.0
        };
        total_reduction.push(reduction_pct);

        results.push(EvalResult {
            id: t.id.clone(),
            recipe: selected_recipe,
            expected_recipe: t.expected_recipe.clone(),
            route_matched,
            naive_tokens,
            brief_tokens,
            reduction_pct,
            facts_met,
            missing_facts: missing,
        });
    }

    total_reduction.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_reduction = if total_reduction.is_empty() {
        0.0
    } else {
        total_reduction[total_reduction.len() / 2]
    };

    let routing_pct = if tasks.is_empty() {
        0.0
    } else {
        (routing_correct_count as f64 / tasks.len() as f64) * 100.0
    };

    if json_mode {
        println!(
            "{}",
            serde_json::json!({
                "results": results,
                "total_tasks": tasks.len(),
                "routing_correct_count": routing_correct_count,
                "routing_accuracy_pct": routing_pct,
                "facts_met_count": facts_met_count,
                "median_reduction_pct": median_reduction,
                "passed": median_reduction >= 60.0 && facts_met_count >= 13 && routing_pct >= 85.0,
            })
        );
    } else {
        println!("### Scout Token-Savings & Fact-Retention Evaluation");
        println!();
        println!("| Task ID | Recipe | Route Match | Naive Tokens | Scout Tokens | Reduction | Key Facts Present |");
        println!("|---|---|---|---|---|---|---|");
        for r in &results {
            let facts_str = if r.facts_met {
                "Yes (100%)".to_string()
            } else {
                format!("Missing: {}", r.missing_facts.join(", "))
            };
            let match_str = if r.route_matched {
                "Yes".to_string()
            } else {
                format!("No (exp: {})", r.expected_recipe.as_deref().unwrap_or("?"))
            };
            println!(
                "| {} | {} | {} | {} | {} | {:.1}% | {} |",
                r.id,
                r.recipe,
                match_str,
                r.naive_tokens,
                r.brief_tokens,
                r.reduction_pct,
                facts_str
            );
        }
        println!();
        println!(
            "- **Routing Accuracy:** {}/{} ({:.1}%)",
            routing_correct_count,
            tasks.len(),
            routing_pct
        );
        println!(
            "- **Median Token Reduction:** {:.1}% (Target: >= 60%)",
            median_reduction
        );
        println!(
            "- **Key Fact Retention:** {}/{} tasks with all key facts present (Target: >= 13/15)",
            facts_met_count,
            tasks.len()
        );
        let passed = median_reduction >= 60.0 && facts_met_count >= 13 && routing_pct >= 85.0;
        println!(
            "- **Evaluation Status:** {}",
            if passed { "PASSED" } else { "FAILED" }
        );
    }

    Ok(())
}

fn print_brief_json(brief: &scout_core::Brief, fields: &str) -> anyhow::Result<()> {
    let requested: std::collections::HashSet<&str> = fields.split(',').map(|s| s.trim()).collect();
    if requested.contains("all") || requested.is_empty() {
        println!("{}", json_out(brief)?);
    } else {
        let mut map = serde_json::Map::new();
        if requested.contains("task") {
            map.insert("task".to_string(), serde_json::to_value(&brief.task)?);
        }
        if requested.contains("sections") {
            map.insert(
                "sections".to_string(),
                serde_json::to_value(&brief.sections)?,
            );
        }
        if requested.contains("stats") {
            map.insert("stats".to_string(), serde_json::to_value(&brief.stats)?);
        }
        if requested.contains("evidence") {
            map.insert(
                "evidence".to_string(),
                serde_json::to_value(brief.evidence)?,
            );
        }
        if requested.contains("markdown") {
            map.insert(
                "markdown".to_string(),
                serde_json::to_value(&brief.markdown)?,
            );
        }
        println!("{}", json_out(&map)?);
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct DoctorCheck {
    name: String,
    ok: bool,
    message: String,
    fix: Option<String>,
}

#[derive(serde::Serialize)]
struct DoctorReport {
    ok: bool,
    checks: Vec<DoctorCheck>,
}

fn dir_size(path: &Path) -> u64 {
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

fn run_doctor(root: &Path, json: bool) -> Result<ExitCode> {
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
            fix: Some("Run scout inside a valid repository or pass --root <dir>".into()),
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
    let store_dir = scout_store::resolve_store_dir(root);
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
            fix: Some("Run 'scout index' to initialize the store".into()),
        });
    }

    // 4. Index freshness
    let db_path = store_dir.join("scout.db");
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
                        fix: Some("Run 'scout index' to index the workspace".into()),
                    });
                }
            }
        } else {
            checks.push(DoctorCheck {
                name: "index".into(),
                ok: false,
                message: "Unable to read database scout.db".into(),
                fix: Some("Run 'scout index' to re-index the workspace".into()),
            });
        }
    } else {
        checks.push(DoctorCheck {
            name: "index".into(),
            ok: false,
            message: "Missing index database (scout.db)".into(),
            fix: Some("Run 'scout index' to index the workspace".into()),
        });
    }

    // 5. Daemon status
    let is_running = if let Some(client) =
        scout_daemon::client::DaemonClient::connect(root, Duration::from_millis(50))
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
    let searxng_present = std::env::var("SCOUT_SEARXNG_URL")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let brave_present = std::env::var("SCOUT_BRAVE_API_KEY")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let web_msg = format!(
        "SCOUT_SEARXNG_URL: {}, SCOUT_BRAVE_API_KEY: {}",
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
    let grammars = scout_code::supported_languages().join(", ");
    checks.push(DoctorCheck {
        name: "supported_grammars".into(),
        ok: true,
        message: grammars,
        fix: None,
    });

    let all_ok = checks.iter().all(|c| c.ok);
    let report = DoctorReport { ok: all_ok, checks };

    if json {
        println!("{}", json_out(&report)?);
    } else {
        println!("Scout Doctor:");
        for c in &report.checks {
            if c.ok {
                println!("  [✓] {}: {}", c.name, c.message);
            } else {
                println!("  [✗] {}: {}", c.name, c.message);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_eval_expected_facts_do_not_leak_from_task_query() {
        let cwd = std::env::current_dir().unwrap();
        let root = scout_core::find_root(&cwd);
        let tasks_path = root.join("engine/eval/tasks.toml");
        assert!(
            tasks_path.exists(),
            "tasks.toml must exist at {}",
            tasks_path.display()
        );

        let content = std::fs::read_to_string(&tasks_path).unwrap();
        let tasks_file: EvalTasksFile = toml::from_str(&content).unwrap();

        let mut violations = Vec::new();
        for task in &tasks_file.task {
            let q_lower = task.query.to_lowercase();
            for fact in &task.expected_facts {
                let f_lower = fact.to_lowercase();
                if q_lower.contains(&f_lower) {
                    violations.push(format!(
                        "Task '{}': expected fact '{}' is a substring of query '{}'",
                        task.id, fact, task.query
                    ));
                }
            }
        }

        assert!(
            violations.is_empty(),
            "Found fact leakage from task query into expected facts:\n{}",
            violations.join("\n")
        );
    }
}
