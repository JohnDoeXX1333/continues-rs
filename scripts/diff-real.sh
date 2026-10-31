#!/usr/bin/env bash
# Differential check against the TS oracle on this machine's real sessions (read-only).
#   scripts/diff-real.sh list [--source s]
#   scripts/diff-real.sh handoffs [--source s] [--preset p] [--limit n]
# TS and Rust run one after the other: concurrent readers raced on WAL-mode SQLite stores.
set -euo pipefail
cd "$(dirname "$0")/.."
mode=$1
shift
out=${OUT:-target/diff}
mkdir -p "$out"
chmod 700 "$out"
if [ -z "${BIN:-}" ]; then
  cargo build -q --release
  bin=target/release/continues
else
  bin=$BIN
fi
node --no-warnings tools/oracle/oracle.mjs "$mode" "$@" >"$out/ts.$mode.jsonl"
"$bin" __oracle "$mode" "$@" >"$out/rs.$mode.jsonl"
python3 tools/compare.py "$mode" "$out/ts.$mode.jsonl" "$out/rs.$mode.jsonl"
