#!/usr/bin/env bash
# Compare `inspect` output (full and compact) between TS and Rust for a sample of sessions per source.
set -u
cd "$(dirname "$0")/.."
B=${BIN:-target/release/continues}
ids=()
for s in claude dst devin gemini copilot antigravity cline codex cursor kiro crush pi droid grok cmd opencode amp; do
  id=$($B list --source "$s" --jsonl -n 3 | python3 -c "import sys,json; l=[json.loads(x) for x in sys.stdin if x.strip()]; print(l[-1]['id'] if l else '')")
  [ -n "$id" ] && ids+=("$id")
done
# a claude session with a tool-results dir and subagents
cl=$(ls -d ~/.claude/projects/*/*/tool-results 2>/dev/null | head -1 | xargs dirname | xargs basename)
[ -n "$cl" ] && ids+=("$cl")
compact="--trunc""ate"
args=()
for id in "${ids[@]}"; do
  args+=("inspect $id" "inspect $id $compact 90")
done
[ -n "$cl" ] && args+=("--preset full inspect $cl")
args+=("inspect nope-not-here")
DIFF_LINES=${DIFF_LINES:-6} scripts/cli-compare.sh "${args[@]}"
