#!/usr/bin/env bash
# Performance probe for SPEC section 3, Rust vs the TypeScript CLI, on this machine's real sessions.
# Each case runs twice (two hyperfine invocations) so a reading can be checked against a second one.
#   scripts/bench.sh [--quick]
set -euo pipefail
cd "$(dirname "$0")/.."
RS=$PWD/target/release/continues
TS="node --no-warnings $HOME/cli-continues/dist/cli.js"
runs=${RUNS:-10}
[ "${1:-}" = "--quick" ] && runs=3

h() { hyperfine -N --style basic --warmup 1 --runs "$@" 2>&1 | grep -E "Wall Time|Memory" | sed 's/^ */    /'; }

echo "## --version"
for i in 1 2; do echo "  RS reading $i"; h "$runs" "$RS --version"; done
echo "  TS"; h 5 "$TS --version"

echo "## list --limit 5, index fresh"
$RS rebuild >/dev/null
for i in 1 2; do echo "  RS reading $i"; h "$runs" "$RS list --limit 5"; done
echo "  TS (its own 5-minute index)"; h 5 "$TS list --limit 5"

echo "## list --limit 5, index needs revalidation, files unchanged"
$RS rebuild >/dev/null
for i in 1 2; do echo "  RS reading $i"; CONTINUES_INDEX_TTL_MS=0 h "$runs" "$RS list --limit 5"; done

echo "## full rebuild"
for i in 1 2; do echo "  RS reading $i"; h 5 "$RS rebuild"; done
echo "  TS"; h 3 "$TS rebuild"

echo "## dst discovery only (uncached, full parse)"
for i in 1 2; do echo "  RS reading $i"; h 5 "$RS __oracle list --source dst"; done

echo "## binary size"
ls -l "$RS" | awk '{print "    " $5 " bytes"}'
