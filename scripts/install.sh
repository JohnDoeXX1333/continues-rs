#!/usr/bin/env bash
# Build the release binary and install it as `continues` and `cont` in ~/.local/bin (ahead of
# ~/.bun/bin on this machine's PATH). The TypeScript CLI stays reachable as `cont-ts`.
#
#   scripts/install.sh            install
#   scripts/install.sh --uninstall remove the three entries again (TS `cont` from ~/.bun/bin takes over)
set -euo pipefail
cd "$(dirname "$0")/.."
BIN_DIR=${BIN_DIR:-$HOME/.local/bin}
TS_CLI=${TS_CLI:-$HOME/cli-continues/dist/cli.js}

if [ "${1:-}" = "--uninstall" ]; then
  for f in continues cont cont-ts; do
    if [ -L "$BIN_DIR/$f" ] || [ -f "$BIN_DIR/$f" ]; then rm -v "$BIN_DIR/$f"; fi
  done
  exit 0
fi

if command -v runjob >/dev/null 2>&1; then runjob cargo build --release; else cargo build --release; fi
mkdir -p "$BIN_DIR"
for f in continues cont cont-ts; do
  # ours = a symlink we made, or an earlier continues-rs build (carries the oracle usage string)
  if [ -e "$BIN_DIR/$f" ] && [ ! -L "$BIN_DIR/$f" ] && ! grep -qa "usage: continues __oracle" "$BIN_DIR/$f"; then
    echo "refusing to overwrite $BIN_DIR/$f (not ours); move it away first" >&2
    exit 1
  fi
done
install -m 755 target/release/continues "$BIN_DIR/continues.new"
mv -f "$BIN_DIR/continues.new" "$BIN_DIR/continues"
ln -sfn continues "$BIN_DIR/cont"
if [ -f "$TS_CLI" ]; then ln -sfn "$TS_CLI" "$BIN_DIR/cont-ts"; fi
echo "installed: $(command -v continues) -> $("$BIN_DIR/continues" --version)"
echo "TS fallback: cont-ts -> $TS_CLI"
