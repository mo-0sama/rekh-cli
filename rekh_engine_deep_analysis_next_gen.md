# Scout Engine: Master AI Agent Implementation Specification & Deep Architecture Blueprint

> **INSTRUCTIONS FOR THE IMPLEMENTING AI AGENT:**
> This document is the authoritative, end-to-end engineering specification for upgrading the **Scout Engine** (`engine/crates/*`) from a passive reconnaissance tool into an **Active Deterministic Execution, Code-Healing, Runtime-Tracing, Verification, and Vision-Optimizing Co-Processor**.
>
> **Core Engineering Invariants (MUST FOLLOW):**
>
> 1. **100% Deterministic & Zero-LLM:** Never introduce external LLM API calls inside any `scout-*` crate. Every feature must execute locally in native Rust.
>
> 2. **Strict Token Budget Enforcement:** Every CLI command and MCP tool output must pass through `scout-pack` using the `o200k` tokenizer and respect `--budget <N>`.
>
> 3. **Reverse Byte-Offset Editing:** Whenever applying multiple AST or text edits to a file, sort edits by `start_byte` **descending** (bottom-to-top) and verify non-overlapping spans so earlier edits never invalidate later byte offsets.
>
> 4. **RAII Crash-Safe Rollbacks:** Any feature that temporarily modifies source files (`rekh heal`, `rekh trace`, `rekh tx`, `rekh bisect`, `rekh fuzz-smoke`) **must** use an RAII guard implementing `Drop` (backed by in-memory byte snapshots or `.rekh/snapshots/`) so original files are restored byte-for-byte on panic, timeout, or error.
>
> 5. **Latency Budgets:** Cold CLI commands must complete in $< 50\text{ ms}$ (excluding child compiler/test subprocesses); warm daemon calls in $< 15\text{ ms}$.

## Table of Contents

 1. [Workspace Crate Map & Dependency Additions](#1-workspace-crate-map--dependency-additions)
 2. [Database Schema Migrations (`scout-store`)](#2-database-schema-migrations-scout-store)
 3. [Phase 1: `rekh heal` — Closed-Loop Deterministic Auto-Healer](#3-phase-1-scout-heal--closed-loop-deterministic-auto-healer)
 4. [Phase 2: `rekh tx` — Transactional Patch-Heal-Test-Trace Pipeline](#4-phase-2-scout-tx--transactional-patch-heal-test-trace-pipeline)
 5. [Phase 3: `rekh trace` — Ephemeral AST Instrumentation & Runtime Tracer](#5-phase-3-scout-trace--ephemeral-ast-instrumentation--runtime-tracer)
 6. [Phase 4: `rekh morph` & `rekh mimic` — Semantic Codemods & Pattern Cloning](#6-phase-4-scout-morph--scout-mimic--semantic-codemods--pattern-cloning)
 7. [Phase 5: Deep Static Intelligence (`Type-Shape Closure`, `Contracts`, `Elastic Folding`, `CELF Knapsack`)](#7-phase-5-deep-static-intelligence-type-shape-closure-contracts-elastic-folding-celf-knapsack)
 8. [Phase 6: Cross-Boundary, Database, Env & Evolutionary Git (`bridge`, `db`, `env`, `hotspot`)](#8-phase-6-cross-boundary-database-env--evolutionary-git-bridge-db-env-hotspot)
 9. [Phase 7: `scout-vision` — GIF/WebP Frame Intelligence & LLM Vision Optimizer](#9-phase-7-scout-vision--gifwebp-frame-intelligence--llm-vision-optimizer)
10. [Phase 8: Standalone Zero-Script Utilities (`http`, `regex`, `archive`, `audit`)](#10-phase-8-standalone-zero-script-utilities-http-regex-archive-audit)
11. [Phase 9: Advanced Autonomous Verification, Regression Isolation & Zero-Boilerplate Synthesis](#11-phase-9-advanced-autonomous-verification-regression-isolation--zero-boilerplate-synthesis)
12. [Phase 10: CLI Subcommands (`scout-cli`) & MCP Server Tools (`scout-mcp`)](#12-phase-10-cli-subcommands-scout-cli--mcp-server-tools-scout-mcp)
13. [Agent Execution Checklist & Verification Suite](#13-agent-execution-checklist--verification-suite)

---

## 1. Workspace Crate Map & Dependency Additions

### 1.1 Existing vs. New Crates in `engine/Cargo.toml`

Add **one new crate** (`scout-vision`) to the workspace and extend the existing 16 crates with targeted modules:

```toml
# engine/Cargo.toml
[workspace]
members = [
    "crates/scout-core",
    "crates/scout-pack",
    "crates/scout-store",
    "crates/scout-shell",
    "crates/scout-code",
    "crates/scout-index",
    "crates/scout-search",
    "crates/scout-read",
    "crates/scout-data",
    "crates/scout-recipes",
    "crates/scout-brief",
    "crates/scout-memory",
    "crates/scout-web",
    "crates/scout-vision",   # NEW: GIF/WebP keyframe extraction, filmstrip, tile-fit, visual diff
    "crates/scout-daemon",
    "crates/scout-mcp",
    "crates/scout-cli",
]
```

### 1.2 Target File Map for New Modules

| Crate | New / Updated Module Path | Responsibility |
| :--- | :--- | :--- |
| `scout-core` | `src/tx.rs`, `src/contracts.rs` | Shared domain types for transactions, healing reports, runtime traces, and symbolic contracts. |
| `scout-store` | `src/migrations.rs`, `src/snapshot.rs` | SQLite tables for runbooks, co-change coupling, anti-thrashing state hashes, and atomic file snapshots. |
| `scout-pack` | `src/celf.rs`, `src/redactor.rs` | Submodular Cost-Effective Lazy Forward (CELF) Knapsack packer and Aho-Corasick secret redactor. |
| `scout-code` | `src/type_closure.rs` | Depth-bounded ($d \le 2$) BFS type-skeleton extractor for function signatures. |
| `scout-code` | `src/contracts.rs` | AST precondition (`@guards`), panic (`@panics`), and side-effect (`@effects`) synthesizer. |
| `scout-code` | `src/folding.rs` | Ancestral AST Spine elastic code folder (never slices dangling braces). |
| `scout-code` | `src/morph.rs` | Cross-workspace signature propagation (`add-param`, `rm-param`) and live-variable `extract-fn`. |
| `scout-code` | `src/mimic.rs`, `src/mock_gen.rs` | Case-preserving AST pattern cloner and zero-token trait/interface fake/spy generator. |
| `scout-code` | `src/test_gen.rs` | Branch-boundary value extractor and table-driven unit test / golden-snapshot generator. |
| `scout-code` | `src/perf_check.rs`, `src/semver.rs`, `src/dead.rs` | Static $O(N^2)$ loop anti-pattern detector, async-blocking linter, SemVer breaking-change guard, and dead-code reaper. |
| `scout-code` | `src/trace_instrument.rs` | Tree-sitter ephemeral AST probe injector for Rust, C#, TypeScript/JavaScript, Python, and Go (every probe is one `__rekh_trace(..)` helper call). |
| `scout-code` | `src/bridge.rs` | Polyglot Backend route $\leftrightarrow$ Frontend API consumer graph linker and DTO drift detector. |
| `scout-shell` | `src/heal/{mod,ingest,imports,typos}.rs` | Diagnostic ingestion (cargo JSON, ESLint JSON, SARIF `fixes[].artifactChanges`, `dotnet build`, `go build`), `scout-index` auto-importer (leader needs >= 2x runner-up inbound refs), and Damerau-Levenshtein member repair. |
| `scout-shell` | `src/tx.rs` | Transactional executor (`Validate -> Patch -> Format -> Heal -> Impact Test -> Trace`). |
| `scout-shell` | `src/trace_runner.rs`, `src/fuzz_smoke.rs` | Isolated test runner collecting `$TMPDIR/rekh-trace-*.jsonl` via `REKH_TRACE_FILE` (probes self-cap at `REKH_TRACE_CAP`, default 250) and deterministic 128-input adversarial smoke fuzzer. |
| `scout-shell` | `src/bisect.rs` | Call-graph-filtered commit bisection + intra-commit AST hunk isolation engine. |
| `scout-index` | `src/temporal.rs` | The single git co-change miner (`mine_git_history`); also feeds `scout-data::hotspot::mine_cochange_edges`. |
| `scout-data` | `src/hotspot.rs`, `src/orm_schema.rs` | Churn $\times$ Complexity radar, co-change alerts over `git_cochange_edges`; Prisma / Diesel / EF snapshot schema extraction. |
| `scout-data` | `src/db.rs`, `src/env.rs` | SQL migration materializer, ORM $N+1$ detector, and `.env` vs AST `env::var` drift auditor. |
| `scout-brief` | `src/circuit_breaker.rs`, `src/cache_align.rs` | Anti-thrashing state-loop detector and immutable prefix / dynamic suffix prompt cache layout. |
| `scout-daemon` | `src/speculative.rs` | Background shadow compiler/indexer pre-warming diagnostics and heal candidates on file save. |
| `scout-vision` | `src/lib.rs`, `src/gif.rs`, `src/tile.rs`, `src/diff.rs` | Perceptual dHash/SSIM keyframes, contact sheet filmstrips, provider tile-snapping, and pixel diffs. |
| `scout-cli` | `src/commands/*.rs` | CLI subcommand wiring for all new capabilities. |

---

## 2. Database Schema Migrations (`scout-store`)

Update `engine/crates/scout-store/src/lib.rs` (or `migrations.rs`) to execute the following idempotent SQLite schema additions on startup:

```sql
-- 1. Anti-Thrashing Session State History
CREATE TABLE IF NOT EXISTS session_turn_states (
    session_id TEXT NOT NULL,
    turn_seq INTEGER NOT NULL,
    git_diff_hash TEXT NOT NULL,
    error_signature_hash TEXT NOT NULL,
    top_error_code TEXT,
    error_count INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, turn_seq)
);

-- 2. Auto-Harvested Fix Runbooks (Error Signature -> Verified AST Diff Pattern)
CREATE TABLE IF NOT EXISTS fix_runbooks (
    id TEXT PRIMARY KEY,
    language TEXT NOT NULL,
    error_code TEXT NOT NULL,
    error_pattern_template TEXT NOT NULL, -- Drain-normalized error template
    fix_description TEXT NOT NULL,
    minimal_ast_diff TEXT NOT NULL,
    success_count INTEGER NOT NULL DEFAULT 1,
    last_verified_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_runbooks_error ON fix_runbooks(language, error_code);

-- 3. Evolutionary Git Co-Change Coupling Matrix
CREATE TABLE IF NOT EXISTS git_cochange_edges (
    file_a TEXT NOT NULL,
    file_b TEXT NOT NULL,
    co_commits INTEGER NOT NULL,
    commits_a INTEGER NOT NULL,
    commits_b INTEGER NOT NULL,
    confidence_a_to_b REAL NOT NULL,
    lift REAL NOT NULL,
    last_commit_sha TEXT NOT NULL,
    PRIMARY KEY (file_a, file_b)
);
CREATE INDEX IF NOT EXISTS idx_cochange_file_a ON git_cochange_edges(file_a);

-- 4. Polyglot Cross-Boundary API Routes & DTO Contracts
CREATE TABLE IF NOT EXISTS polyglot_bridges (
    route_pattern TEXT NOT NULL,
    http_method TEXT NOT NULL,
    backend_file TEXT NOT NULL,
    backend_line INTEGER NOT NULL,
    backend_dto_symbol TEXT,
    frontend_file TEXT NOT NULL,
    frontend_line INTEGER NOT NULL,
    frontend_type_symbol TEXT,
    PRIMARY KEY (route_pattern, http_method, backend_file, frontend_file)
);
```

---

## 3. Phase 1: `rekh heal` — Closed-Loop Deterministic Auto-Healer

### 3.1 Objective

Automatically resolve $60\%+$ of mechanical compiler and linter errors (missing imports, machine-applicable compiler suggestions, unused warnings, simple `.clone()`/`.into()` conversions, and $d \le 2$ member name typos) in $< 500\text{ ms}$ with **zero LLM tokens**.

### 3.2 Core Data Structures (`engine/crates/scout-shell/src/heal.rs`)

```rust
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum HealStrategy {
    /// Compiler emitted an exact machine-applicable span replacement (e.g. rustc, eslint, roslyn)
    CompilerMachineApplicable,
    /// Symbol was unresolved; resolved deterministically via scout-index public exports
    AutoImportInjection { symbol: String, import_stmt: String },
    /// Field or method typo within Damerau-Levenshtein distance <= 2 on known receiver type
    ScopedMemberTypo { wrong_name: String, fixed_name: String, distance: u8 },
    /// Code formatter normalization (rustfmt, dotnet format, prettier)
    FormatterPass,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpanEdit {
    pub file: PathBuf,
    pub start_byte: usize,
    pub end_byte: usize,
    pub replacement: String,
    pub strategy: HealStrategy,
    pub diagnostic_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealReport {
    pub initial_error_count: usize,
    pub final_error_count: usize,
    pub applied_edits: Vec<SpanEdit>,
    pub rolled_back: bool,
    pub elapsed_ms: u64,
    pub remaining_diagnostics: Vec<scout_core::Diagnostic>,
}
```

### 3.3 Step-by-Step Algorithm for `rekh heal`

#### Step 1: Snapshot Active Workspace Files

Before running any heal pass, create an `AtomicWorkspaceSnapshot` in memory (`HashMap<PathBuf, Vec<u8>>`) for all dirty or targeted files.

#### Step 2: Execute Compiler in Structured Machine Mode

Detect project type via `scout-recipes` and invoke the fast check command with structured output flags:

* **Rust:** `cargo check --message-format=json --all-targets`
* **.NET:** `dotnet build --no-restore /p:ErrorLog=.rekh/tmp/build.sarif,version=2.1`
* **TypeScript:** `npx tsc --noEmit --pretty false`
* **ESLint:** `npx eslint --format json`
* **Go:** `go build ./...`

#### Step 3: Harvest Candidate Fixes (3 Deterministic Channels)

1. **Channel A — Machine-Applicable Compiler Suggestions:**
   * In `cargo check` JSON, parse messages where `message.spans[].children[].spans[]` has `"suggestion_applicability": "MachineApplicable"`.
   * Convert line/column or byte offsets (`byte_start`, `byte_end`) and `suggested_replacement` directly into a `SpanEdit` with `HealStrategy::CompilerMachineApplicable`.
   * In `.sarif` (Roslyn/.NET), extract `result.fixes[].artifactChanges[].replacements[]`.

2. **Channel B — Deterministic Missing Import Resolver:**
   * Match unresolved identifier error codes:
     * Rust: `E0412` (cannot find type), `E0425` (cannot find value), `E0433` (failed to resolve: use of undeclared type/crate).
     * C#: `CS0246` (type or namespace name could not be found), `CS0103` (name does not exist in current context).
     * TypeScript: `TS2304` (Cannot find name `'X'`).
     * Python: `NameError` / `F821` (undefined name `'X'`).
   * Extract the missing identifier `X` using regex capture groups on the diagnostic message.
   * Query `scout-index` Symbol Table: `index.find_exported_symbol(X, current_language)`.
   * **Disambiguation Rule:**
     * If `candidates.len() == 1`, select it immediately.
     * If `candidates.len() > 1`, filter to candidates within the same workspace/package root. If still $> 1$, pick the candidate with the highest **Personalized PageRank** score only if $\text{Score}(\text{top}) \ge 2.0 \times \text{Score}(\text{second})$. Otherwise, skip auto-import (do not guess ambiguously).
   * **AST Import Insertion Point:**
     * Parse the target file with Tree-sitter.
     * Find the end of the last existing import node (`use_declaration` in Rust, `using_directive` in C#, `import_statement` in TS/Python). If none exists, insert after the module header/package declaration or at byte `0`.
     * Synthesize the language-native import statement (e.g., `use crate::path::to::X;\n`, `using Namespace.Path;\n`, `import { X } from './path';\n`).

3. **Channel C — Scoped Damerau-Levenshtein Member Typo Repair:**
   * Match member-not-found error codes:
     * Rust: `E0599` (no method named `foo` found for struct `Bar`), `E0609` (no field `foo` on type `Bar`).
     * C#: `CS1061` (`'Bar'` does not contain a definition for `'foo'`).
     * TypeScript: `TS2339` or `TS2551` (Property `'foo'` does not exist on type `'Bar'`).
   * Look up the type definition `Bar` in `scout-index` and extract all public field names and method names $M = \{m_1, m_2, \dots, m_k\}$.
   * Compute restricted Damerau-Levenshtein edit distance $d(\text{foo}, m_i)$ (supporting adjacent character transpositions like `exectue` $\rightarrow$ `execute`, `usre_id` $\rightarrow$ `user_id`, or case mismatches like `UserId` $\leftrightarrow$ `user_id`).
   * If a **unique** member $m^* \in M$ satisfies:
     $$d(\text{foo}, m^*) \le \min\left(2, \left\lfloor \frac{\text{len}(\text{foo})}{3} \right\rfloor\right)$$
     emit a `SpanEdit` replacing the identifier span of `foo` with $m^*$.

#### Step 4: Reverse-Offset Non-Overlapping Edit Application

```rust
pub fn apply_edits_to_buffer(source: &mut Vec<u8>, mut edits: Vec<SpanEdit>) -> Vec<SpanEdit> {
    // 1. Sort descending by start_byte, then end_byte
    edits.sort_by(|a, b| b.start_byte.cmp(&a.start_byte).then(b.end_byte.cmp(&a.end_byte)));
    
    let mut applied = Vec::new();
    let mut last_start = usize::MAX;

    for edit in edits {
        // 2. Skip overlapping spans to guarantee valid UTF-8 and AST integrity
        if edit.end_byte <= last_start && edit.end_byte <= source.len() && edit.start_byte <= edit.end_byte {
            source.splice(edit.start_byte..edit.end_byte, edit.replacement.as_bytes().iter().cloned());
            last_start = edit.start_byte;
            applied.push(edit);
        }
    }
    applied
}
```

#### Step 5: Monotonic Verification Loop (Max 2 Iterations)

1. Write modified buffers to disk and re-run the fast check command.
2. Let $E_{\text{initial}}$ be the initial error count and $E_{\text{after}}$ be the new error count.
3. **Commit Condition:** If $E_{\text{after}} < E_{\text{initial}}$ and no new syntax errors were introduced, commit the changes and run a second pass (in case resolving an import exposed a trivial machine-applicable fix).
4. **Rollback Condition:** If $E_{\text{after}} \ge E_{\text{initial}}$, restore all files from `AtomicWorkspaceSnapshot` immediately and set `rolled_back = true`.

---

## 4. Phase 2: `rekh tx` — Transactional Patch-Heal-Test-Trace Pipeline

### 4.1 Objective

Collapse 5–6 sequential LLM tool round-trips (`patch` $\rightarrow$ `format` $\rightarrow$ `build` $\rightarrow$ `heal` $\rightarrow$ `impacted tests` $\rightarrow$ `trace failure`) into **one atomic deterministic call**.

### 4.2 State Machine & Data Structures (`engine/crates/scout-shell/src/tx.rs`)

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxRequest {
    /// Optional semantic codemods to execute before patching
    pub morph_ops: Vec<String>,
    /// Unified diff or file-span replacements to apply
    pub patches: Vec<PatchSpec>,
    /// Whether to run formatter after applying patches
    pub auto_format: bool,
    /// Whether to run `rekh heal` if compilation fails
    pub auto_heal: bool,
    /// Whether to execute impacted unit tests automatically
    pub run_impacted_tests: bool,
    /// Whether to run `rekh trace` automatically if an impacted unit test fails
    pub auto_trace_on_test_failure: bool,
    /// Token budget for the returned TxReceipt brief
    pub budget: usize,
    /// Optional session ID for delta tracking and circuit-breaker recording
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TxOutcome {
    /// All patches applied, build clean, all impacted tests passed
    Success,
    /// Syntax validation failed before touching build; changes rolled back
    RejectedInvalidSyntax { file: PathBuf, line: usize, message: String },
    /// Build failed even after `rekh heal`; returns remaining errors + backward slices + type shapes
    BuildFailedAfterHeal { healed_count: usize, remaining_errors: usize },
    /// Build succeeded, but 1+ impacted unit tests failed; includes runtime trace from `rekh trace`
    TestsFailedWithTrace { failed_tests: Vec<String>, trace_attached: bool },
}
```

### 4.3 Execution Pipeline (6 Stages)

1. **Stage 1: Snapshot & Morph/Patch Application**
   * Capture original bytes of all target files in an RAII `WorkspaceRollbackGuard`.
   * Execute any `morph_ops` via `scout_code::morph`.
   * Apply `patches` via `scout_code::patch`.
2. **Stage 2: Tree-Sitter Syntax & Scope-Diff Guard**
   * Parse each modified file with Tree-sitter.
   * Verify `tree.root_node().has_error() == false` (or that the count of `ERROR` / `MISSING` nodes did not increase compared to the pre-patch AST).
   * Verify brace/indentation scope balance. If invalid, drop the guard (rolling back files) and return `TxOutcome::RejectedInvalidSyntax` in $< 10\text{ ms}$.
3. **Stage 3: Deterministic Auto-Formatting**
   * Run language formatter on modified files only (`rustfmt <files>`, `dotnet format --include <files>`, `prettier --write <files>`, `gofmt -w <files>`).
4. **Stage 4: Incremental Typecheck + `rekh heal`**
   * Run incremental check. If errors $> 0$ and `auto_heal == true`, run `scout_shell::heal::run_heal_loop()`.
   * If errors still $> 0$:
     * For the top 3 remaining errors, invoke `scout_code::slice::backward_slice(file, line)` and `scout_code::type_closure::extract_types_in_scope(file, line, depth=2)`.
     * Pack into the Brief and return `TxOutcome::BuildFailedAfterHeal`.
5. **Stage 5: Impacted Test Minimization (`rekh test --impact`)**
   * Map modified byte spans to enclosing AST symbols $\{s_1, \dots, s_m\}$.
   * Traverse `scout-index` call graph upstream ($d \le 4$) to find all test functions (`#[test]`, `[Fact]`, `[Theory]`, `it(`, `test_`) reachable from $\{s_1, \dots, s_m\}$.
   * Execute only those test filters (`cargo test <filter>`, `dotnet test --filter <filter>`, `pytest -k <filter>`).
   * If all pass $\rightarrow$ disarm rollback guard, record any `BuildFailed -> Success` transition in `fix_runbooks`, and return a **50-token `TxOutcome::Success` receipt**.
6. **Stage 6: Automatic Ephemeral Runtime Tracing on Failure**
   * If test $T$ fails and `auto_trace_on_test_failure == true`, identify the modified target function $F$ called by $T$ and invoke `scout_shell::trace_runner::trace_failing_test(T, F)`.
   * Attach the compact Runtime Value Timeline to the Brief and return `TxOutcome::TestsFailedWithTrace`.

---

## 5. Phase 3: `rekh trace` — Ephemeral AST Instrumentation & Runtime Tracer

### 5.1 Objective

Eliminate the need for LLMs to edit files with `println!` / `Console.WriteLine` / `console.log` when debugging failing unit tests.

### 5.2 Crash-Safe RAII Instrumentation Guard (`engine/crates/scout-code/src/trace_instrument.rs`)

```rust
pub struct EphemeralInstrumentationGuard {
    backups: Vec<(PathBuf, Vec<u8>)>,
    trace_output_path: PathBuf,
}

impl EphemeralInstrumentationGuard {
    pub fn new(files: &[PathBuf], trace_output_path: PathBuf) -> std::io::Result<Self> {
        let mut backups = Vec::with_capacity(files.len());
        for path in files {
            backups.push((path.clone(), std::fs::read(path)?));
        }
        Ok(Self { backups, trace_output_path })
    }
}

impl Drop for EphemeralInstrumentationGuard {
    fn drop(&mut self) {
        // Guaranteed byte-for-byte restoration even on unwind/panic/timeout
        for (path, original_bytes) in &self.backups {
            let _ = std::fs::write(path, original_bytes);
        }
        let _ = std::fs::remove_file(&self.trace_output_path);
    }
}
```

### 5.3 AST Probe Injection Rules by Language

Given a target function AST node `fn_node`:

1. **Probe Transport Format:**
   Inject a small static inline helper at the bottom of the file (`__scout_emit_trace(line: u32, event: &str, vars: &str)`) that appends a single JSONL line to the file path specified in `std::env::var("REKH_TRACE_FILE")`, guarded by an atomic counter `REKH_TRACE_COUNT <= 250` so infinite loops can never flood disk or memory.
2. **4 AST Injection Points (Applied Bottom-to-Top):**
   * **Function Entry:** First statement inside function body block. Logs parameter names and debug values (`format!("{:?}", param)` in Rust, `System.Text.Json.JsonSerializer.Serialize(param)` in C#, `JSON.stringify(param)` in TS, `repr(param)` in Python).
   * **Assignments & Variable Mutations:** Immediately after `let_declaration`, `assignment_expression`, or `compound_assignment_expr`. Logs the LHS variable name and new value.
   * **Branch Conditions:** First statement inside `consequence` and `alternative` blocks of `if_expression` / `match_arm`. Logs `[Line L] Branch -> taken`.
   * **Loop Headers:** First statement inside `for_expression` / `while_expression` body. Increments a local loop counter `__scout_iter_L` and only emits trace lines when `__scout_iter_L < 5 || (__scout_iter_L % 50 == 0)`.

### 5.4 Runtime Value Anomaly Detector (`engine/crates/scout-shell/src/trace_runner.rs`)

When reading back `/tmp/scout-trace-<uuid>.jsonl`, compress the events into a Markdown table and flag deterministic anomalies with `⚠️ ANOMALY`:

* **Sudden Zeroing:** A numeric accumulator variable was non-zero in iteration $k$ and becomes `0` or `0.0` in iteration $k+1$.
* **NaN / Infinity / Null Transition:** A variable transitions to `NaN`, `inf`, `null`, `None`, or `Err(...)`.
* **Loop Starvation or Saturation:** A loop executes `0` times when the input collection had $> 0$ elements, or hits the max iteration cap ($\ge 250$).

---

## 6. Phase 4: `rekh morph` & `rekh mimic` — Semantic Codemods & Pattern Cloning

### 6.1 Cross-Workspace Signature Propagation (`engine/crates/scout-code/src/morph.rs`)

#### Subcommand 1: `rekh morph add-param`

```bash
rekh morph add-param \
  --symbol "RouterService::route_request" \
  --decl "timeout_ms: u64" \
  --call-arg "5000" \
  --pos last
```

**Algorithm:**

1. Locate the definition of `RouterService::route_request` (and any matching trait/interface method declaration `IRouterService::route_request`) in `scout-index`.
2. Parse the file with Tree-sitter, locate the `parameters` node of the function/method declaration, and insert `, timeout_ms: u64` (or `timeout_ms: u64` if the parameter list was empty, respecting trailing commas and `self`/`&self` receivers).
3. Query `scout-index` (and optional LSP `textDocument/references` if `--features lsp` is active) for all call sites of `route_request`.
4. For each call site (`call_expression` / `invocation_expression`), locate the `arguments` AST node and insert `, 5000` at the matching positional index.
5. Apply all edits using reverse byte-offset sorting and verify syntax via Tree-sitter.

#### Subcommand 2: `rekh morph extract-fn` (Live-Variable Automated Extraction)

```bash
rekh morph extract-fn src/pack.rs:120-165 --name compute_submodular_gain
```

**Algorithm:**

1. Parse `src/pack.rs` and let $B$ be the byte range `[start_byte..end_byte]` corresponding to lines `120..=165`, enclosed within parent function $P$.
2. Collect identifier references inside $P$ into five sets:
   * $\text{Defs}_{\text{before}}$: Variables declared in $P$ with `start_byte < B.start`.
   * $\text{Reads}_{B}$: Variables read inside $B$.
   * $\text{Defs}_{B}$: Variables declared inside $B$.
   * $\text{Mutated}_{B}$: Variables assigned/mutated inside $B$ (`x = ...`, `x += ...`, `&mut x`).
   * $\text{Reads}_{\text{after}}$: Variables read in $P$ with `start_byte > B.end`.
3. **Compute Extracted Function Inputs (Parameters):**
   $$\text{Params} = (\text{Reads}_{B} \cup \text{Mutated}_{B}) \cap \text{Defs}_{\text{before}}$$
   For each $v \in \text{Params}$, look up its type annotation (or inferred type from declaration in $\text{Defs}_{\text{before}}$). If $v \in \text{Mutated}_{B}$ and $v \in \text{Reads}_{\text{after}}$, pass by `&mut T` (or include in return tuple); otherwise pass by `&T` or value.
4. **Compute Extracted Function Outputs (Return Values):**
   $$\text{Returns} = (\text{Defs}_{B} \cup \text{Mutated}_{B}) \cap \text{Reads}_{\text{after}}$$
5. **Detect Control-Flow Effects:**
   * If $B$ contains an `await_expression` $\rightarrow$ mark extracted function `async` and call site `.await`.
   * If $B$ contains a `try_expression` (`?`) $\rightarrow$ wrap return type in `Result<Ret, E>` and append `?` to the call site.
6. Replace $B$ with the call expression `let (ret1, ...) = compute_submodular_gain(arg1, ...)?;` and insert the new function definition immediately after parent function $P$.

### 6.2 Exemplar-Driven Pattern Cloner (`engine/crates/scout-code/src/mimic.rs`)

```bash
rekh mimic --from Order --to Invoice --scope src/
```

**Algorithm:**

1. **Exemplar Discovery:** Find all files under `--scope` whose filename or primary exported type contains `Order` (e.g., `OrderController.cs`, `OrderService.cs`, `OrderRepository.cs`).
2. **Multi-Case Identifier Morphism Table:**
   Build a deterministic replacement table for the source/target pair (`Order` $\rightarrow$ `Invoice`):
   * `PascalCase`: `Order` $\rightarrow$ `Invoice`, `Orders` $\rightarrow$ `Invoices`
   * `camelCase`: `order` $\rightarrow$ `invoice`, `orders` $\rightarrow$ `invoices`
   * `snake_case`: `order` $\rightarrow$ `invoice`, `orders` $\rightarrow$ `invoices`
   * `SCREAMING_SNAKE_CASE`: `ORDER` $\rightarrow$ `INVOICE`, `ORDERS` $\rightarrow$ `INVOICES`
   * `kebab-case` (for route strings): `order` $\rightarrow$ `invoice`, `orders` $\rightarrow$ `invoices`
3. **Structural AST Cloning & Body Hollowing:**
   * Keep all imports, attributes/decorators (`#[derive(...)]`, `[ApiController]`, `[Route("api/invoices")]`), struct/class fields, constructor dependency injection wiring, and public method signatures intact.
   * For non-constructor method bodies longer than 5 lines that contain domain-specific logic, replace the block interior with a language-native stub (`todo!("REKH_MIMIC_FILL: implement Invoice logic")` or `throw new NotImplementedException("REKH_MIMIC_FILL");`) and store the original exemplar body in `scout-store` as an expand handle `[exemplar: h:...]`.
4. **Output:** Write the new `*Invoice*` files and emit a 150-token summary listing the exact `REKH_MIMIC_FILL` locations for the LLM to complete.

---

## 7. Phase 5: Deep Static Intelligence (`Type-Shape Closure`, `Contracts`, `Elastic Folding`, `CELF Knapsack`)

### 7.1 Automated Type-Shape Closure (`engine/crates/scout-code/src/type_closure.rs`)

Whenever `rekh brief`, `rekh search`, or `rekh slice` includes a function/method $F$, automatically extract the skeletons of its referenced types so the LLM never hallucinates field names or enum variants.

```rust
pub fn compute_type_shape_closure(
    index: &SymbolIndex,
    seed_functions: &[SymbolId],
    max_depth: usize, // default: 2
    token_cap: usize, // default: 25% of total brief budget
) -> Vec<TypeSkeleton>
```

**Algorithm:**

1. Extract all `type_identifier` and `generic_type` nodes from the parameter list and return type of each $f \in \text{seed\_functions}$.
2. Filter out language primitives (`u8..u128`, `i8..i128`, `f32`, `f64`, `bool`, `str`, `String`, `Vec`, `Option`, `Result`, `HashMap`, `int`, `string`, `Task`, `IEnumerable`, `Promise`, `number`, `boolean`, `any`, `void`).
3. Run a breadth-first search (BFS) up to `max_depth = 2` in `scout-index`:
   * Depth 1: Types directly in the signature of $F$ (e.g., `DispatchRequest`, `TaskReceipt`).
   * Depth 2: Custom types referenced inside the fields of Depth 1 structs/enums (e.g., `PriorityLevel`, `RetryPolicy`).
4. Render each resolved type as a **Body-Stripped Skeleton** (keep struct fields + types, enum variants + payloads, interface method signatures; strip all `impl` method bodies and doc comments $> 1$ line).

### 7.2 Symbolic Contract & Invariant Synthesis (`engine/crates/scout-code/src/contracts.rs`)

For any function folded into a handle `[h:...]`, synthesize a 1-line deterministic contract comment by walking its AST:

* **`@guards`**: Find any `if_expression` in the first 5 statements of the function body whose consequence block terminates with `return Err(...)`, `panic!(...)`, `throw new ...`, or `return None`. Extract the inverted condition text (e.g., `if budget == 0 { return Err(...) }` $\rightarrow$ `@guards: budget != 0`).
* **`@panics`**: Scan the function AST for `.unwrap()`, `.expect(...)`, `panic!(...)`, `unreachable!(...)`, `todo!(...)`, or array indexing `arr[i]` outside bounds checks.
* **`@effects`**: Classify into `{pure, mutates_self, fs_io, net_io, db_io, spawns_process, locks}` by matching receiver/call identifiers against a static effect table (`std::fs`, `tokio::fs`, `File::`, `reqwest`, `HttpClient`, `rusqlite`, `sqlx`, `Command::new`, `.lock()`).

### 7.3 Ancestral AST Spine Elastic Code Folding (`engine/crates/scout-code/src/folding.rs`)

Replace naive $\pm N$ line window slicing with AST-guided folding:

1. Given target line $L$ in file $F$, find the smallest AST statement node $N_0$ spanning line $L$.
2. Walk parent pointers $N_0 \rightarrow N_1 \rightarrow \dots \rightarrow N_{\text{root}}$ to collect the **Ancestral Spine**.
3. When rendering the enclosing function/class:
   * Always emit the signature and opening/closing tokens (`{`, `}`) of every node on the Ancestral Spine.
   * Always emit $N_0$ and its immediate $\pm 3$ sibling statements verbatim.
   * For any non-ancestor sibling block (`if`, `match_arm`, `for`, helper method) whose token count exceeds $25$ tokens, store its text in `scout-store` and replace its body with `{ /* ... [elided 18 lines: h:a1b2c3d4] */ }`.

### 7.4 Submodular CELF Knapsack Packer (`engine/crates/scout-pack/src/celf.rs`)

Replace independent greedy knapsack with **Cost-Effective Lazy Forward (CELF)** optimization over a coverage-diversity objective:

#### Mathematical Objective

Given candidate items $U = \{1, \dots, n\}$ where each item $i$ has base priority $p_i > 0$, token cost $c_i \in \mathbb{N}^+$, 64-bit SimHash $h_i$, and covered AST symbol set $A_i$:

$$F(S) = \sum_{i \in S} p_i - \lambda_{\text{sim}} \sum_{\substack{i, j \in S \\ i < j}} \text{Sim}_{\text{hamming}}(h_i, h_j) \cdot \min(p_i, p_j) - \lambda_{\text{sym}} \sum_{\substack{i, j \in S \\ i < j}} \frac{\vert A_i \cap A_j \vert}{\max(1, \vert A_i \cup A_j \vert)} \cdot \min(p_i, p_j)$$

The marginal gain of adding candidate $u \notin S$ to current packed set $S$ is:

$$\Delta(u \mid S) = \max\left(0.0, \; p_u - \sum_{s \in S} \left[ \lambda_{\text{sim}} \text{Sim}_{\text{hamming}}(h_u, h_s) + \lambda_{\text{sym}} \text{Jaccard}(A_u, A_s) \right] \cdot \min(p_u, p_s) \right)$$

Notice that as $S$ grows, $\Delta(u \mid S)$ is **monotonically non-increasing** ($\Delta(u \mid S_1) \ge \Delta(u \mid S_2)$ for $S_1 \subseteq S_2$). This submodular property allows CELF to skip recomputing $\Delta$ for $95\%$ of candidates!

#### Complete Rust Implementation Skeleton (`celf.rs`)

```rust
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

#[derive(Clone, Debug)]
pub struct PackCandidate {
    pub id: usize,
    pub base_priority: f64,
    pub token_cost: usize,
    pub simhash: u64,
    pub symbols: HashSet<u32>,
    pub is_mandatory: bool, // e.g., primary compiler error diagnostic
}

#[derive(Clone, Debug)]
struct CelfHeapEntry {
    candidate_idx: usize,
    density: f64,      // marginal_gain / (token_cost as f64).powf(0.85)
    marginal_gain: f64,
    eval_step: usize,  // size of `selected` when `marginal_gain` was last computed
}

impl PartialEq for CelfHeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.density.to_bits() == other.density.to_bits() && self.candidate_idx == other.candidate_idx
    }
}
impl Eq for CelfHeapEntry {}

impl PartialOrd for CelfHeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for CelfHeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.density
            .partial_cmp(&other.density)
            .unwrap_or(Ordering::Equal)
            .then_with(|| other.candidate_idx.cmp(&self.candidate_idx))
    }
}

pub fn pack_submodular_celf(
    candidates: &[PackCandidate],
    budget: usize,
    lambda_sim: f64, // default: 0.45
    lambda_sym: f64, // default: 0.35
) -> Vec<usize> {
    let mut selected: Vec<usize> = Vec::new();
    let mut used_tokens = 0usize;
    let mut heap = BinaryHeap::with_capacity(candidates.len());

    // 1. Pack mandatory items first (e.g., top build error) if they fit
    for (idx, c) in candidates.iter().enumerate() {
        if c.is_mandatory && used_tokens + c.token_cost <= budget {
            selected.push(idx);
            used_tokens += c.token_cost;
        } else if c.token_cost > 0 && c.token_cost <= budget {
            let density = c.base_priority / (c.token_cost as f64).powf(0.85);
            heap.push(CelfHeapEntry {
                candidate_idx: idx,
                density,
                marginal_gain: c.base_priority,
                eval_step: 0,
            });
        }
    }

    // 2. CELF Lazy Forward Selection Loop
    while let Some(mut top) = heap.pop() {
        let cand = &candidates[top.candidate_idx];
        if used_tokens + cand.token_cost > budget {
            continue;
        }

        // If `top` is already up-to-date with current `selected.len()`, it is guaranteed optimal!
        if top.eval_step == selected.len() {
            selected.push(top.candidate_idx);
            used_tokens += cand.token_cost;
            continue;
        }

        // Recompute marginal gain against newly added elements in `selected`
        let mut penalty = 0.0;
        for &sel_idx in &selected {
            let sel = &candidates[sel_idx];
            let hamming_dist = (cand.simhash ^ sel.simhash).count_ones();
            let sim_score = if hamming_dist <= NEAR_DUP_HAMMING {
                1.0 - (hamming_dist as f64 / (NEAR_DUP_HAMMING + 1) as f64)
            } else {
                0.0
            };

            let sym_overlap = if !cand.symbols.is_empty() && !sel.symbols.is_empty() {
                let inter = cand.symbols.intersection(&sel.symbols).count() as f64;
                let union = (cand.symbols.len() + sel.symbols.len()) as f64 - inter;
                inter / union.max(1.0)
            } else {
                0.0
            };

            let min_p = cand.base_priority.min(sel.base_priority);
            penalty += (lambda_sim * sim_score + lambda_sym * sym_overlap) * min_p;
        }

        let new_gain = (cand.base_priority - penalty).max(0.0);
        if new_gain <= 1e-6 {
            continue;
        }

        top.marginal_gain = new_gain;
        top.density = new_gain / (cand.token_cost as f64).powf(0.85);
        top.eval_step = selected.len();

        // Fast-path: if `top.density` is still >= the next best item in the heap, select immediately
        if heap.peek().map_or(true, |next| top.density >= next.density) {
            selected.push(top.candidate_idx);
            used_tokens += cand.token_cost;
        } else {
            heap.push(top);
        }
    }

    selected
}
```

---

## 8. Phase 6: Cross-Boundary, Database, Env & Evolutionary Git (`bridge`, `db`, `env`, `hotspot`)

### 8.1 Polyglot Full-Stack Contract Bridge (`engine/crates/scout-code/src/bridge.rs`)

1. **Backend Route Extractor:**
   Scan Rust (`axum`, `actix-web`), C# (`[HttpGet]`, `[HttpPost]`, `[Route]`, `MapGet`), Python (`@app.get`, `@router.post`), and Go (`mux.HandleFunc`, `r.GET`) files to extract `(http_method, normalized_path_pattern, backend_file, line, request_dto_type, response_dto_type)`.
   * Normalize path parameters: `/api/orders/{id}` and `/api/orders/:id` and `` `/api/orders/${orderId}` `` all normalize to canonical `/api/orders/{param}`.
2. **Frontend Consumer Extractor:**
   Scan TypeScript/JavaScript files for `fetch(...)`, `axios.get<T>(...)`, `useQuery(...)`, or generated API client calls matching the canonical route `/api/orders/{param}`.
3. **DTO Field Structural Diff:**
   Compare the fields of `backend_dto_type` (e.g., C# `OrderDto` with `[JsonPropertyName]` or camelCase conversion) against the fields of TypeScript `interface OrderDto`. Emit a deterministic warning whenever a field is added, removed, or changes nullability on one side without the other.

### 8.2 Zero-Token Database & Migration Introspector (`engine/crates/scout-data/src/db_schema.rs`)

* **Command:** `scout db schema [--budget 400]` and `scout db audit`
* **How It Works:**
  1. Scans workspace for Prisma (`schema.prisma`), Diesel (`schema.rs`), Entity Framework (`*ModelSnapshot.cs` or `.sql` migrations), or raw SQL migration folders (`migrations/*.sql`).
  2. Replays `CREATE TABLE`, `ALTER TABLE ADD/DROP COLUMN`, and `CREATE INDEX` statements in chronological order into an in-memory schema graph.
  3. **Static ORM & SQL Audit (`scout db audit`):**
     * Flags any foreign key column `*_id` that lacks a corresponding index in the schema graph (`⚠️ Unindexed Foreign Key: orders.customer_id`).
     * Scans ASTs for ORM query calls (`.FirstOrDefaultAsync`, `.find()`, `.query()`, `SELECT `) nested directly inside `for` / `while` / `.map()` loops (`⚠️ N+1 Query Pattern detected at OrderService.cs:88`).

### 8.3 Environment Variable & Config Drift Auditor (`engine/crates/scout-data/src/env_audit.rs`)

* **Command:** `scout env check`
* **How It Works:**
  1. Queries Tree-sitter across the workspace for all environment and configuration reads:
     * Rust: `std::env::var("KEY")`, `env!("KEY")`
     * C#: `Environment.GetEnvironmentVariable("KEY")`, `configuration["Section:Key"]`, `configuration.GetValue<T>("Key")`
     * Node/TS: `process.env.KEY`, `import.meta.env.VITE_KEY`
     * Python: `os.environ["KEY"]`, `os.getenv("KEY")`
     * Go: `os.Getenv("KEY")`
  2. Determines whether each read has a fallback default (e.g., `.unwrap_or(...)`, `?? "default"`, `os.getenv("KEY", "default")`) or is **strictly required** (`.unwrap()`, `.expect()`, `os.environ["KEY"]`).
  3. Parses `.env`, `.env.local`, `.env.example`, `docker-compose.yml`, and `appsettings.json` (extracting **keys only**, never logging secret values) and reports any strictly required key missing from local configuration.

### 8.4 Evolutionary Git Co-Change & Hotspot Radar (`engine/crates/scout-data/src/hotspot.rs`, miner in `scout-index/src/temporal.rs`)

* **Command:** `rekh hotspot [--limit 10]`
* **Hotspot Formula:**
  $$\text{Hotspot}(f) = \text{CognitiveComplexity}_{\text{AST}}(f) \times \log_2\left(1 + \text{Commits}_{180\text{d}}(f)\right)$$
  where $\text{CognitiveComplexity}_{\text{AST}}(f)$ increments by $+1 + \text{nesting\_depth}$ for every `if`, `match`, `for`, `while`, `catch`, and boolean operator chain.
* **Temporal Coupling Miner:**
  Walks the last $500$ non-merge commits (ignoring commits that touch $> 30$ files such as mass formatting commits). Populates `git_cochange_edges` in `.rekh/scout.db`. Whenever a user or agent edits file $A$, `rekh brief` and `rekh changes` query `git_cochange_edges` for any file $B$ with $\text{Confidence}(A \implies B) \ge 0.70$ and $\text{Lift}(A, B) \ge 3.0$ that has **not** yet been modified in the current working tree, alerting:
  `💡 Hidden Co-Change Coupling: Editing src/protocol.rs historically requires updating tests/fixtures/handshake.json (86% co-change across 14 commits).`

### 8.5 Anti-Thrashing State-Loop Circuit Breaker (`engine/crates/scout-brief/src/circuit_breaker.rs`)

1. At every turn in `--session <id>`, compute:
   * `git_diff_hash`: xxh3-64 hash of `git diff HEAD` (non-cryptographic: only equality matters; the circuit breaker and heal use xxh3, the speculative cache keys use BLAKE3).
   * `error_signature_hash`: Hash of sorted `(file, diagnostic_code)` pairs.
2. Insert into `session_turn_states`.
3. **Trigger Conditions:**
   * **State Oscillation:** Current `(git_diff_hash, error_signature_hash)` equals any historical turn $t' < t - 1$ in the same session.
   * **Error Stagnation:** `top_error_code` is non-empty and identical across $3$ consecutive turns ($t, t-1, t-2$).
4. **Automatic Circuit-Breaker Action:**
   * Prepend a high-priority `## ⚠️ CIRCUIT BREAKER: Agent Loop Detected` section to the Brief.
   * Query `fix_runbooks` for any historical resolution of `top_error_code`.
   * Automatically boost the token budget share of **Type-Shape Closure** and **Backward Program Slicing** by $+50\%$ so the LLM sees the missing upstream context that caused the loop.

---

## 9. Phase 7: `scout-vision` — GIF/WebP Frame Intelligence & LLM Vision Optimizer

### 9.1 Create New Crate: `engine/crates/scout-vision/Cargo.toml`

```toml
[package]
name = "scout-vision"
version = "0.1.0"
edition = "2021"

[dependencies]
scout-core = { path = "../scout-core" }
image = { version = "0.25", default-features = false, features = ["png", "jpeg", "gif", "webp"] }
imageproc = "0.25"
ab_glyph = "0.2"
anyhow = "1.0"
serde = { version = "1.0", features = ["derive"] }
```

### 9.2 Perceptual Keyframe Extraction (`engine/crates/scout-vision/src/gif.rs`)

#### Algorithm 1: 64-Bit Difference Hash (`dHash`) + Sub-sampled L1 Delta

```rust
use image::{DynamicImage, GenericImageView, GrayImage, imageops::FilterType};

/// Computes a fast 64-bit perceptual difference hash (dHash) by resizing to 9x8 grayscale
/// and comparing adjacent horizontal pixels.
pub fn compute_dhash(img: &DynamicImage) -> u64 {
    let small: GrayImage = img.resize_exact(9, 8, FilterType::Triangle).to_luma8();
    let mut hash = 0u64;
    let mut bit = 0;
    for y in 0..8 {
        for x in 0..8 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            if left > right {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

/// Computes normalized pixel change ratio [0.0, 1.0] and motion bounding box on a 128x128 thumbnail
pub fn compute_frame_delta(prev: &DynamicImage, curr: &DynamicImage) -> (f32, Option<(u32, u32, u32, u32)>) {
    let (w, h) = curr.dimensions();
    let p_gray = prev.resize_exact(128, 128, FilterType::Nearest).to_luma8();
    let c_gray = curr.resize_exact(128, 128, FilterType::Nearest).to_luma8();

    let mut changed_pixels = 0u32;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (128u32, 128u32, 0u32, 0u32);

    for y in 0..128 {
        for x in 0..128 {
            let diff = (p_gray.get_pixel(x, y)[0] as i16 - c_gray.get_pixel(x, y)[0] as i16).unsigned_abs();
            if diff > 18 {
                changed_pixels += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    let ratio = changed_pixels as f32 / (128.0 * 128.0);
    let bbox = if changed_pixels > 0 {
        Some((
            (min_x * w) / 128,
            (min_y * h) / 128,
            ((max_x + 1) * w) / 128,
            ((max_y + 1) * h) / 128,
        ))
    } else {
        None
    };
    (ratio, bbox)
}
```

#### Keyframe Selection Policy

1. Decode frames $F_0, F_1, \dots, F_{N-1}$ with cumulative timestamps $t_k$ (in ms).
2. Always keep $F_0$ (initial state) and $F_{N-1}$ (final state).
3. For intermediate frame $F_k$, keep it if:
   $$\text{Hamming}(dHash(F_k), dHash(F_{\text{last\_kept}})) \ge 4 \quad \text{OR} \quad \text{DeltaRatio}(F_{\text{last\_kept}}, F_k) \ge \tau_{\text{diff}}$$
   (where default $\tau_{\text{diff}} = 0.02$, so even a small modal or toast popup spanning $2\%$ of the screen triggers a keyframe!).
4. If total kept keyframes exceed `--max-frames M` (default $6$), rank intermediate keyframes by $\text{DeltaRatio}$ descending and keep the top $M - 2$ transition peaks in chronological order.

### 9.3 Filmstrip Contact Sheet Collage (`rekh gif filmstrip`)

* Stitches the $K$ extracted keyframes into a single grid image (`cols = min(K, 4)`, `rows = ceil(K / cols)`).
* Draws a $2\text{px}$ high-contrast border around each frame, highlights the motion bounding box from `compute_frame_delta` in bright cyan/magenta, and renders a dark pill badge in the top-left corner of each tile showing `#1 (0.0s)`, `#2 (1.4s)`, etc.
* Passes the stitched image through `tile_fit` so the entire animation timeline fits inside **1 single LLM vision call ($\sim 400$ tokens)**.

### 9.4 Multimodal Provider Tile-Grid Snapping (`engine/crates/scout-vision/src/tile.rs`)

Eliminates the **"513px Trap"** (where a $513 \times 513$ image spans $4$ tiles instead of $1$, tripling token cost):

```rust
#[derive(Debug, Clone, Copy)]
pub enum VisionProvider {
    OpenAi,    // 512x512 tiles (max short side 768px, max long side 2048px)
    Anthropic, // Optimal max dimension <= 1568px, tokens = (w * h) / 750
    Gemini,    // 768x768 tiles (258 tokens per tile)
}

pub struct TileFitReport {
    pub original_dims: (u32, u32),
    pub fitted_dims: (u32, u32),
    pub estimated_tokens_before: usize,
    pub estimated_tokens_after: usize,
}

pub fn snap_to_provider_grid(
    img: &DynamicImage,
    provider: VisionProvider,
    max_tiles: u32, // default: 2
) -> (DynamicImage, TileFitReport) {
    let (w, h) = img.dimensions();
    let tile_size = match provider {
        VisionProvider::OpenAi => 512u32,
        VisionProvider::Gemini => 768u32,
        VisionProvider::Anthropic => 512u32,
    };

    let est_before = estimate_vision_tokens(w, h, provider);

    // If image slightly exceeds a tile boundary (e.g. 513..=620px for a 512px tile),
    // snap down to exact tile multiple while preserving aspect ratio.
    let target_max_dim = tile_size * max_tiles;
    let scale = (target_max_dim as f64 / w.max(h) as f64).min(1.0);
    let mut new_w = ((w as f64 * scale).round() as u32).max(1);
    let mut new_h = ((h as f64 * scale).round() as u32).max(1);

    // Snap any dimension within 18% above a tile multiple down to the exact tile boundary
    let rem_w = new_w % tile_size;
    if new_w > tile_size && rem_w > 0 && (rem_w as f32 / tile_size as f32) < 0.18 {
        let snap_scale = (new_w - rem_w) as f64 / new_w as f64;
        new_w -= rem_w;
        new_h = ((new_h as f64 * snap_scale).round() as u32).max(1);
    }
    let rem_h = new_h % tile_size;
    if new_h > tile_size && rem_h > 0 && (rem_h as f32 / tile_size as f32) < 0.18 {
        let snap_scale = (new_h - rem_h) as f64 / new_h as f64;
        new_h -= rem_h;
        new_w = ((new_w as f64 * snap_scale).round() as u32).max(1);
    }

    let fitted = if (new_w, new_h) != (w, h) {
        img.resize_exact(new_w, new_h, FilterType::Lanczos3)
    } else {
        img.clone()
    };

    let est_after = estimate_vision_tokens(new_w, new_h, provider);
    (fitted, TileFitReport {
        original_dims: (w, h),
        fitted_dims: (new_w, new_h),
        estimated_tokens_before: est_before,
        estimated_tokens_after: est_after,
    })
}

pub fn estimate_vision_tokens(w: u32, h: u32, provider: VisionProvider) -> usize {
    match provider {
        VisionProvider::OpenAi => {
            let tiles_x = (w + 511) / 512;
            let tiles_y = (h + 511) / 512;
            85 + (tiles_x * tiles_y * 170) as usize
        }
        VisionProvider::Anthropic => ((w as usize * h as usize) / 750).max(85),
        VisionProvider::Gemini => {
            let tiles_x = (w + 767) / 768;
            let tiles_y = (h + 767) / 768;
            (tiles_x * tiles_y * 258) as usize
        }
    }
}
```

### 9.5 Visual Regression Diff & Auto-Crop (`engine/crates/scout-vision/src/diff.rs`)

* **Command:** `scout image diff <expected.png> <actual.png> -o <diff.png> [--crop-delta]`
* **Algorithm:**
  1. Compare pixels $(x, y)$ between `expected` and `actual`.
  2. If $\vert R_1 - R_2 \vert + \vert G_1 - G_2 \vert + \vert B_1 - B_2 \vert > 30$:
     * Color the output pixel bright magenta `RGB(255, 0, 128)`.
     * Expand the mismatch bounding box $(x_{\min}, y_{\min}, x_{\max}, y_{\max})$.
  3. Otherwise, dim unchanged background pixels by $60\%$ (`pixel * 0.4`) so the visual diff pops immediately.
  4. If `--crop-delta` is enabled (default), crop the output image to $(x_{\min} - 32, y_{\min} - 32, x_{\max} + 32, y_{\max} + 32)$, cutting a 4K screenshot down to a $200 \times 200$ diff patch ($150$ tokens).

---

## 10. Phase 8: Standalone Zero-Script Utilities (`http`, `regex`, `archive`, `audit`)

Implement these four subcommands in `scout-cli` (backed by lightweight modules in `scout-web`, `scout-core`, and `scout-data`) so agents never waste turns writing temporary Python or Node scripts:

1. **`rekh http <METHOD> <URL> [--json <BODY>] [--header <K:V>] [--budget 800]`**
   * Executes request via `reqwest` with a $15\text{s}$ timeout.
   * Redacts sensitive headers (`Authorization`, `Cookie`, `X-Api-Key`) via `scout-pack`.
   * If the response is JSON/CSV and exceeds `--budget`, stores the raw body in `scout-store` (`[h:...]`), emits the `scout-data --shape` schema + top 3 sample records, and prints HTTP status + latency.

2. **`rekh regex test <PATTERN> --input <STR>... [--check-redos]`**
   * Parses `<PATTERN>` using `regex_syntax::Parser`.
   * Statically walks the regex HIR to detect nested unbounded repetitions (`(a+)+`, `(.*)*`, `(a|aa)+`) that cause catastrophic backtracking in PCRE/JS engines, emitting a deterministic ReDoS warning.
   * Tests all `--input` strings and prints named/numbered capture group spans in a compact table.

3. **`rekh archive list <PATH> [--budget 500]` & `rekh archive read <PATH> <INNER_FILE> [--budget 800]`**
   * Streams `.zip`, `.whl`, `.jar`, `.nupkg` (via `zip::ZipArchive`) and `.tar.gz` / `.tgz` (via `flate2` + `tar::Archive`) without extracting files to the workspace disk.
   * Pipes `<INNER_FILE>` directly through `rekh read` / `rekh pack`.

4. **`scout audit licenses [--deny GPL-3.0,AGPL-3.0]`**
   * Parses `Cargo.lock`, `package-lock.json`, `pnpm-lock.yaml`, and `*.csproj` / `packages.lock.json` to flag denied or copyleft SPDX license identifiers in $< 15\text{ ms}$.

---

## 11. Phase 9: Advanced Autonomous Verification, Regression Isolation & Zero-Boilerplate Synthesis

This phase introduces **8 additional zero-LLM engines** that eliminate the most expensive remaining multi-turn agent loops: regression hunting, test authoring, edge-case panic discovery, algorithmic bottleneck detection, mock writing, SemVer checking, dead-code cleanup, and build wait time.

```mermaid
flowchart TD
    subgraph Autonomous_Verification["Phase 9: Zero-LLM Verification & Synthesis Engines"]
        B1["rekh bisect\n(Call-Graph Commit Filter + Intra-Commit AST Hunk Isolation)"]
        B2["rekh test-gen\n(AST Branch Boundary Extractor + Golden Snapshot Synthesis)"]
        B3["rekh fuzz-smoke\n(128-Vector Adversarial UTF-8 / Boundary Panic Runner)"]
        B4["scout perf-check\n(Static O(N^2) Loop & Async-Blocking AST Detector)"]
        B5["rekh mock-gen\n(Zero-Token Trait/Interface Spy & In-Memory Fake Synthesizer)"]
        B6["scout semver & scout dead\n(Public API Wire-Break Guard & Zombie Symbol Reaper)"]
        B7["scout-daemon Speculative Shadow Runner\n(Pre-warms Check + Heal + Impacted Tests on File Save)"]
    end
```

### 11.1 `rekh bisect` — Call-Graph-Filtered Commit & Intra-Commit AST Hunk Bisector (`engine/crates/scout-shell/src/bisect.rs`)

* **The Agent Bottleneck:** When a test breaks, an LLM wastes 8–15 turns running `git log`, reading diffs, and guessing which commit or change caused the failure. Even standard `git bisect` is slow because it tests commits that didn't touch relevant code, and if the culprit commit touched 15 files, the LLM still doesn't know *which hunk* broke the test.
* **Two-Stage Deterministic Algorithm:**
  1. **Stage A — Call-Graph-Filtered Commit Bisection:**
     * Given `--test <TEST_NAME>` and `--good <REV>` (defaults to last green tag or `HEAD~30`), query `scout-index` for the transitive forward call-graph closure $C(\text{TEST\_NAME})$ (all files/symbols reachable from the test).
     * Filter `git rev-list <GOOD>..HEAD` to **only** commits that modified at least one file in $C(\text{TEST\_NAME})$. This typically shrinks $100$ commits down to $4\text{--}8$ relevant commits before running a single compiler check!
     * Run binary search ($O(\log_2 K)$ steps) over those filtered commits to identify the exact breaking commit $c^*$.
  2. **Stage B — Intra-Commit AST Hunk Isolation:**
     * Parse `git diff <c^*~1> <c^*>` into $H$ independent, AST-aligned function/block hunks $\{h_1, h_2, \dots, h_H\}$.
     * If $H > 1$, use `WorkspaceRollbackGuard` to test subsets of $\{h_1, \dots, h_H\}$ at $c^*$ (keeping hunks that are syntactically coupled together in the same function).
     * Pinpoints the **exact single AST hunk $h^*$** (file, function, and line span) responsible for the regression!
* **CLI Command:**
  ```bash
  rekh bisect --test "test_token_refresh" --good main~25 --budget 400
  ```

### 11.2 `rekh test-gen` — Branch-Boundary Value Extractor & Golden-Snapshot Test Synthesizer (`engine/crates/scout-code/src/test_gen.rs`)

* **The Agent Bottleneck:** LLMs spend 1,000–2,500 output tokens writing repetitive unit test boilerplate (`#[cfg(test)]`, mock setup, table-driven test cases) and routinely miss off-by-one boundary conditions.
* **How It Works:**
  1. **AST Branch-Boundary Literal Mining:**
     Walks the target function's Tree-sitter AST for all `binary_expression` and `match_arm` nodes comparing a parameter or local variable against a literal $K$:
     * If AST contains `x > K` or `x >= K` or `x < K` or `x == K`: automatically emit boundary triple $\{K - 1, K, K + 1\}$ into the parameter's test vector.
     * Combine with type-intrinsic edge cases:
       * Signed integers: `[0, 1, -1, MIN, MAX]`
       * Unsigned integers / lengths: `[0, 1, MAX]`
       * Strings: `["", " ", "ascii_123", "مرحبا_123", "🦀\0\n"]`
       * Slices / Collections: `[[], [single], [duplicate, duplicate]]`
  2. **Exemplar Test-Harness Cloning:**
     Locates the nearest existing `#[test]` / `[Fact]` / `test_` in the same file or module to clone the exact assertion macro and fixture setup style.
  3. **Golden Snapshot Capture (`--capture-golden`):**
     When `--capture-golden` is passed (e.g., before refactoring a legacy function), Scout injects the parameterized test with a probe, runs the test runner once via `EphemeralInstrumentationGuard`, captures the actual return values for all boundary inputs, and writes the completed `assert_eq!(func(input), actual_golden_value);` table directly into the test module!
* **CLI Command:**
  ```bash
  rekh test-gen "src/pack.rs::pack_submodular_celf" --capture-golden
  ```

### 11.3 `rekh fuzz-smoke` — Sub-2-Second Deterministic Adversarial Edge-Case Smoke Runner (`engine/crates/scout-shell/src/fuzz_smoke.rs`)

* **The Agent Bottleneck:** LLMs frequently write string slicing (`&s[0..5]`), index math (`arr[len - 1]`), or division logic that passes a simple ASCII unit test but panics immediately on multi-byte UTF-8 characters (Arabic/CJK/Emoji), empty inputs, or `0` denominators.
* **How It Works:**
  1. Given a target function `<FILE>::<FN>`, inspects its parameter types via `scout-code`.
  2. Uses `EphemeralInstrumentationGuard` to inject a temporary `#[test] fn __scout_fuzz_smoke()` into the module.
  3. Feeds a deterministic, zero-dependency generator of **128 adversarial edge-case combinations** (including multi-byte UTF-8 strings sliced at odd byte offsets, empty slices, `0`, `usize::MAX`, `f64::NAN`, deeply nested brackets) wrapped in `std::panic::catch_unwind` (or `try/catch` in C#/TS/Python) with a $50\text{ ms}$ per-input timeout.
  4. Executes that single test, collects any panic message + exact minimal failing input tuple, restores the file cleanly via `Drop`, and outputs a 100-token report:
     `❌ PANIC in truncate_line(s: "أبجد", max_len: 1) at src/text.rs:44 -> byte index 1 is not a char boundary!`
* **CLI Command:**
  ```bash
  rekh fuzz-smoke "src/text.rs::truncate_line"
  ```

### 11.4 `scout perf-check` — Static Algorithmic Complexity & Async-Blocking Linter (`engine/crates/scout-code/src/perf_check.rs`)

* **The Agent Bottleneck:** LLMs focus on making code compile and pass functional tests, often introducing severe $O(N^2)$ performance regressions or blocking the async executor thread pool.
* **Deterministic AST Rules (`engine/crates/scout-code/src/perf_check.rs`):**
  Walks the AST of modified functions (`git diff` or target file) and flags 5 high-certainty performance anti-patterns:
  1. **Nested Linear Collection Scan ($O(N \times M)$):** Inside a `for` / `while` / `.map()` / `.filter()` loop body, calling `.contains()`, `.iter().find()`, `.position()`, `IndexOf()`, or `.Any()` on a `Vec` / `Slice` / `List` / `Array`. Suggests pre-indexing into a `HashSet` / `HashMap` before the loop.
  2. **Loop-Invariant Heavy Initialization:** Calling `Regex::new(...)`, `new Regex(...)`, `serde_json::from_str` on static config, or creating an `HttpClient` / DB connection pool inside a loop or hot function instead of `LazyLock` / `OnceLock` / `static readonly`.
  3. **Unnecessary Heap Allocation in Tight Loops:** Calling `.clone()` or `.to_string()` on a variable declared outside the loop that is only read by reference inside the loop, or using `s = s + ...` string concatenation inside a loop instead of `String::with_capacity` / `StringBuilder`.
  4. **Blocking I/O Inside `async fn`:** Calling `std::fs::*`, `std::thread::sleep`, synchronous `.lock().unwrap()` held across an `.await` point, or synchronous network/DB calls inside an `async` function.
  5. **Unbounded Memory Slurp:** Calling `fs::read_to_string` or `.collect::<Vec<_>>()` on unbounded streams without a size cap or streaming iterator.
* **CLI Command:**
  ```bash
  scout perf-check --changed --budget 400
  ```

### 11.5 `rekh mock-gen` — Zero-Token Trait & Interface Spy/Fake Synthesizer (`engine/crates/scout-code/src/mock_gen.rs`)

* **The Agent Bottleneck:** Writing a mock or fake implementation of a 10-method `IRepository` or `trait AgentAdapter` for unit testing consumes 600–1,200 LLM output tokens of pure mechanical boilerplate.
* **How It Works:**
  1. Parses the target `trait` (Rust), `interface` (C# / TypeScript / Java), or `type ... interface` (Go) using Tree-sitter.
  2. Generates a deterministic `Fake<TraitName>` struct/class containing:
     * An invocation spy log: `pub calls: Arc<Mutex<Vec<String>>>` (or `List<string> Calls` in C#).
     * Configurable canned return overrides (`pub return_<method>: Mutex<Option<RetType>>`).
     * Sensible `Default::default()` / `Ok(Default::default())` / `Task.FromResult(default)` fallback bodies for every method in the trait/interface.
  3. Appends the generated fake directly to the target test module or outputs it to stdout in $< 10\text{ ms}$.
* **CLI Command:**
  ```bash
  rekh mock-gen "IRouterService" --out tests/fakes/fake_router.cs
  ```

### 11.6 `scout semver` & `scout dead` — Public API Wire-Break Guard & Zombie Symbol Reaper (`engine/crates/scout-code/src/semver.rs`, `dead.rs`)

#### 1. `scout semver [--since <REV>]`
Compares the AST of all `pub` / `public` / `export` symbols between `<REV>` (default `main`) and the working tree:
* **Breaking Source Changes (`MAJOR`):** Removed public symbol, changed parameter count/type, narrowed return type, removed trait implementation, or added non-`#[non_exhaustive]` enum variant.
* **Breaking Wire/Serialization Changes (`WIRE_BREAK`):** Renamed or changed type of a field on any struct/class carrying `#[derive(Serialize, Deserialize)]`, `[JsonPropertyName]`, or DTO annotations without an `[alias]` / `[JsonPropertyName]` backward-compatibility attribute!

#### 2. `scout dead [--clean]`
* Builds the full symbol reference graph in `scout-index`.
* Seeds the live-symbol frontier $L_0$ with all entrypoint symbols (`main`, `pub` library exports, `#[test]` functions, CLI command handlers, HTTP route handlers, and DI container registrations).
* Computes the transitive reachability closure $L^*$.
* Any private/internal function, struct, enum variant, or module symbol $s \notin L^*$, as well as any crate/package in `Cargo.toml` / `package.json` / `.csproj` with zero AST `use`/`import` references, is reported (and if `--clean` is passed, deleted inside a `WorkspaceRollbackGuard` verified by `cargo check`).

### 11.7 `scout-daemon` Speculative Background Shadow Runner (`engine/crates/scout-daemon/src/speculative.rs`)

* **The Agent Bottleneck:** Even with `rekh tx`, waiting $2\text{--}4\text{ seconds}$ for the compiler when the agent invokes a tool adds wall-clock latency.
* **How It Works:**
  1. `scout-daemon` watches the workspace via `notify` with a $150\text{ ms}$ debounce window.
  2. The instant any source file is saved (or while the LLM is still streaming its response), the daemon spawns a low-priority (`nice`) background task that:
     * Incrementally updates the Tree-sitter AST graph and Tantivy index in RAM ($< 8\text{ ms}$).
     * Runs `cargo check --message-format=json` (or `tsc --noEmit` / `dotnet build --no-restore`) in the background.
     * Pre-computes candidate `rekh heal` `SpanEdit`s and caches the `HealReport` keyed by the workspace BLAKE3 content hash.
     * Pre-computes the list of impacted unit tests for the dirty files.
  3. When the agent subsequently calls `rekh brief`, `rekh heal`, or `rekh tx`, if the workspace BLAKE3 hash matches the warm shadow cache, the compiler phase completes in **$0\text{ ms}$ (instant cache hit)**!

---

## 12. Phase 10: CLI Subcommands (`scout-cli`) & MCP Server Tools (`scout-mcp`)

### 12.1 Complete New MCP Tool Registry (`engine/crates/scout-mcp/src/lib.rs`)

Register the following deterministic tools in the MCP `tools/list` and `tools/call` handlers so Claude Code, Cursor, Antigravity, and AgentForge can invoke them natively:

| MCP Tool Name | Maps to Engine Function | Primary Agent Use Case |
| :--- | :--- | :--- |
| **`rekh_tx`** | `scout_shell::tx::execute_tx` | **Primary coding tool:** Apply patch/morph, format, auto-heal imports/typos, run impacted tests, and trace failures in 1 turn. |
| **`rekh_heal`** | `scout_shell::heal::run_heal_loop` | Run compiler in JSON mode and auto-fix missing imports, compiler suggestions, and member typos. |
| **`rekh_trace`** | `scout_shell::trace_runner::trace_failing_test` | Instrument target function with ephemeral AST probes, run failing test, return runtime variable values, and restore file. |
| **`rekh_bisect`** | `scout_shell::bisect::run_bisect` (`BisectOptions`) | Isolate regressions to the exact commit and single AST hunk using call-graph-filtered binary search. |
| **`rekh_test_gen`** | `scout_code::test_gen::generate_tests` | Extract AST branch boundaries (`K-1, K, K+1`) and synthesize parameterized unit tests + golden snapshots. |
| **`rekh_fuzz_smoke`** | `scout_shell::fuzz_smoke::run_smoke_fuzz` | Run 128 adversarial UTF-8/boundary inputs against a function in $< 1.5\text{s}$ to catch panics before commit. |
| **`rekh_morph`** | `scout_code::morph::run_morph` | Propagate parameter additions/removals across all callers or extract a code block into a new function. |
| **`rekh_mimic`** | `scout_code::mimic::clone_pattern` | Clone an existing feature slice (e.g. `Order` $\rightarrow$ `Invoice`) with case-preserving AST morphism and body hollowing. |
| **`rekh_mock_gen`** | `scout_code::mock_gen::generate_fake` | Synthesize an in-memory spy/fake implementation for any trait or interface with zero LLM tokens. |
| **`rekh_quality`** | `scout_code::{perf_check, semver, dead}` | Detect $O(N^2)$ loop patterns, blocking-in-async bugs, breaking SemVer/wire changes, and dead symbols. |
| **`rekh_hotspot`** | `scout_index::hotspot::compute_hotspots` | Return high-risk files ranked by $\text{CognitiveComplexity} \times \text{GitChurn}$ and co-change coupling. |
| **`rekh_vision`** | `rekh_vision::process_media` | Extract GIF/WebP keyframes, build filmstrips, snap screenshots to provider tile grids, or compute cropped visual diffs. |
| **`rekh_db_env`** | `scout_data::{db::introspect_schema, env::check_env_drift}` | Materialize effective SQL schema, detect $N+1$ queries, or check missing `.env` variables referenced in ASTs. |

---

## 13. Agent Execution Checklist & Verification Suite

When implementing this specification, execute the work in the following ordered sequence and verify each checkpoint with `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`. Tick a box only when the behaviour is covered by a passing test. Status as of the follow-up pass: `[x]` verified by tests, `[~]` partially implemented (gap noted inline).

- [x] **Step 1: Storage & Core Models (`scout-core`, `scout-store`)**
  * Add SQLite tables (`session_turn_states`, `fix_runbooks`, `git_cochange_edges`, `polyglot_bridges`).
  * Implement `WorkspaceRollbackGuard` in `scout-store/src/snapshot.rs` and write a unit test verifying byte-for-byte file restoration on simulated panic (`std::panic::catch_unwind`).
- [~] **Step 2: Submodular CELF Packer & Static Intelligence (`scout-pack`, `scout-code`)**
  * Implement `pack_submodular_celf` in `scout-pack/src/celf.rs`. Verify with a unit test that two near-duplicate snippets (`Hamming <= 2`) are penalized so a diverse third snippet is chosen instead.
  * Implement `compute_type_shape_closure`, `synthesize_contracts`, and `fold_ancestral_spine` in `scout-code`. Wire Type-Shape Closure into `scout-brief` (done: `type_closure::build_type_shapes_section` is the single entry used by CLI brief, MCP and daemon; `slice` does not emit type shapes yet).
- [x] **Step 3: Closed-Loop Auto-Healer (`scout-shell/src/heal.rs`)**
  * Implement the diagnostic ingestion layer (cargo JSON, ESLint JSON, SARIF, dotnet, go), the `scout-index` missing-import resolver, and Damerau-Levenshtein ($d \le 2$) member typo fixer.
  * Write integration test: create a temporary Rust file with a missing `use std::collections::HashMap;` and a typo `map.insret("a", 1)`, run `rekh heal`, and assert it compiles cleanly in 1 pass.
- [x] **Step 4: Ephemeral Runtime Tracer & Adversarial Smoke Fuzzer (`scout-code/src/trace_instrument.rs`, `scout-shell/src/{trace_runner,fuzz_smoke}.rs`)**
  * Implement `EphemeralInstrumentationGuard` and Tree-sitter probe injection.
  * Write integration test: run `rekh trace` on a failing unit test with an integer division bug, assert the JSONL runtime trace captures the `0` transition, and assert `git status` is 100% clean immediately after `rekh trace` exits.
  * Write integration test for `rekh fuzz-smoke` catching a multi-byte UTF-8 slice panic (`&s[0..1]` on `"أبجد"`).
- [x] **Step 5: Semantic Codemods, Test/Mock Synthesis & Transactional Executor (`scout-code/src/{morph,mimic,test_gen,mock_gen}.rs`, `scout-shell/src/tx.rs`)**
  * Implement `rekh morph add-param`, `rekh morph extract-fn`, `rekh mimic`, `rekh test-gen`, and `rekh mock-gen`.
  * Implement `rekh tx` chaining `Morph -> Patch -> AST Validate -> Format -> Heal -> Impact Test -> Trace`.
- [x] **Step 6: Regression Bisector, Perf/SemVer/Dead Analyzers & Speculative Daemon (`scout-shell/src/bisect.rs`, `scout-code/src/{perf_check,semver,dead}.rs`, `scout-daemon/src/speculative.rs`)**
  * Implement call-graph-filtered commit bisection and intra-commit AST hunk isolation in `bisect.rs`.
  * Implement `perf_check` ($O(N^2)$ loop scan + async blocking), `semver` wire-break detector, `dead` symbol reaper, and background shadow compilation in `scout-daemon`.
- [x] **Step 7: `scout-vision` Crate (`engine/crates/scout-vision`)**
  * Implement `compute_dhash`, `compute_frame_delta`, `filmstrip`, `snap_to_provider_grid`, and `visual_diff`.
  * Write unit test verifying a $513 \times 513$ image snaps to $512 \times 512$ for OpenAI (reducing estimated tokens from $765$ to $255$).
- [~] **Step 8: Cross-Boundary, DB, Env, Hotspot & CLI/MCP Wiring (`scout-cli`, `scout-mcp`)**
  * Wire all new subcommands into `scout-cli` and register the 13 new MCP tools in `scout-mcp`.
  * Run `cargo test --workspace` and `rekh eval --tasks eval/tasks.toml` to verify all benchmarks pass.
### Implementation notes (follow-up pass)

* CELF (`scout-pack::celf`) is the only packer: `select_diverse` backs `scout-brief`, `scout-search` and `compress`; near-duplicate radius is Hamming <= 2 (`NEAR_DUP_HAMMING`).
* Transactions are 9 stages; APIs: `scout_core::heal::AppliedFix`, `scout_store::snapshot::WorkspaceRollbackGuard`, `scout_shell::bisect::run_bisect`, `scout_code::compute_type_shape_closure`.
* `morph` CLI shapes: `rekh morph add-param <SYMBOL> --param-name N [--param-type T] [--default-val V]`, `rekh morph rm-param ...`, `rekh morph extract-fn ...`.
* Runbooks: harvested rows are written to `runbooks` (scout-memory) and mirrored to `fix_runbooks`, which the circuit breaker queries with `find_fix_runbooks`. `session_states` (brief breaker) and `session_turn_states` (heal) are still two tables.
* State lives in `.rekh/` (legacy `.scout/` honoured); env vars are `REKH_*` with `SCOUT_*` fallback (`scout_core::paths`).
