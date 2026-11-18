# rekh

rekh is a deterministic command-line tool (`rekh`) that does the mechanical work
for an LLM coding agent: it runs commands, parses their errors, searches and maps
code, fetches web docs, and keeps memories, then returns compact output that fits a
token budget. It runs as a one-shot CLI, an interactive REPL (`rekh repl`), and an MCP
server (`rekh mcp`).

**Platforms:** Linux and macOS. Windows is not supported yet: the daemon uses Unix sockets.

## Build and install

```bash
cargo build --release          # binary: target/release/rekh
cargo install --path crates/rekh-cli   # or install `rekh` onto your PATH
```

### Optional features

| Cargo feature | Adds | Cost |
| --- | --- | --- |
| `cpp` | C++ parsing (symbols, outline, slice, contracts) | +3.45 MB |
| `kotlin` | Kotlin parsing | +3.47 MB |
| `lsp` | Exact callers in `rekh impact` from an installed language server | none when off |

```bash
cargo build --release -p rekh-cli --features cpp,kotlin,lsp
```

Release binaries are built with `cpp,kotlin`. The default build is 37,011,744 bytes (measured on macOS arm64).

### Automated install

`install.sh` downloads a release archive, verifies its SHA-256, and installs `rekh`. It has no
default repository: set `REPO` to the GitHub `owner/name` that publishes your releases.

```bash
REPO=OWNER/rekh sh install.sh     # replace OWNER; INSTALL_DIR defaults to /usr/local/bin
```

### Cutting a release

To cut a new release:
1. Update version numbers in `engine/Cargo.toml` and crate manifests.
2. Ensure tests, lints, and format checks pass:
   ```bash
   cd engine && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check
   ```
3. Create and push a git tag prefixed with `v`:
   ```bash
   git tag v0.1.0
   git push origin v0.1.0
   ```
4. The tag triggers `.github/workflows/release.yml`, which compiles release binaries (with the
   `cpp` and `kotlin` features) for:
   - Linux: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`
   - macOS: `x86_64-apple-darwin`, `aarch64-apple-darwin`
   generates SHA-256 checksums, and attaches the release archives to the GitHub Release.

To rehearse without publishing, run the workflow manually (`workflow_dispatch`, `dry_run` on):
it builds and packages every target and keeps the archives as workflow artifacts.

## Global options

These work on every command:

| Option | Description |
| --- | --- |
| `--root <ROOT>` | Workspace root. Default: nearest git root above the current directory. |
| `--store <STORE>` | Custom `.rekh` store directory. Also settable with `REKH_STORE`. |
| `--json` | Machine-readable JSON output. |
| `--json-fields <a,b,...>` | Only emit the listed JSON fields. Default: `all`. |
| `--pretty` | Indent `--json` output. Default is compact, which costs fewer tokens. |
| `--format <markdown|compact>` | Text output format for briefs and diagnostic reports. Default: `markdown`. |
| `-h, --help` / `-V, --version` | Help and version. |

## Where state lives

> **Legacy fallback:** The binary is `rekh`; crates use the `rekh-*` namespace. Every
> `REKH_*` variable falls back to the legacy `SCOUT_*` name, and an existing `.scout/` state
> directory (workspace or `~`) keeps being used until a `.rekh/` directory exists. No migration step is required.

- **Store:** `.rekh/` in the workspace root holds the file index, cached command
  results, memories, and content-addressed (zstd) output blobs. It is git-ignored.
- **Worktrees:** a git worktree resolves to the main repository's `.rekh/`.
- **Environment variables:**
  - `REKH_STORE`: store directory override.
  - `REKH_HOME`: parent directory for a store (`<REKH_HOME>/.rekh`).
  - `REKH_SESSION`: default session ID for `run`, `test`, `brief`, `repl`, and `recipe run`.
  - `REKH_SEARXNG_URL`: SearXNG instance for `web search`.
  - `REKH_BRAVE_API_KEY`: Brave Search API key for `web search`.

## Configuration and ignore files

- **`rekh.toml`** (legacy `scout.toml` still read): placed in the workspace root. Supports:
  - `[budgets]`: per-command token budgets (`run`, `test`, `brief`, `pack`, `search`, `map`, `recall`, `repl`, `eval`, `impact`).
  - `[recipes] dirs = [...]`: additional directories containing custom recipe `.toml` files.
  - `[index] ignore = [...]`: patterns to ignore during file indexing and code search.
- **`.rekhignore`** (legacy `.scoutignore` still honoured): uses gitignore syntax in the workspace root to ignore files and directories from indexing and search.
- **Precedence**: CLI flag > environment variable (`REKH_BUDGET_<CMD>` or `REKH_BUDGET`) > `rekh.toml` / `scout.toml` > built-in default.

## Supported languages

Symbols, repo map, outline, skeletons, contracts, and program slicing:

| Languages | Build |
| --- | --- |
| Rust, C#, TypeScript, TSX, JavaScript, Python, Go, Java, C, Ruby, PHP | default |
| C++ | `--features cpp` |
| Kotlin | `--features kotlin` |

`rekh doctor` lists the grammars in your build.

## Commands

### Run and test

**`rekh run <command...>`** runs a shell command and reports parsed errors, failing
tests, and a short summary instead of raw output.

| Option | Default | Description |
| --- | --- | --- |
| `--budget <N>` | `800` | Token budget for the report. |
| `--timeout <SEC>` | `600` | Kill the process group after this many seconds. |
| `--no-cache` | off | Run even if an identical workspace state has a cached result. |
| `--impact` | off | Run only the tests affected by uncommitted changes. |
| `--allow-unsafe` | off | Skip the destructive-command guard. |
| `--session <ID>` | | Session for turn tracking, runbooks, and delta diagnostics (highlights new/fixed errors and collapses unchanged failures across turns). |

The exit status mirrors the command's status (so `rekh run cargo test && ...` works).
A timeout exits with `124`, like `timeout(1)`.

Parsers recognize: `cargo`, ORM tools, `dotnet`, `docker`, `terraform`, JVM build tools,
`clang`, `tsc`, `eslint`, `jest`, `pytest`, `go`, and `git status`. Any other output
falls back to a generic summary.

When `--session <ID>` is specified, repeated runs track diagnostic signatures (keyed by
file, error code, and Drain message template) across turns. Subsequent runs categorize
diagnostics into **New**, **Fixed**, and collapses unchanged failures into
`Still failing: N unchanged diagnostic(s)`, saving substantial token budget during
iterative debug loops.

**`rekh test [args...]`** auto-detects the project's test runner (`cargo test`,
`dotnet test`, `pytest`, and others) and forwards extra arguments to it. It accepts
the same options as `run`.

#### Destructive-command guard

Before running, `run`, `test`, and `brief --run` check the command against a deny list
and refuse these patterns unless `--allow-unsafe` is passed:

- `rm -rf` on `/`, `~`, or `$HOME`
- `mkfs`, `dd ... of=/dev/...`, or redirects to `/dev/sd*`, `/dev/nvme*`, `/dev/disk*`
- fork bombs
- `shutdown`, `reboot`, `halt`, `poweroff`
- `git push --force` / `-f`
- `chmod 777` on `/`

This is a last-line guard, not a sandbox.

### Briefs

**`rekh brief <task>`** gathers everything relevant to a task and emits one
token-budgeted Brief for an LLM.

| Option | Default | Description |
| --- | --- | --- |
| `--recipe <NAME>` | auto-routed | Use a specific recipe (e.g. `explore`, `diagnose-build`, `find`). |
| `--run <CMD>` | | Command to run and include. Repeatable; runs in parallel. |
| `--budget <N>` | `4000` | Token budget. |
| `--session <ID>` | | Enables delta briefs: unchanged sections are elided. |
| `--read-only` | off | No command execution and no workspace mutation. |
| `--index-budget-ms <MS>` | `3000` | Indexing time limit when `--read-only` is set. |
| `--typeshape-depth <1\|2>` | `2` | Depth of the type-shape closure. |
| `--cache-lock` | off | Billing-aware prefix-cache locking; needs `--session`. See below. |
| `--timeout`, `--no-cache`, `--allow-unsafe` | | Same as `run`. |

**`rekh brief <task> --session <ID> --cache-lock`** keeps the session's previous brief byte-identical
(a frozen prefix a provider's prompt cache bills at about 0.10x) and appends only a delta ledger after a
`<!-- REKH_CACHE_BOUNDARY -->` marker: modified symbols, new errors, next focus. The prefix is reused
only while the cumulative delta stays under 45% of it, fewer than 35% of its symbols (index symbols
named in the prefix) were modified or removed in the uncommitted diff, and the locked form is cheaper than
a rebuild; otherwise the prefix is rebuilt and becomes the new anchor (table `prefix_cache_anchors`).
The last line is a receipt: locked or rebuilt, prefix and delta tokens, billed-token equivalent, savings.
The whole output, receipt included, fits `--budget`. When the diff cannot be computed (no git checkout)
drift is treated as total and the prefix is rebuilt. MCP: `rekh_prefix_brief`.

### Text tools

**`rekh pack [FILE]`** compresses a file or stdin to fit a token budget.
Options: `--budget` (default `1000`), `--redact-secrets` (removes API keys, private
certificates, JWTs, AWS credentials, and passwords).

**`rekh tokens [FILE]`** counts o200k tokens in a file or stdin.

**`rekh expand <HANDLE>`** prints the full content behind an expand handle such as
`h:9cd6ccec7e6b`, which Briefs emit in place of large outputs.

| Option | Description |
| --- | --- |
| `--lines <N:M>` | 1-based inclusive range: `40:80`, `40:`, or `:80`. |
| `--grep <REGEX>` | Only matching lines, with line numbers. |
| `--session <ID>` | Session identifier for turn tracking and read deduplication (`unchanged since turn N [h:...]`). |

**`rekh web fetch <URL>`** fetches a page and extracts clean Markdown, reduced to a
budget. Options: `--query <Q>` to focus the extraction, `--budget` (default `1200`).

**`rekh web search <QUERY>`** searches with a privacy-respecting provider (SearXNG or
Brave; see environment variables) and fetches the top results.
Options: `--fetch <N>` (default `3`), `--budget` (default `2000`).

### Data, files, changes, and questions

These four commands exist to send an LLM less: they read large inputs, pick the cheapest faithful
view, and say how much was left out. All of them have MCP tools (`rekh_data`, `rekh_read`,
`rekh_changes`, `rekh_ask`).

**`rekh data [FILE]`** reads JSON, NDJSON, CSV or TSV from a file or stdin. The format is detected
from the content, not the extension.

| Option | Description |
| --- | --- |
| `--shape` | Print the inferred schema instead of rows: types, enums with counts, number ranges, optional fields with presence %, array lengths. A multi-MB file becomes a few hundred tokens. |
| `-q, --query <EXPR>` | jq-style query (a subset, see below). |
| `--diff-with <FILE>` | Diff this file against another file structurally by key/field paths. |
| `--encoding <auto\|toon\|json\|csv>` | Output encoding. `auto` (default) encodes every candidate and keeps the one with the fewest o200k tokens. |
| `--sample <N>` | Keep exactly N rows instead of fitting the budget. |
| `--budget <N>` | Token budget (default `1500`). |
| `--no-redact` | Skip secret redaction (on by default). |

**`rekh data diff <A> <B>`** diffs two structured files (`.json`, `.toml`, `.yaml`, `.csv`, `.tsv`) structurally:
it matches objects by key path or record ID (`id`, `key`, `name`, `uuid`), and prints granular additions (`+`),
modifications (`~`), and deletions (`-`) with an expand handle for the full diff.

TOON (Token-Oriented Object Notation) writes a uniform array of objects as a header plus one row
per element, so field names are paid for once: `users[2]{id,name}:` then `1,Ada` and `2,Bob`. Which
encoding wins depends on the data, so `auto` measures instead of assuming; flat uniform data usually
ends up as CSV or TOON, deeply nested data as compact JSON.
When the result still exceeds the budget rekh keeps the head and tail rows, **anomalous** rows (rare
values, missing keys, numeric outliers), and one representative per near-duplicate cluster, then
says `… N of M rows omitted`. Repeated long strings become `$1` references with a legend. Where rows were
left out, an expand handle for the full input is printed. Input that is not structured falls back to
text compression.

Query subset: paths `.a.b`, `.a[0]`, `.a[-1]`, `.a[]`, `.a[2:5]`, `.["odd key"]`; stages
`select(.x == 1)` (`== != > < >= <=`), `select(.name | test("re"))`, `select(.tags | contains("x"))`,
`map(...)`, `{id, n: .a.b}`, `length`, `keys`, `first`, `last`, `reverse`, `sort_by(.f)`, `count_by(.f)`,
`limit(N)`, chained with `|`. It is not full jq.

**`rekh read <PATH>`** reads a file the cheapest faithful way, chosen by content:

| Input | View |
| --- | --- |
| Code | Outline with expand handles (like `rekh outline`). Delta diff when re-reading with `--session`. |
| OpenAPI / Swagger (JSON / YAML) | `METHOD /path → req schema / resp codes+schema` table, plus component list. |
| SQL DDL / migrations | `table(col type [pk/fk→t.c], …)`. |
| Protocol Buffers (`.proto`) | Messages, fields, services, and RPCs. |
| GraphQL SDL | Types, queries, mutations, and directives. |
| Environment (`.env*`) | Key names only (**values are strictly redacted/never printed**). |
| Dockerfile | Stages, base images, exposed ports, entrypoints, and commands. |
| CI YAML | Workflows, jobs, and named steps. |
| JSON, NDJSON, CSV, TSV, TOML, YAML | Fits whole if small; otherwise `# shape` plus `# data` with sampled rows. |
| Lockfiles (`Cargo.lock`, `package-lock.json`, `yarn.lock`, `pnpm-lock.yaml`, `poetry.lock`, `go.sum`, `Gemfile.lock`, `composer.lock`) | Package counts, local members and their dependencies, a truncated package list. |
| Markdown | Heading tree, each section keeping its first sentence (Arabic `؟` and `.` aware). `--query` keeps the sentences most relevant to it. |
| Logs and text | Java, Python, Node and Rust stack traces lose framework frames (`… 4 library frames`) and repeated traces become `same stack trace as above`; the rest goes through Drain templating. |
| Binary, minified | Refused with the reason; `--force` reads anyway. |

Options: `--budget` (default `1500`), `--query`, `--force`, `--session` (read deduplication). Paths must be
inside the workspace root. When the output is smaller than the file, a `[full file: h:...]` handle is
attached. A warning leads the output if the file contains bidirectional control characters
(the "Trojan Source" trick that makes code display differently from how it runs).

**`rekh changes [--since REV]`** summarizes git changes with the noise taken out:
lockfile churn becomes `serde 1.0.190 → 1.0.193`, `+ tokio 1.40.0`, `- oldpkg 0.1.0`; generated and vendored
files collapse to one count line; files whose token stream is unchanged are listed as *formatting only*;
a symbol deleted in one file and re-added in another is a *move*, not a delete plus an add; modified
symbols are ranked by signature change and caller count; untracked files are included. It ends with a
`draft:` conventional-commit subject built from the change shape (type from the paths and symbols, scope
from the crate or top directory). The draft is a heuristic starting point, not a summary.
Options: `--since <REV>` (default: working tree vs `HEAD`), `--budget` (default `1500`).

**`rekh ask <QUESTION>`** answers factual questions without calling an LLM:

| Question | Source |
| --- | --- |
| `where is X defined` | symbol index |
| `who calls X` / `where is X used` | name-based references across all files (including the defining file) |
| `what tests cover X` | references from test files |
| `history of X` | git history of the symbol |
| `how many rows in data.json [where status=failed]` | the data engine |

The same questions work in Arabic (`أين تم تعريف X`, `من يستدعي X`, `كم عدد الصفوف في data.json`).
When asked in Arabic, the fixed parts of the answer (counts, "no tests found", "not answerable") are in Arabic. Code, paths and names are unchanged, and the `history` answer is still English.
The subject must be an identifier that exists in the index. When the question does not match, or the
subject is unknown, it says so (`deterministic: false`) and falls back to the closest search results
instead of guessing. Reference counts are name-based, not type-resolved, so the confidence is below 1.

### API, duplicates, and unused analysis

- **`rekh api <NAME> [--lang rust|ts|py]`**: Offline API lookup of signatures and doc comments from dependency sources already on disk: the Cargo registry (version taken from `Cargo.lock`), `node_modules` (installed version, with a warning when `package-lock.json` pins a different one) and virtualenv `site-packages` (version from `dist-info`). Public top-level items rank first. Package names are validated, symlinks are not followed, and only the resolved dependency directory is read (MCP tool: `rekh_api`).
- **`rekh data diff <a> <b>`**: key-path diff of two JSON, NDJSON, CSV, TOML or YAML files. Values under secret-named keys (`password`, `token`, `api_key`, ...) are masked and long strings capped; pass `--no-redact` **before** `diff` (`rekh data --no-redact diff a b`) to see them.
- **`rekh dupes`**: Code duplication detection using tree-sitter leaf-token simhashing across function bodies (Hamming distance $\le$ 3, $\ge$ 8 lines).
- **`rekh unused`**: Lists public or exported symbols that have no references outside their own definition (excluding tests, main, trait impls, no_mangle). Matching is by name, so treat the list as candidates. Calls inside Rust macro arguments (`println!(..)`) are seen; other languages' macros are not.
- **`rekh gain [--session S] [--since DAYS]`**: Reports tokens raw versus sent per command, the handle expand rate, and the files re-read most often.
- **`--cache-stable`**: Produces byte-deterministic cache-friendly outputs with volatile timing/turn metadata consolidated into the footer.

#### Arabic and other non-Latin text

Search, routing and reading handle Arabic. Text is normalized (diacritics and tatweel removed, alef
forms, `ى`/`ي`, `ة`/`ه` folded, Arabic-Indic digits mapped to ASCII, presentation forms mapped to base
letters), stemmed with a light stemmer, and Arabic stopwords are dropped, so `المكتبات`, `مكتبة` and
`مُكْتَبَة` find each other in `rekh search`. Other non-ASCII words (Cyrillic, accented Latin, CJK) are now
indexed too; they were skipped before. Indexes built by older versions are rebuilt automatically the next
time `rekh index` runs. Limits: the stemmer is a light affix stripper (no root extraction, no
dictionary); a comment outside any function is not indexed for code files (true for every language).

### Code index and search

**`rekh index`** updates or inspects the repository file index.

**`rekh search <QUERY>`** runs hybrid search: BM25 lexical, exact matching, and MMR
reranking.

| Option | Default | Description |
| --- | --- | --- |
| `--limit <N>` | `20` | Maximum results. |
| `--budget <N>` | `1500` | Token budget. |
| `--regex` | off | Treat the query as a regex. |
| `--semantic` | off | Enable conceptual/semantic query expansion. |
| `--scope <NAME\|PATH>` | | Limit to a sub-project or path prefix. |
| `--changed` | off | Only files with uncommitted changes (needs a git repo). |
| `--since <REV>` | | Only files changed since `REV`, e.g. `HEAD~3` or `main` (needs a git repo). |

**`rekh map`** emits a PageRank repo map under a token budget.
Options: `--budget` (default `2000`), `--focus <PATH>`, `--contracts`, `--scope`.

**`rekh outline <PATH>`** generates a signature-only outline for a file or directory with `[h:...]` expand handles per folded body (bodies stored in blob storage for instant `rekh expand`). When given a directory, files are ranked by PageRank.
Options: `--budget <N>` (default `1500`), `--session <ID>` (read deduplication across turns), `--json`.

**`rekh projects`** lists sub-projects detected in a multi-root workspace.

### Code analysis

**`rekh edit <TARGET> --op <OP> [--content-file <FILE>] [--expect <h:HANDLE>] [--dry-run] [--force] [--session <ID>]`**
performs symbol-addressed AST edits with atomic write and crash-safe rollback.
Supported operations: `replace`, `replace-body`, `insert-before`, `insert-after`, `delete`. Content is read from
`--content-file` or stdin (not needed for `delete`). Stale edits are prevented with `--expect <h:HANDLE>` matching
the blob handle emitted by `rekh outline`. Validates AST before committing; `--dry-run` displays unified diff without
touching disk. Output: modified line ranges, new handle, and token delta. MCP: `rekh_edit`.

- **Attributes, Decorators, and Doc Comments**: doc comments (`///`, `/** ... */`), attributes (`#[...]`), and decorators (`@decorator`) belong to their symbol. `insert-before` inserts before any leading doc comments or attributes attached to the target symbol. `delete` removes the symbol together with its attached doc comments and attributes. `replace` replaces the symbol and its doc comments/attributes.
- **Indentation**: `replace-body` automatically detects file indentation (tabs vs spaces, 2/4/8 spaces). For Python and colon-block constructs, replacement body lines are indented one level beyond the declaration line's indentation. For brace-delimited languages, body lines match the interior block indentation level.

**`rekh handoff --session <ID> [--transcript <FILE|->] [--goal <TEXT>] [--since <REV>] [--budget <N>] [--last]`**
compresses a session and optional agent transcript into a compact brief for retry attempts and follow-up sessions.
Parsed streams extract edited files, failing commands deduplicated with Drain log templates
(`×N`), and the latest agent response within the specified token budget (default: 800 tokens). Saved per-session in SQLite
so linked git worktrees can retrieve them (`--last`). Secrets are redacted automatically. MCP: `rekh_handoff`.

- **Accepted Transcript Formats**:
  1. *Claude Code stream-json*: JSONL stream events (`assistant` text, `tool_use` for Bash/Edit/Write, `tool_result` with `is_error: true`, and final `result`), extracting command failures and edited files without raw JSON leaking into the brief.
  2. *Orchestrator tagged lines*: plain-text logs formatted with `[failure]`, `[error]`, `[tool] <Tool> (<status>): <summary>`, `[assistant]`, and `[summary]`. Lines marked with `[failure]` and `[error]` appear verbatim under "Still failing", and `[assistant]` text provides the latest agent message.
  3. *Plain-text shell output*: interactive terminal logs tracking `$ ` or `> ` command invocations and outputs.
- **Budget and Handles**: summaries strictly respect `--budget` via line-wise and char-boundary-safe truncation while preserving the footer. Footers emit a single `h:<hash>` handle for retrieval across worktrees.

**`rekh slice <FILE:LINE>`** computes a static program slice around a bug location.
Backward slices (default) show the lines that cause the value; `--forward` shows
downstream dataflow. Options: `--var <NAME>` to slice on one variable, `--callers` to
include one-hop caller sites.

**`rekh impact <SYMBOL|FILE>`** runs a transitive blast-radius analysis.
Options: `--depth` (default `3`), `--budget` (default `1500`).
Callers are matched by name, so unrelated functions with the same name can show up. A build with
`--features lsp` asks an installed language server (`rust-analyzer`, `gopls`, `clangd`,
`pyright-langserver`, `typescript-language-server`, ...) for the exact direct callers of a symbol and
replaces the name matches with them. If no server is installed, or it fails or takes longer than 2 s
(`REKH_LSP_TIMEOUT_MS`), the name-matched result is used unchanged. `REKH_LSP=0` turns it off and
`REKH_LSP_CMD="prog args"` overrides the server command. Only direct callers are refined.

**`rekh map --clusters [--min-confidence <0..1>] [--budget <N>]`** groups the symbol graph into
architectural modules with deterministic Louvain modularity clustering. Call edges carry a confidence
tier (0 LSP-verified 1.00, 1 explicit import 0.95, 2 same file 0.90, 3 path or qualifier match 0.85,
4 unique name 0.75, 5 ambiguous name 0.05 to 0.15); `--min-confidence` drops edges below the weight
before clustering. Each run persists the full graph to `call_edge_confidence` and `symbol_clusters`.
Output: clusters with size, files and key symbols, modularity Q, and edge counts per tier. Default
budget `2000`. MCP: `rekh_clusters`.

**`rekh mutate --diff [--max-mutants <N>] [--test-cmd <CMD>] [--budget <N>]`** mutates only the lines
changed in the uncommitted diff (`<`/`<=` boundaries, `==`/`!=`, `&&`/`||`, `+`/`-`, new `if` guards bypassed,
`true`/`false` returns, at AST level) and runs the tests impacted by the changed files against each mutant (default test
command is detected; `--test-cmd` overrides the base command). The suite must be green first. Surviving
mutants are the changed behaviour no test pins down, listed with file, line, the replacement and a hint
for the missing assertion. Uncompilable mutants are excluded from the score; timeouts count as not
killed. Source edits are held under a rollback guard, so the worktree is byte-identical afterwards.
Each run is stored in `mutation_runs`. Default `--max-mutants 10`, `--budget 600`. MCP: `rekh_mutate_diff`.

**`rekh localize --test <NAME> [--also-test <NAME>]... [--target <FILE::FN>]... [--test-cmd <CMD>] [--budget <N>]`**
ranks the statements most likely to contain the bug for a failing test. The failing test, plus any
`--also-test` comparisons expected to pass, run with trace probes injected into the target functions;
each statement scores Ochiai `ef / sqrt((ef + nf) * (ef + ep))`, times 1.5 if it is in the backward
slice of the reported failure line and 1.35 if it is in the uncommitted diff. Without `--target`, the
targets are the non-test functions the test references (from the index), then functions changed in the
diff (up to four files). Probe sites are function entries, assignments, branch arms and loop bodies, so
only those lines can be ranked. Files are restored byte for byte. Fails with a clear error when the test
passes. Results are not persisted (the research schema has no table for them). Default `--budget 800`.
MCP: `rekh_localize`.

**`rekh audit-work [--strict] [--budget <N>]`** is the gate to run before declaring a task done. It
checks the working-tree diff (and untracked files) for deleted or weakened assertions, new tests marked
skipped or ignored, new linter or type suppressions, `todo!()`/`unimplemented!()` stubs, and source
files modified after the last green test run. Exit code `1` when a blocking finding exists, `0` otherwise;
`--strict` also blocks on the heuristic "implementation special-cases a test's expected value" finding.
`rekh test` and `rekh run <test command>` record a fresh green run in `test_verification_ledger` (cached
results, failures and timeouts are not recorded; with `--impact` the narrowed run is what is recorded).
Default `--budget 600`. MCP: `rekh_audit_work`.

**`rekh dep-inspect <package>[::<Symbol>] [--ecosystem cargo|npm|python|nuget] [--budget <N>]`** reads the
exact signatures and doc comments of a locked third-party dependency from the local package cache, at the
version in the lockfile (`Cargo.lock`, npm lockfiles including `pnpm-lock.yaml`, Python lockfiles, NuGet
`packages.lock.json` or `obj/project.assets.json`). It never downloads: a
locked version that is not cached is reported as such. Output is a skeleton of public items with
`file:line`, plus an expand handle for the full source; results are cached in `dep_source_cache`.
Default `--budget 500`. MCP: `rekh_dep_inspect`.

**`rekh diff [REV]`** computes a symbol-level git change summary (added, removed, and modified functions/types with caller counts from impact analysis) under a token budget. Defaults to working tree vs. `HEAD`.
Options: `--budget <N>` (default `1200`), `--json`.

**`rekh history <SYMBOL|FILE:LINE>`** shows the git history of one symbol: the commits that touched
its line range, newest first, each with author, date, subject, and a short hunk (`git log -L`).
Options: `--max-commits <N>` (default `10`), `--budget <N>` (default `1000`), `--json`. The line range
comes from the index, so run `rekh index` after editing files.

**`rekh graph scc`** detects strongly connected components (Tarjan).
**`rekh graph cycles`** reports circular dependencies and a suggested topological order.

**`rekh contracts <FILE|SYMBOL>`** lists symbolic contracts, panic sites, and guard
annotations.

**`rekh regression [--trace <FILE>]`** correlates a failure (stack trace or log file
passed with `--trace`) with recent diffs to find likely culprits.

**`rekh patch apply <FILE> <DIFF>`** applies a unified diff or replacement hunk to a
file, verifying scope.
Options: `--validate-ast` (check syntax before writing), `--force` (apply even when the
language grammar is unsupported).

**`rekh merge [FILE]`** performs a 3-way AST merge. It merges non-overlapping symbol
additions and resolves git conflicts in place. Use `--base`, `--ours`, `--theirs` for an
explicit 3-way merge, and `-o <OUTPUT>` to write elsewhere.

### Advanced Execution, Healing, and Synthesis Tools

These commands provide deterministic execution, auto-repair, and code generation capabilities:

- **`rekh heal [--cmd <CMD>] [--budget <N>]`**: Closed-loop compiler auto-healing. Executes a build/test command, parses diagnostic compiler output (Rust, TypeScript/JavaScript, C#, Java, Python), and applies verified symbol/import fixes under an atomic rollback guard. MCP: `rekh_heal`.
- **`rekh tx <PIPELINE_FILE>`**: Executes multi-patch transactional pipelines with syntax verification and transactional atomicity. If any patch fails or creates invalid AST syntax, all changes rollback cleanly. MCP: `rekh_tx`.
- **`rekh trace <FILE::FN> [--test-cmd <CMD>]`**: Ephemeral runtime tracer. Injects non-destructive observation probes into the target function, runs tests, records state timelines and anomalies, and cleanly strips all probes afterwards. MCP: `rekh_trace`.
- **`rekh bisect --test <NAME> [--target <FILE>]`**: Call-graph filtered regression bisector. Pinpoints the exact commit and AST hunk that broke a test without testing unrelated commits. MCP: `rekh_bisect`.
- **`rekh morph <add-param|extract-fn>`**: Semantic AST codemod engine. Propagates parameter additions across all call sites or extracts expressions into helper functions. MCP: `rekh_morph`.
- **`rekh mimic <SOURCE::FN> --target <FILE>`**: Pattern cloner that generates new functions or types matching the style, conventions, and error handling of exemplar code in the codebase. MCP: `rekh_mimic`.
- **`rekh test-gen <FILE::FN>`**: Analyzes function AST branches, guard clauses, and parameter types to synthesize unit test skeletons covering edge cases. MCP: `rekh_test_gen`.
- **`rekh fuzz-smoke <FILE::FN>`**: Boundary fuzzer that stress-tests target functions against 128 boundary, extreme-value, and UTF-8 adversarial inputs. MCP: `rekh_fuzz_smoke`.
- **`rekh mock-gen <TRAIT_OR_INTERFACE>`**: Generates mock / test spy implementations for interfaces and traits. MCP: `rekh_mock_gen`.
- **`rekh quality <complexity|churn>`**: Computes cyclomatic complexity, AST nesting depth, and code health indicators across repository files. MCP: `rekh_quality`.
- **`rekh hotspot [--since DAYS]`**: Identifies code hotspots by correlating git modification frequency with AST complexity. MCP: `rekh_hotspot`.
- **`rekh db-env <inspect|diff>`**: Inspects local database schemas, connection strings, or compares `.env` configurations against template exemplars. MCP: `rekh_db_env`.
- **`rekh vision <hash|diff|tiles> <IMAGE>`**: Visual frame intelligence. Computes 64-bit dHash perceptual hashes, detects visual regressions between images, and snaps images into grid tiles for token-efficient vision model inputs. MCP: `rekh_vision`.
- **`rekh gif <inspect|keyframes> <GIF>`**: Extracts keyframes and motion bounding boxes from animated screen recordings and GIFs. MCP: `rekh_gif`.
- **`rekh http <URL> [--method GET|POST] [--budget <N>]`**: Lightweight HTTP client returning token-budgeted headers and response bodies without browser overhead. MCP: `rekh_http`.
- **`rekh regex test <PATTERN> <INPUT>`**: Tests regex patterns against input strings with match offsets and capture groups. MCP: `rekh_regex`.
- **`rekh archive <list|read> <PATH>`**: Inspects and reads inner files from `.zip` or `.tar.gz` archives without extracting them to disk. MCP: `rekh_archive`.
- **`rekh audit-licenses`**: Audits project dependencies against standard open-source license policies (MIT, Apache-2.0, BSD). MCP: `rekh_audit_licenses`.

### Memory

**`rekh remember <CONTENT>`** stores a memory with automatic deduplication.
Options: `--kind` (default `semantic`), `--importance` (default `1`), `--scope`
(default `workspace`), `--tags a,b`, `--key <KEY>`.

**`rekh recall <QUERY>`** returns relevant memories, scored by BM25, recency, and
importance. Options: `--limit` (default `8`), `--budget` (default `500`), `--scope`,
`--kind`.

**`rekh memory consolidate`** merges old episodic memories into semantic ones and
prunes dead entries.

### Recipes

Recipes are declarative task pipelines. rekh routes free-text tasks to a recipe
automatically.

**`rekh recipe list`** lists built-in, global, and workspace recipes:

| Recipe | Purpose |
| --- | --- |
| `explore` | Architecture, code map, and recent hotspots. |
| `onboard` | Onboarding roadmap: key modules, entry points, conventions, commands. |
| `find` | Locate symbols or implementations and show the top match skeletons. |
| `impact` | Blast radius: definition, reference sites, touching tests. |
| `diagnose-build` | Build and explain compilation failures with code context. |
| `research` | Search the web for API docs or solutions and extract Markdown. |
| `diagnose-tests` | Run tests, parse failures, extract failing code. |
| `git-review` | Summarize the diff, review hunks, inspect touched symbols. |

**`rekh recipe run <NAME> [TASK]`** runs one recipe. Options: `--budget` (default
`4000`), `--session <ID>`.

### Daemon, MCP, and evaluation

**`rekh daemon start [--foreground]`** starts the background daemon (in the
background by default). **`rekh daemon stop`** stops it. **`rekh daemon status`**
reports whether it is running.

**`rekh mcp`** runs rekh as a Model Context Protocol server over stdio (43 tools, `rekh_*`). Tool results carry
the answer as text only. Clients that also want the JSON payload pass `"structured": true` in the tool
arguments, or start the server with `REKH_MCP_STRUCTURED=1`; keeping it opt-in halves the payload
(measured: 413 vs 845 tokens for a `rekh_data` call).

Tool profiles allow clients to pay for ~10 tool schemas instead of 43, without losing access to the rest:
- **`--profile <core|debug|refactor|full>`** (precedence: `--profile` > `REKH_MCP_PROFILE` env > `full`).
- **`--tools <tool1,tool2,...>`** exposes additional tools beyond the selected profile.
- Non-full profiles include two meta tools: `rekh_tools` (discover tools by query or fetch schema by name) and `rekh_call` (invoke any hidden tool by name with arguments).

Measured schema tokens per profile (`rekh doctor`):

| Profile | Tools exposed | Schema tokens | Focus |
|---|---:|---:|---|
| `core` | 11 | 1380 | Core navigation, search, reading, editing, execution, and meta tools |
| `debug` | 18 | 2166 | Core plus fault localization, test tracing, bisect, slice, and handoff |
| `refactor` | 17 | 2037 | Core plus AST morphing, transaction, blast-radius impact, and patching |
| `full` | 43 | 5000 | All 43 specialized domain tools |

**`rekh eval`** measures token savings and fact retention across tasks in a TOML
file. Options: `--tasks <FILE>` (default `eval/tasks.toml`), `--budget` (default `2000`).
The `eval/` directory also holds routing test sets (`routing*.toml`).
Benchmark (`bash eval/bench.sh`, which needs `jq`, prints a per-task table of raw tokens vs rekh
tokens; `repomix` and `aider` are included when installed). Last run on this repository:
- **Median token reduction:** 76% (raw files and command output vs rekh briefs)
- **Fact retention:** 14/15 tasks (`project-detection` misses its facts: a retrieval ranking gap)
- **Routing accuracy:** 15/15 (100%) on the eval set; 23/30 (76.7%) on the frozen blind set
  `eval/routing_blind3.toml`

The repomix and aider baselines have not been measured. See `eval/RESULTS.md` for the evidence.

Data and file reading (`cargo test -p rekh-cli --test eval_data -- --nocapture`, deterministic fixtures,
one planted fact per case, budgets of 300 to 1200 tokens). The last column runs the previous line-based
compressor at the same budget with the same fact check:

| Case | Raw tokens | rekh tokens | Reduction | Planted fact kept | Old compressor keeps it |
| --- | ---: | ---: | ---: | --- | --- |
| API JSON, 2500 records, pretty | 172024 | 1176 | 99.3% | yes | yes |
| Same data, minified to one line | 94511 | 1176 | 98.8% | yes | no |
| NDJSON events, 4000 lines | 90996 | 795 | 99.1% | yes | yes |
| CSV, 6000 rows | 65009 | 789 | 98.8% | yes | no |
| `Cargo.lock`, 401 packages | 27468 | 299 | 98.9% | yes | no |
| Arabic README, 81 sections | 4103 | 363 | 91.2% | yes | no |
| Java stack-trace log, 120 traces | 12120 | 233 | 98.1% | yes | yes |
| API JSON, `--shape` | 172024 | 126 | 99.9% | yes | no |

These reductions are budget-capped: rekh is fitting a budget and keeping the most informative rows, not
reproducing the file. They show that the key fact survives, not that nothing was dropped. The last row
asks a different question (the schema), so the old compressor is not a fair comparison there.
Routing accuracy on the frozen Arabic blind set `eval/routing_arabic.toml` is 23/30 (76.7%), up from
4/30 (13.3%) before Arabic support.

**`rekh completions <bash|zsh|fish|powershell|elvish>`** generates shell completion scripts for the specified shell.

**`rekh man`** renders the troff man page for the rekh CLI.

**`rekh doctor`** runs diagnostic health checks on workspace root, git availability, store path and size, index freshness (files indexed and age), daemon status, search API key presence, and supported tree-sitter grammars. Prints a one-line fix for each failing check and exits with code 1 on failure, 0 on success. Supports `--json`.

**`rekh hook <install|uninstall|rewrite>`** manages a Claude Code `PreToolUse` hook for `Bash` that
routes noisy build and test commands through `rekh run --budget <N> -- <cmd>`.
- `rekh hook install [--claude-code] [--print] [--settings <PATH>] [--budget <N>] [--auto-allow]`:
  adds the hook to `.claude/settings.json` (merging with your existing hooks; a settings file that is
  not valid JSON is refused, never overwritten). `--print` only shows the snippet.
- `rekh hook uninstall [--settings <PATH>]`: removes only rekh's entry. Settings you changed after
  installing are kept; if nothing else differs, the original file is restored byte for byte.
- `rekh hook rewrite [--budget <N>] [--auto-allow]`: the hook itself. It reads the `PreToolUse` JSON on
  stdin and rewrites simple `cargo`, `dotnet`, `npm|pnpm|yarn`, `pytest`, `go`, `tsc`, `eslint`,
  `gradle`, `mvn` and `git status` commands (leading `VAR=value` assignments are kept). It also turns a
  plain `cat <file>` of a data, log or lock file (`.json .jsonl .ndjson .csv .tsv .log`, lockfiles) of at
  least 16 KB inside the working directory into `rekh read`; small files, flags, several arguments, globs
  and paths outside the working directory are left alone.

The hook only ever **asks**: a rewritten command is returned with `permissionDecision: "ask"`, so Claude
Code still confirms it. Everything else (other tools, interactive programs, pipes, `&&`/`;`, redirects,
`$(...)`, anything not on the list, and anything starting with `rekh`) gets no output at all, which
leaves Claude Code's normal permission handling untouched. Pass `--auto-allow` to skip the prompt for
rewritten commands only.

## Interactive shell (REPL)

```bash
rekh repl [--budget 4000] [--session <ID>]
```

The REPL keeps a session across turns and prints delta briefs, so repeated context is
elided. The session ID defaults to `repl-<pid>` unless `--session` or `REKH_SESSION` is
set. The prompt is `rekh> `.

### REPL commands

| Input | Action |
| --- | --- |
| `:budget <N>` | Set the token budget for later briefs. |
| `:json` | Toggle JSON output. |
| `:expand <handle\|file\|symbol>` | Print an expanded handle, file, or symbol. |
| `:help` | Show the special commands. |
| `:quit`, `:exit`, `quit`, `exit` | Leave the REPL. `Ctrl-C` and `Ctrl-D` also exit. |
| `search <query>` | Search code (routed to the `find` recipe). |
| `map` | Repo map and architecture (routed to the `explore` recipe). |
| any other text | Routed to the best matching recipe and returned as a brief. |

## Output examples

```bash
rekh run cargo test                 # parsed failures and a summary, not raw output
rekh brief "fix the login bug" --run "cargo test" --budget 2000
rekh search "parse config" --limit 5 --json
rekh expand h:9cd6ccec7e6b --lines 40:80
rekh impact PaymentService --depth 2
rekh remember "Use tokio runtime for IO" --tags architecture --importance 3
rekh recall "runtime"
```

## Development

```bash
cargo test --workspace                                   # default features
cargo test -p rekh-code --features cpp,kotlin,lsp       # optional grammars and LSP
cargo run -p rekh-cli -- --help
```

The `lsp` tests use a fake language server written in Python and skip themselves without `python3`.

The workspace has 17 crates under `crates/`:
- **`rekh-core`**: Core domain types, AST contracts, run reports, git diff parsing, and text normalization.
- **`rekh-store`**: SQLite database, schema migrations, and RAII `WorkspaceRollbackGuard`.
- **`rekh-pack`**: o200k token counter, submodular CELF knapsack context packing, secret redaction, and handle elision.
- **`rekh-vision`**: 64-bit dHash perceptual hashing, motion detection, tile grid snapping, and visual diffing.
- **`rekh-code`**: Tree-sitter AST parsing, symbol-addressed editing (`rekh edit`), type-shape closure, duplicate detection, code morphing, and test generation.
- **`rekh-data`**: Structured JSON/NDJSON/CSV/TSV/TOML/YAML shape inference, TOON encoding, and key-path diffing.
- **`rekh-index`**: Multi-threaded incremental symbol and file indexer.
- **`rekh-memory`**: Semantic and episodic memory store, auto-deduplication, and consolidation.
- **`rekh-read`**: Specialized syntax readers (OpenAPI, SQL DDL, Proto, Dockerfile, CI, lockfiles, stack traces) and factual `ask` query engine.
- **`rekh-recipes`**: Declarative task pipeline runner and intent router.
- **`rekh-search`**: BM25 lexical search and ripgrep integration with MMR reranking.
- **`rekh-web`**: Web document fetcher, DOM reduction, and SearXNG/Brave privacy search.
- **`rekh-shell`**: Command runner, multi-compiler error parsers, auto-healing (`heal`), transactional pipelines (`tx`), runtime tracing (`trace`), fuzzing (`fuzz-smoke`), and bisecting (`bisect`).
- **`rekh-brief`**: Context brief assembly, prefix-cache locking, and loop circuit breaking.
- **`rekh-daemon`**: Background Unix socket server for hot in-memory state and caching.
- **`rekh-cli`**: 50+ CLI subcommands, doctor diagnostics, shell completions, and interactive REPL.
- **`rekh-mcp`**: 43 Model Context Protocol tools across 4 profiles (`core`, `debug`, `refactor`, `full`) and meta-discovery tools.
