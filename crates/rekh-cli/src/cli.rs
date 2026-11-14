//! Command-line definition: global flags, subcommands and shared argument groups.

use crate::*;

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

#[derive(Parser)]
#[command(
    name = "rekh",
    version,
    about = "Does the deterministic legwork and briefs the LLM with the result"
)]
pub(crate) struct Cli {
    #[command(flatten)]
    pub(crate) global: Global,
    #[command(subcommand)]
    pub(crate) cmd: Cmd,
}

#[derive(clap::Args, Clone)]
pub(crate) struct Global {
    /// Workspace root (default: nearest git root above the current directory).
    #[arg(long, global = true)]
    pub(crate) root: Option<PathBuf>,
    /// Custom .rekh store directory (or REKH_STORE env var).
    #[arg(long, global = true)]
    pub(crate) store: Option<PathBuf>,
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Comma-separated list of JSON fields to output (default: all).
    #[arg(long, global = true, default_value = "all")]
    pub(crate) json_fields: String,
    /// Output format for brief text (markdown or compact).
    #[arg(long, global = true, value_enum, default_value = "markdown")]
    pub(crate) format: OutputFormat,
    /// Indent `--json` output (default: compact, which costs fewer tokens).
    #[arg(long, global = true)]
    pub(crate) pretty: bool,
    /// Stable brief generation for prompt caching (sorts sections/items, moves volatile fields to footer).
    #[arg(long, global = true)]
    pub(crate) cache_stable: bool,
}

#[derive(Subcommand)]
pub(crate) enum Cmd {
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
        /// Session identifier for tracking turn states and runbooks (or REKH_SESSION env var).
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
        /// Session identifier for tracking turn states and runbooks (or REKH_SESSION env var).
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
        /// Session identifier for delta briefs (or REKH_SESSION env var).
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
        /// Billing-aware prefix-cache locking: reuse the session's frozen prefix and append only a
        /// delta ledger when that is cheaper (requires --session).
        #[arg(long)]
        cache_lock: bool,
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
        /// Session identifier for turn tracking and read deduplication (or REKH_SESSION env var).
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
        /// Emit the Louvain architectural cluster map over the confidence-weighted call graph.
        #[arg(long)]
        clusters: bool,
        /// With --clusters: ignore call edges whose confidence weight is below this (0.0-1.0).
        #[arg(long, default_value_t = 0.0)]
        min_confidence: f64,
    },
    /// List detected sub-projects in a multi-root workspace.
    Projects,
    /// Run as a Model Context Protocol (MCP) server over stdio.
    Mcp {
        /// MCP tool profile: core, debug, refactor, full (default: full, or REKH_MCP_PROFILE env).
        #[arg(long)]
        profile: Option<String>,
        /// Extra tools to expose beyond the profile (comma-separated).
        #[arg(long, value_delimiter = ',')]
        tools: Vec<String>,
    },
    /// Manage the background rekh daemon.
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
    /// Symbol-addressed editing with atomic write and syntax verification.
    Edit {
        /// Target symbol: "path/to/file.rs::Name", "path::Parent::Name", or "Name".
        target: String,
        /// Operation: replace, replace-body, insert-before, insert-after, delete.
        #[arg(long)]
        op: String,
        /// Content file (defaults to stdin for non-delete operations).
        #[arg(long = "content-file")]
        content_file: Option<PathBuf>,
        /// Expected handle from earlier read/outline to guard against stale edits.
        #[arg(long = "expect")]
        expect: Option<String>,
        /// Dry run: print unified diff and exit without writing.
        #[arg(long)]
        dry_run: bool,
        /// Force edit even if syntax validation unsupported for language.
        #[arg(long)]
        force: bool,
        /// Session identifier for tracking telemetry.
        #[arg(long)]
        session: Option<String>,
    },
    /// Compress session state, errors, changes, and transcripts into a concise handoff brief.
    Handoff {
        /// Session identifier (falls back to REKH_SESSION environment variable).
        #[arg(long)]
        session: Option<String>,
        /// Transcript file or '-' for stdin.
        #[arg(long)]
        transcript: Option<String>,
        /// High-level goal or task description.
        #[arg(long)]
        goal: Option<String>,
        /// Git revision to compare changes against.
        #[arg(long)]
        since: Option<String>,
        /// Token budget cap.
        #[arg(long)]
        budget: Option<usize>,
        /// Retrieve the most recently saved handoff for this session.
        #[arg(long)]
        last: bool,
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
    /// Generate man page for rekh.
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
        /// Session identifier for turn tracking and read deduplication (or REKH_SESSION env var).
        #[arg(long)]
        session: Option<String>,
    },
    /// Compact view of JSON / NDJSON / CSV / TSV / TOML / YAML: schema, jq-style query, structural diff.
    Data {
        /// File to read (default: stdin), or "diff" subcommand
        file: Option<PathBuf>,
        /// Optional second file to diff against (e.g. `rekh data <a> --diff-with <b>`)
        #[arg(long)]
        diff_with: Option<PathBuf>,
        /// Extra positional arguments (e.g. for `rekh data diff <a> <b>`)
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
        /// Session identifier for read deduplication (or REKH_SESSION env var).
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
    /// Show token-savings statistics across rekh commands (raw vs compressed output).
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
    /// Animated GIF / WebP tooling: keyframes and filmstrip contact sheets.
    #[command(subcommand)]
    Gif(GifCmd),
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
    /// Differential AST mutation testing on the uncommitted diff, run against impacted tests.
    Mutate {
        /// Mutate only lines changed in the uncommitted diff (the only supported mode).
        #[arg(long)]
        diff: bool,
        /// Maximum number of mutants to evaluate.
        #[arg(long, default_value_t = 10)]
        max_mutants: usize,
        /// Base test command to narrow to impacted tests (default: detected for the project).
        #[arg(long)]
        test_cmd: Option<String>,
        /// Token budget for the report.
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Hybrid Ochiai spectrum + backward-slice fault localization for a failing test.
    Localize {
        /// Failing test name (filter passed to the project's test runner).
        #[arg(long)]
        test: String,
        /// Additional test to compare against, expected to pass (repeatable).
        #[arg(long = "also-test", value_name = "TEST")]
        also_tests: Vec<String>,
        /// Function to instrument as `path/to/file.ext::function` (repeatable; default: auto).
        #[arg(long = "target", value_name = "FILE::FN")]
        targets: Vec<String>,
        /// Base test command (default: detected for the project).
        #[arg(long)]
        test_cmd: Option<String>,
        /// Token budget for the report.
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Pre-finish anti-cheat gate: deleted assertions, suppressions, stubs, skips, stale tests.
    AuditWork {
        /// Also fail on the advisory hardcoded-expected-value heuristic.
        #[arg(long)]
        strict: bool,
        /// Token budget for the report.
        #[arg(long)]
        budget: Option<usize>,
    },
    /// Signatures and docs of a locked third-party dependency, read from local caches only.
    DepInspect {
        /// `<package>` or `<package>::<Symbol>`.
        spec: String,
        /// Ecosystem: cargo, npm, python or nuget (default: first lockfile that has the package).
        #[arg(long)]
        ecosystem: Option<String>,
        /// Token budget for the report.
        #[arg(long)]
        budget: Option<usize>,
    },
}

#[derive(Subcommand)]
pub(crate) enum GraphAction {
    /// Detect strongly connected components and circular dependency cycles.
    Scc,
    /// Report circular dependency cycles and suggested topological order.
    Cycles,
}

#[derive(Subcommand)]
pub(crate) enum PatchAction {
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
pub(crate) enum RecipeAction {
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
pub(crate) enum WebAction {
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
pub(crate) enum MemoryAction {
    /// Consolidate old episodic memories into semantic ones and prune dead memories.
    Consolidate,
}

#[derive(Subcommand)]
pub(crate) enum DaemonAction {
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
pub(crate) struct ExecArgs {
    /// Seconds before the command's process group is killed.
    #[arg(long, default_value_t = 600)]
    pub(crate) timeout: u64,
    /// Always run, even if an identical workspace state has a cached result.
    #[arg(long)]
    pub(crate) no_cache: bool,
    /// Skip the destructive-command guard.
    #[arg(long)]
    pub(crate) allow_unsafe: bool,
}

impl ExecArgs {
    pub(crate) fn options(&self, cwd: PathBuf, excerpt_budget: usize) -> ExecOptions {
        ExecOptions {
            cwd,
            timeout: Duration::from_secs(self.timeout),
            use_cache: !self.no_cache,
            allow_unsafe: self.allow_unsafe,
            excerpt_budget,
        }
    }
}
