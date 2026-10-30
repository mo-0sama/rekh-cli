#!/usr/bin/env bash
# eval/bench.sh: public benchmark of Scout against raw output (and repomix / aider when installed).
#
# For every task in eval/tasks.toml it prints a Markdown table with:
#   raw    tokens an agent would read without Scout (the task's naive files + naive command output)
#   scout  tokens in the Scout brief for the same task
#   facts  whether every expected key fact is present in the brief
# Tokens are o200k, counted by `scout` itself.
#
# Usage: eval/bench.sh [--out FILE] [--root DIR]
#   --out FILE   also write the Markdown table to FILE
#   --root DIR   workspace the tasks run against (default: the git root above engine/)
# Requires: jq.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ENGINE_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
ROOT_DIR="$(cd "${ENGINE_DIR}/.." && pwd)"
OUT_FILE=""

while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT_FILE="$2"; shift 2 ;;
    --root) ROOT_DIR="$2"; shift 2 ;;
    -h|--help) sed -n '2,13p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

command -v jq >/dev/null 2>&1 || { echo "bench.sh needs jq" >&2; exit 1; }

SCOUT_BIN="${ENGINE_DIR}/target/release/scout"
if [ ! -x "${SCOUT_BIN}" ]; then
  echo "Building scout (release)..." >&2
  (cd "${ENGINE_DIR}" && cargo build --release -q -p scout-cli)
fi

TASKS_TOML="${ENGINE_DIR}/eval/tasks.toml"
JSON="$("${SCOUT_BIN}" --root "${ROOT_DIR}" eval --tasks "${TASKS_TOML}" --json)"

TABLE="$(jq -r '
  def pct: (. * 10 | round) / 10;
  ["| Task | Recipe | Raw tokens | Scout tokens | Reduction | Facts |",
   "|---|---|---:|---:|---:|---|"] +
  [ .results[] |
    "| \(.id) | \(.recipe) | \(.naive_tokens) | \(.brief_tokens) | \(.reduction_pct | pct)% | " +
    (if .facts_met then "yes" else "NO: " + (.missing_facts | join(", ")) end) + " |" ] +
  ["| **median / total** | | | | **\(.median_reduction_pct | pct)%** | **\(.facts_met_count)/\(.total_tasks)** |"]
  | .[]' <<<"${JSON}")"

SUMMARY="$(jq -r '"Routing accuracy: \(.routing_correct_count)/\(.total_tasks) (\(.routing_accuracy_pct)%). Median token reduction: \(.median_reduction_pct * 10 | round / 10)%. Fact retention: \(.facts_met_count)/\(.total_tasks)."' <<<"${JSON}")"

# --- optional baselines -------------------------------------------------------------------
# A baseline runs only if the tool is installed AND `--help` mentions the flag we use,
# so a changed CLI is reported as skipped instead of producing a wrong number.
BASELINES=""

if command -v repomix >/dev/null 2>&1 && repomix --help 2>&1 | grep -q -- '--stdout'; then
  # Pack the same files the "raw" column reads, as repomix would hand them to an LLM.
  FILES="$(grep -E '^\s*"[^"]+\.(rs|cs|ts|tsx|js|py|go|toml|md)",?$' "${TASKS_TOML}" | tr -d ' ",' | sort -u | paste -sd, -)"
  if [ -n "${FILES}" ]; then
    RM_TOKENS="$(cd "${ROOT_DIR}" && repomix --include "${FILES}" --stdout --style plain 2>/dev/null | "${SCOUT_BIN}" tokens)"
    BASELINES+="- repomix (all naive files of every task, one pack): ${RM_TOKENS} tokens"$'\n'
  fi
else
  BASELINES+="- repomix: skipped (not installed, or no --stdout flag)"$'\n'
fi

if command -v aider >/dev/null 2>&1 && aider --help 2>&1 | grep -q -- '--show-repo-map'; then
  AIDER_TOKENS="$(cd "${ROOT_DIR}" && aider --show-repo-map --map-tokens 2000 --no-auto-commits 2>/dev/null | "${SCOUT_BIN}" tokens)"
  BASELINES+="- aider repo map (whole repo, --map-tokens 2000): ${AIDER_TOKENS} tokens"$'\n'
else
  BASELINES+="- aider: skipped (not installed, or no --show-repo-map flag)"$'\n'
fi

REPORT="$(printf '# Scout benchmark\n\n%s\n\n%s\n\nBaselines:\n%s' "${TABLE}" "${SUMMARY}" "${BASELINES}")"
printf '%s\n' "${REPORT}"
if [ -n "${OUT_FILE}" ]; then
  printf '%s\n' "${REPORT}" > "${OUT_FILE}"
fi
