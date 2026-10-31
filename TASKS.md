# Scout CLI — Task List (for an external AI coding agent)

> **Created:** 2026-10-30. **Scope:** `engine/` (Rust workspace, binary `scout`, crate `scout-cli`).
> **Goal:** make `scout` ready to publish on GitHub, cut more tokens, and make routing and retrieval smarter.
> Work the tasks in order. Tick `[x]` when a task's **Accept** criteria are met.

## 0. Ground rules

- Work only inside `engine/`, except T1-1 and T1-2 (repo, CI), which may touch the repo root `.github/`.
- **Never commit or push** unless the user asks.
- Do not touch `web/**`, `src/**` (C# AgentForge), or `tests/**` at the repo root.
- **Every number you write must come from a command you ran.** A missed target is written **FAILED (reason)**.
  A lower honest number is a success; an inflated one is a failure.
- **Green gate after every task:**
  `cd engine && cargo test -q && cargo clippy -q --all-targets -- -D warnings && cargo build --release`
- Record evidence (commands and output) per task in `engine/eval/RESULTS.md`, under a section named for the task ID.
  Create the file if it is missing.
- Keep `engine/README.md` accurate. When a task adds a command or flag, document it there in the existing style.
  Verify the docs against `scout <cmd> --help`.
- Match the surrounding code style. The CLI uses `clap` derive in `crates/scout-cli/src/main.rs`, and every new
  command needs `--json` support through the existing global flags.

## 1. Current state (updated 2026-10-30, after the review round)

- Commands: `run test brief pack tokens expand index search map projects mcp daemon remember recall memory web
  recipe repl eval slice impact graph patch contracts regression merge completions man doctor hook outline
  diff history`. There are 17 MCP tools in `crates/scout-mcp`.
- Measured (`eval/RESULTS.md`): median token reduction 76%, fact retention **14/15**
  (`project-detection` open), eval routing 15/15, blind-3 routing 23/30 (76.7%). Default release binary
  37,011,744 bytes.
- Resolved since the first version of this file: LICENSE, Rust CI, release workflow, completions/man,
  doctor, config files, benchmark script, hook mode, outline, read dedup, delta run, compact format, diff,
  routing fallback, git-aware search, history, six more languages, optional LSP.
- Still open: see section 4 (Windows build, `project-detection` retrieval, workflows never run on
  GitHub, `OWNER` placeholder, LSP gaps).

## 2. Tasks

### T1 — Ship-ready on GitHub

- [x] **T1-1 License and repo readiness.**
  - Add `engine/LICENSE` with the MIT text, matching `license = "MIT"` in `engine/Cargo.toml`.
  - Add `repository`, `description`, `keywords`, and `categories` to `[workspace.package]`.
  - **Do not** create a GitHub repo, move directories, or run `git add` yourself. List the exact commands for the
    user in your final reply.
  - **Accept:** `cargo package -p scout-cli --list` runs without metadata warnings.

- [x] **T1-2 Rust CI.**
  - Add a `engine` job to `.github/workflows/ci.yml` with `working-directory: engine`.
  - Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and
    `cargo build --release` on ubuntu, macos, and windows.
  - Cache with `Swatinem/rust-cache`. Pin action versions.
  - **Accept:** the workflow parses (`actionlint`, if available). The jobs run locally where possible (for
    example `cargo fmt --check` passes).

- [x] **T1-3 Release binaries.**
  - Add a tag-triggered release workflow (cargo-dist, or a matrix build plus `softprops/action-gh-release`).
  - Targets: x86_64/aarch64 Linux, x86_64/aarch64 macOS, x86_64 Windows.
  - Publish archives with SHA-256 checksums, and an `install.sh` that downloads the right archive and verifies its
    checksum.
  - **Accept:** `install.sh` passes `shellcheck`. Document how to cut a release in README.

- [x] **T1-4 `scout completions <bash|zsh|fish|powershell>` and `scout man`.**
  - Use `clap_complete` and `clap_mangen`.
  - **Accept:** the completion output for each shell is non-empty, and an integration test checks that `zsh`
    output contains `brief`.

- [x] **T1-5 `scout doctor`.**
  - Report: workspace root, store path and size, index freshness (files indexed and age), daemon status,
    `SCOUT_SEARXNG_URL`/`SCOUT_BRAVE_API_KEY` presence (never print values), supported grammars, and git
    availability.
  - Each failing check prints a one-line fix.
  - Exit code 0 when everything is OK, 1 on any failure. Support `--json`.
  - **Accept:** a test covers a healthy temp repo and a missing-index case.

- [x] **T1-6 Config file and ignore file.**
  - Read `scout.toml` from the workspace root, with keys `[budgets]` (per-command defaults),
    `[recipes] dirs = [...]`, and `[index] ignore = [...]`.
  - Honor `.scoutignore` (gitignore syntax via the `ignore` crate) in indexing and search.
  - Precedence: CLI flag > env var > `scout.toml` > built-in default.
  - **Accept:** tests prove the precedence order and that an ignored file is absent from `search` results.

- [x] **T1-7 Public benchmark.**
  - Add `eval/bench.sh` that runs the tasks in `eval/tasks.toml` four ways: raw (`cat` plus raw command output),
    `scout`, `repomix` (if installed), and aider's repo map (if installed). Skip tools that are missing and say so.
  - Write a table of tokens (o200k) and fact retention to RESULTS.md.
  - Put only the measured numbers in the README.
  - **Accept:** the script runs end to end with at least raw vs. `scout`.

### T2 — Cut more tokens

- [x] **T2-1 Agent hook mode (highest priority in T2).**
  - Add `scout hook install --claude-code` (plus `--print` to only show the config) that writes a Claude Code
    `PreToolUse` hook for `Bash`.
  - The hook command `scout hook rewrite` reads the hook JSON on stdin. It rewrites matching commands to
    `scout run --budget <N> -- <cmd>`.
  - Commands to rewrite: `cargo (build|test|check|clippy)`, `dotnet (build|test)`, `npm|pnpm|yarn (test|run build)`,
    `pytest`, `go (build|test)`, `tsc`, `eslint`, `gradle`, `mvn`, `git status`.
  - Pass everything else through untouched: interactive commands, pipes into other tools, commands already
    starting with `scout`.
  - Add `scout hook uninstall`. Never overwrite unrelated hooks in the settings file; merge with them.
  - Follow Claude Code's documented hook input/output format. Look it up; don't guess.
  - **Accept:**
    - Unit tests for the rewrite allow-list and pass-through cases.
    - An integration test feeds sample hook JSON and checks the output.
    - Install then uninstall leaves the settings file byte-identical.

- [x] **T2-2 `scout outline <file|dir>`.**
  - Show signatures only, with an `[h:…]` expand handle per folded body. Reuse `skeleton` and
    `elastic_fold_file`, and store bodies in the blob store like briefs do.
  - Add a `--budget` option (default 1500), and directory mode that ranks files by PageRank.
  - Add MCP tool `scout_outline`.
  - **Accept:**
    - Golden test on the existing fixtures.
    - Tokens of `outline` vs. raw file content are measured on 5 real files and reported.

- [x] **T2-3 Read dedup across turns.**
  - With `--session`, `expand` and `outline` return `unchanged since turn N [h:…]` when the content hash equals
    what the session already saw. Reuse the session tables used by `BriefSnapshot`.
  - **Accept:** a test calls `expand` twice in one session (the second call is short), then changes the file
    (full output again).

- [x] **T2-4 Delta `run` output.**
  - With `--session`, a re-run of the same command reports diagnostics as `new`, `fixed`, and `still failing`.
    Key them by Drain signature plus file. Unchanged diagnostics collapse to a count.
  - **Accept:** a test with a temp Cargo crate: fail, partially fix, re-run. The output shows the correct groups
    and uses fewer tokens than the first run.

- [x] **T2-5 `--format compact` (global).**
  - A terse renderer next to `render_markdown`: no markdown decoration, each path printed once per group,
    short section labels.
  - Must keep every handle and every diagnostic.
  - **Accept:** `scout eval` with compact vs. markdown. Report the median token change. Fact retention must not drop.

- [x] **T2-6 `scout diff [rev]`.**
  - A symbol-level change summary (added, removed, and modified functions/types, with caller counts from
    `impact`) under `--budget` (default 1200). Default rev is the working tree vs. `HEAD`.
  - Reuse `parse_git_diff_text`.
  - **Accept:** a temp git repo test covering added, removed, and modified functions.

### T3 — Smarter

- [x] **T3-1 Routing kNN fallback (fixes the FAILED 68% blind score).**
  1. **Before changing anything:** create `eval/routing_blind3.toml` with 30 new phrasings, written **without
     reading** `route.rs` exemplars. Record `shasum -a 256` of `route.rs` and of the blind file, with a timestamp.
  2. Add a BM25 kNN fallback over recipe exemplars in `route_intent`, used when no rule fires with confidence.
     When the top two recipes score within a margin, run a merged brief instead of the empty "ambiguous" stub.
  3. Keep `routing_leakage.rs` passing. Do not add blind-set phrases to the rules.
  4. Score blind-3 once after the change.
  - **Accept:** blind-3 ≥ 75% (else FAILED with the number). `scout eval` routing stays 15/15.

- [x] **T3-2 Git-aware search.**
  - Add `search --changed` (uncommitted files) and `search --since <rev>` (files changed since rev), both
    filtering results to those files. Also add the options to MCP `scout_search`.
  - **Accept:** a temp git repo test for both flags, and for a non-git workspace (clear error).

- [x] **T3-3 `scout history <symbol|file:line>`.**
  - A compact history: the last N commits that touched the symbol (`git log -L` on the symbol's line range from
    the index), showing author, date, subject, and a ±3-line hunk, under `--budget` (default 1000).
  - Add MCP tool `scout_history`.
  - **Accept:** a temp repo test with 3 commits on one function and 1 on another: only the 3 appear.

- [x] **T3-4 More languages: Java and C/C++ first, then Kotlin, Ruby, PHP.** (C++ and Kotlin are behind features: each added > 3 MB.)
  - For each: add the grammar crate to the workspace, and support symbols, skeleton, folding, contracts, and slice
    where the existing traits allow.
  - Add fixtures and golden tests in `scout-code/tests/golden_tests.rs`.
  - Report the release binary size after each language. If it grows by more than 3 MB per language, put that
    language behind a Cargo feature.
  - **Accept:** golden tests per language. `map` and `search` work on a sample project.

- [x] **T3-5 Optional LSP precision (stretch; do last).** (PARTIAL: `impact` only, direct callers only, fake-server tests only; not the `find` recipe. See section 4.)
  - Behind a Cargo feature `lsp` (off by default). When enabled and a server for the language is on `PATH`,
    use `textDocument/definition` and `textDocument/references` in `impact` and the `find` recipe. Fall back to
    tree-sitter on any error or after a 2 s timeout.
  - **Accept:** the default build is unchanged in size. A test with a fake LSP server exercises the fallback path.

## 3. Definition of done

- The green gate passes after the last task.
- Every box is ticked or marked **FAILED / DROPPED (reason)** in this file.
- `eval/RESULTS.md` has evidence for each task. Every number in `README.md` appears there.
- `README.md` documents every new command and flag. `scout <cmd> --help` matches it.
- Final reply to the user:
  - what changed per task
  - anything FAILED
  - files changed outside `engine/` (expected: only `.github/workflows/*`)
  - a proposed commit split; no commits unless asked

## 4. Review findings and outcomes (review 2026-10-30)

Evidence for every item is in `eval/RESULTS.md` under the same ID.

### R — Fixes to ticked tasks

- [x] **R0 Green gate.** `cargo fmt --check` was failing (CI would have been red); fixed. Final: fmt, clippy
  (default and all features) clean; 221 tests pass (default), 61 `scout-code` and 45 `scout-cli` with
  `cpp,kotlin,lsp`.
- [x] **R1 (critical) The hook must never auto-approve commands.** It returned `permissionDecision: "allow"` for
  every input, including `rm -rf ./build` and non-Bash tools. Now: no output when it has no opinion; rewrites
  return `"ask"`; `"allow"` only with `--auto-allow`.
- [x] **R2 Hook uninstall keeps user settings.** Removes only Scout's entry; restores original bytes when
  nothing else changed; `install` refuses a settings file that is not valid JSON.
- [x] **R3 Hook polish.** Budget is written into the settings; `VAR=value` prefixes kept; chained, piped,
  redirected and substituted commands pass through.
- [x] **R4 Evidence log corrected** (T1-7, T2-1, T2-2, T3-1 entries). The T3-1 freeze mtime discrepancy is
  recorded as unexplained.
- [x] **R5 Benchmark.** `eval/bench.sh` prints the per-task raw vs Scout table. **repomix and aider baselines are
  implemented but unmeasured (not installed here).**
- [x] **R6 Fact retention 13/15 -> 14/15.** `git-changes` fixed by two general changes (diff-aware compression,
  reserving fixed overhead in the recipe budget). **`project-detection` is still FAILED (open).**
- [x] **R7 Release workflow fixed** (retired `macos-13`, pinned `cross`, dry-run mode, `cpp,kotlin` features).
  **Never run on GitHub.**
- [x] **R8 Windows.** Finding: the engine does not build on Windows (daemon uses Unix sockets). Windows removed
  from CI, release and `install.sh` instead of shipping a red job.

### Remaining work

- [ ] **W1 Windows support.** Replace the daemon's `UnixStream`/`UnixListener`/`libc::poll` transport (named
  pipes or loopback TCP) behind the `EngineService` trait, then re-add Windows to `ci.yml`, `release.yml` and
  `install.sh`. `scout eval` also runs naive commands via `sh -c`.
- [ ] **W2 First real CI run.** Push to GitHub and confirm the `engine` job is green on ubuntu and macos, then run
  the release workflow once with `dry_run` and once on a test tag in a fork, and check `install.sh` against
  those assets.
- [ ] **W3 Replace the `OWNER` placeholder** in `engine/Cargo.toml` (`repository`) and the README install
  example with the real GitHub owner/repo.
- [ ] **W4 `project-detection` retrieval.** Add a path-aware ranking boost (query word stems vs file and crate
  names, e.g. "detection" ~ `detect.rs`, "scout-recipes" ~ `crates/scout-recipes`); do not edit `tasks.toml`.
- [ ] **W5 Measure the repomix and aider baselines** by running `eval/bench.sh` on a machine that has them.
- [ ] **W6 LSP gaps.** Add definition lookup to the `find` recipe, refine transitive callers, and try a real
  language server (rust-analyzer, gopls, clangd). Real servers often need more than the 2 s default to index.
- [ ] **W7 `scout history` robustness.** Resolve ambiguous symbol names interactively or by `--path`, and
  re-resolve line ranges against the working tree when the index is stale.

## 5. Scout Pro round (2026-10-31)

- [x] Review fixes F1-F10 (9 fixed, F9 stemmer reverted; see RESULTS.md "Review fixes")
- [x] P1 `scout data` (detect, shape, TOON/CSV/JSON auto, jq subset, sampling, dedup), `scout_data`
- [x] P2 `scout read` (code, data, lockfiles, markdown, logs, stack traces, refusals, bidi warning), `scout_read`, hook `cat` offer
- [x] P3 `scout changes` (lockfile diffs, generated/vendored, format-only, moves, risk ranking, commit draft), `scout_changes`
- [x] P4 Arabic (normalizer, stemmer, tokenizer, routing, web sentences, frozen blind set, index rebuild marker)
- [x] P5 compact `--json`, opt-in MCP `structuredContent`, script-aware token estimate
- [x] P6 `scout ask` (definition, references, tests, history, row counts; English and Arabic), `scout_ask`

Open:

- [ ] **W8** Routing stemmer fix (finding 9) needs a fresh frozen blind set before it can be judged; blind-3 is
  now spent for tuning. Candidate fix saved in the session scratchpad (`route.fixed.rs`).
- [ ] **W9** `test_shadow_runner_warm_hit_in_recipe_executor` fails intermittently under load (30 ms wall-clock
  bound). Make it measure work, not time, or widen the bound deliberately.
- [ ] **W10** Commit `eval/routing_blind3.toml` and `eval/routing_arabic.toml` (both untracked; blind-3 was
  already lost once).
- [ ] **W11** Arabic routing is 23/30; seven failures listed in RESULTS.md. Collect a second Arabic set before
  tuning, and test with real Arabic-speaking users' phrasing, not translations.
- [ ] **W12** Benchmark the data features on real files (a production API dump, a real CI log), not fixtures.
- [ ] **W13** Handle-telemetry inlining, YAML input, full jq, more `scout ask` intents.
