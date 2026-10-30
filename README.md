# Scout

Scout is a deterministic command-line tool (`scout`) that does the mechanical work
for an LLM coding agent: it runs commands, parses their errors, searches and maps
code, fetches web docs, and keeps memories, then returns compact output that fits a
token budget. It is the "shell" for the engine: a one-shot CLI, an interactive REPL,
and an MCP server.

## Build and install

```bash
cargo build --release          # binary: target/release/scout
cargo install --path crates/scout-cli   # or install `scout` onto your PATH
```

## Global options

These work on every command:

| Option | Description |
| --- | --- |
| `--root <ROOT>` | Workspace root. Default: nearest git root above the current directory. |
| `--store <STORE>` | Custom `.scout` store directory. Also settable with `SCOUT_STORE`. |
| `--json` | Machine-readable JSON output. |
| `--json-fields <a,b,...>` | Only emit the listed JSON fields. Default: `all`. |
| `-h, --help` / `-V, --version` | Help and version. |

## Where state lives

- **Store:** `.scout/` in the workspace root holds the file index, cached command
  results, memories, and content-addressed (zstd) output blobs. It is git-ignored.
- **Worktrees:** a git worktree resolves to the main repository's `.scout/`.
- **Environment variables:**
  - `SCOUT_STORE`: store directory override.
  - `SCOUT_HOME`: parent directory for a store (`<SCOUT_HOME>/.scout`).
  - `SCOUT_SESSION`: default session ID for `run`, `test`, `brief`, `repl`, and `recipe run`.
  - `SCOUT_SEARXNG_URL`: SearXNG instance for `web search`.
  - `SCOUT_BRAVE_API_KEY`: Brave Search API key for `web search`.

## Commands

### Run and test

**`scout run <command...>`** runs a shell command and reports parsed errors, failing
tests, and a short summary instead of raw output.

| Option | Default | Description |
| --- | --- | --- |
| `--budget <N>` | `800` | Token budget for the report. |
| `--timeout <SEC>` | `600` | Kill the process group after this many seconds. |
| `--no-cache` | off | Run even if an identical workspace state has a cached result. |
| `--impact` | off | Run only the tests affected by uncommitted changes. |
| `--allow-unsafe` | off | Skip the destructive-command guard. |
| `--session <ID>` | | Session for turn tracking and runbooks. |

The exit status mirrors the command's status (so `scout run cargo test && ...` works).
A timeout exits with `124`, like `timeout(1)`.

Parsers recognize: `cargo`, ORM tools, `dotnet`, `docker`, `terraform`, JVM build tools,
`clang`, `tsc`, `eslint`, `jest`, `pytest`, `go`, and `git status`. Any other output
falls back to a generic summary.

**`scout test [args...]`** auto-detects the project's test runner (`cargo test`,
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

**`scout brief <task>`** gathers everything relevant to a task and emits one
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
| `--timeout`, `--no-cache`, `--allow-unsafe` | | Same as `run`. |

### Text tools

**`scout pack [FILE]`** compresses a file or stdin to fit a token budget.
Options: `--budget` (default `1000`), `--redact-secrets` (removes API keys, private
certificates, JWTs, AWS credentials, and passwords).

**`scout tokens [FILE]`** counts o200k tokens in a file or stdin.

**`scout expand <HANDLE>`** prints the full content behind an expand handle such as
`h:9cd6ccec7e6b`, which Briefs emit in place of large outputs.

| Option | Description |
| --- | --- |
| `--lines <N:M>` | 1-based inclusive range: `40:80`, `40:`, or `:80`. |
| `--grep <REGEX>` | Only matching lines, with line numbers. |

**`scout web fetch <URL>`** fetches a page and extracts clean Markdown, reduced to a
budget. Options: `--query <Q>` to focus the extraction, `--budget` (default `1200`).

**`scout web search <QUERY>`** searches with a privacy-respecting provider (SearXNG or
Brave; see environment variables) and fetches the top results.
Options: `--fetch <N>` (default `3`), `--budget` (default `2000`).

### Code index and search

**`scout index`** updates or inspects the repository file index.

**`scout search <QUERY>`** runs hybrid search: BM25 lexical, exact matching, and MMR
reranking.

| Option | Default | Description |
| --- | --- | --- |
| `--limit <N>` | `20` | Maximum results. |
| `--budget <N>` | `1500` | Token budget. |
| `--regex` | off | Treat the query as a regex. |
| `--semantic` | off | Enable conceptual/semantic query expansion. |
| `--scope <NAME\|PATH>` | | Limit to a sub-project or path prefix. |

**`scout map`** emits a PageRank repo map under a token budget.
Options: `--budget` (default `2000`), `--focus <PATH>`, `--contracts`, `--scope`.

**`scout projects`** lists sub-projects detected in a multi-root workspace.

### Code analysis

**`scout slice <FILE:LINE>`** computes a static program slice around a bug location.
Backward slices (default) show the lines that cause the value; `--forward` shows
downstream dataflow. Options: `--var <NAME>` to slice on one variable, `--callers` to
include one-hop caller sites.

**`scout impact <SYMBOL|FILE>`** runs a transitive blast-radius analysis.
Options: `--depth` (default `3`), `--budget` (default `1500`).

**`scout graph scc`** detects strongly connected components (Tarjan).
**`scout graph cycles`** reports circular dependencies and a suggested topological order.

**`scout contracts <FILE|SYMBOL>`** lists symbolic contracts, panic sites, and guard
annotations.

**`scout regression [--trace <FILE>]`** correlates a failure (stack trace or log file
passed with `--trace`) with recent diffs to find likely culprits.

**`scout patch apply <FILE> <DIFF>`** applies a unified diff or replacement hunk to a
file, verifying scope.
Options: `--validate-ast` (check syntax before writing), `--force` (apply even when the
language grammar is unsupported).

**`scout merge [FILE]`** performs a 3-way AST merge. It merges non-overlapping symbol
additions and resolves git conflicts in place. Use `--base`, `--ours`, `--theirs` for an
explicit 3-way merge, and `-o <OUTPUT>` to write elsewhere.

### Memory

**`scout remember <CONTENT>`** stores a memory with automatic deduplication.
Options: `--kind` (default `semantic`), `--importance` (default `1`), `--scope`
(default `workspace`), `--tags a,b`, `--key <KEY>`.

**`scout recall <QUERY>`** returns relevant memories, scored by BM25, recency, and
importance. Options: `--limit` (default `8`), `--budget` (default `500`), `--scope`,
`--kind`.

**`scout memory consolidate`** merges old episodic memories into semantic ones and
prunes dead entries.

### Recipes

Recipes are declarative task pipelines. Scout routes free-text tasks to a recipe
automatically.

**`scout recipe list`** lists built-in, global, and workspace recipes:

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

**`scout recipe run <NAME> [TASK]`** runs one recipe. Options: `--budget` (default
`4000`), `--session <ID>`.

### Daemon, MCP, and evaluation

**`scout daemon start [--foreground]`** starts the background daemon (in the
background by default). **`scout daemon stop`** stops it. **`scout daemon status`**
reports whether it is running.

**`scout mcp`** runs Scout as a Model Context Protocol server over stdio.

**`scout eval`** measures token savings and fact retention across tasks in a TOML
file. Options: `--tasks <FILE>` (default `eval/tasks.toml`), `--budget` (default `2000`).
The `eval/` directory also holds routing test sets (`routing*.toml`).

## Interactive shell (REPL)

```bash
scout repl [--budget 4000] [--session <ID>]
```

The REPL keeps a session across turns and prints delta briefs, so repeated context is
elided. The session ID defaults to `repl-<pid>` unless `--session` or `SCOUT_SESSION` is
set. The prompt is `scout> `.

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
scout run cargo test                 # parsed failures and a summary, not raw output
scout brief "fix the login bug" --run "cargo test" --budget 2000
scout search "parse config" --limit 5 --json
scout expand h:9cd6ccec7e6b --lines 40:80
scout impact PaymentService --depth 2
scout remember "Use tokio runtime for IO" --tags architecture --importance 3
scout recall "runtime"
```

## Development

```bash
cargo test --workspace   # all crates
cargo run -p scout-cli -- --help
```

The workspace has 14 crates under `crates/`. The CLI is `scout-cli`; the shell
runner and error parsers are `scout-shell`.
