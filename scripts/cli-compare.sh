#!/usr/bin/env bash
# Compare text-class CLI output (ANSI stripped) and exit codes between TS and Rust.
#   scripts/cli-compare.sh '<args>' ['<args>' ...]
# Each argument is one argv string, evaluated by bash. Read-only commands only.
set -u
cd "$(dirname "$0")/.."
B=${BIN:-target/release/continues}
TS=${CONTINUES_TS:-$HOME/cli-continues}
strip() { sed -E 's/\x1b\[[0-9;]*m//g'; }
fail=0
for args in "$@"; do
  a=$(eval "$B $args" 2>&1 | strip; echo "exit=${PIPESTATUS[0]}")
  b=$(eval "node --no-warnings $TS/dist/cli.js $args" 2>&1 | strip; echo "exit=${PIPESTATUS[0]}")
  if [ "$a" == "$b" ]; then
    echo "SAME: $args"
  else
    fail=1
    echo "DIFF: $args"
    diff <(echo "$b") <(echo "$a") | head -${DIFF_LINES:-8}
  fi
done
exit $fail
