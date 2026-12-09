# continues-rs

A native Rust port of [`continues`](https://github.com/yigitkonur/cli-continues), the CLI that lets you
resume an AI coding session in the same tool or hand it off to a different one. It reads each tool's
session storage (read-only), builds a structured markdown handoff, and launches the target tool with it.

The port aims for byte-identical output with the TypeScript version (pinned in `tools/oracle/REF`) while
starting in about 1 ms instead of about 170 ms.

## Supported tools

Claude Code, Codex CLI, GitHub Copilot CLI, Gemini CLI, OpenCode, Factory Droid, Cursor AI, Amp, Kiro,
Crush, Cline, Roo Code, Kilo Code, Antigravity, Kimi CLI, Qwen Code, Pi, Oh My Pi, Devin CLI,
CommandCode, Grok, DeepSeek Harness, Antigravity CLI (`agy`) and Mistral Vibe (24 in total).

## Install

Requires a Rust toolchain (edition 2024).

```bash
scripts/install.sh              # release build, installs continues and cont into ~/.local/bin
scripts/install.sh --uninstall  # removes them again
```

The installer also links `cont-ts` to the TypeScript CLI (`~/cli-continues/dist/cli.js`) when it exists,
so both versions stay available side by side.

## Usage

```bash
cont                                   # interactive picker for sessions in the current directory
cont list                              # table of sessions (--json, --jsonl, --source, --limit)
cont resume <id>                       # resume natively, or pick a target tool
cont resume <id> --in gemini           # hand a session off to another tool
cont resume <id> --in codex -- --yolo  # forward flags to the target (mapped per tool)
cont claude 1                          # quick-resume the newest Claude Code session
cont inspect <id> --preset full        # parsing diagnostics for one session
cont dump all ./out --preset verbose   # export handoffs for every session
cont grep <term>                       # search session transcripts
cont scan | cont rebuild | cont doctor
```

Global options: `--preset minimal|standard|verbose|full`, `--config <path>` (`.continues.yml`),
`--no-chain`, `--all`, `--verbose`, `--debug`. Run `cont --help` or `cont <command> --help` for details.

Cross-tool handoffs write `.continues-handoff.md` into the session's working directory and keep a copy in
`~/.continues/contexts/<id>.md`.

## Session index

Sessions are cached in `~/.continues/index-v2/`. Within 30 seconds (`CONTINUES_INDEX_TTL_MS`) the cache is
served as is. After that each source is revalidated with a stat-only fingerprint of its storage and only
changed sources are parsed again. `cont rebuild` or `--rebuild` parses everything.

## Performance

Measured on one workstation with 5,378 local sessions across 24 tools (`scripts/bench.sh`, 2026-12-09,
two readings each, Node v26.13.1 for the TypeScript column):

| Operation | Rust | TypeScript |
|---|---|---|
| `--version` | 1.0 ms | 172 ms |
| `list --limit 5`, cached | 14 to 15 ms | 192 ms |
| `list --limit 5`, cache revalidated, no changes | 97 to 100 ms | n/a |
| full rebuild | 0.59 to 0.63 s, 119 MiB peak | 4.82 s, 548 MiB peak |
| release binary | 9.7 MB | n/a |

## Verification

Parity is checked against the TypeScript CLI on real local data rather than hand-written fixtures:

- `scripts/diff-real.sh list|handoffs [--source S]` compares session lists and handoff markdown.
- `scripts/cli-compare.sh '<args>' ...` compares command output (ANSI stripped) and exit codes.
- `scripts/inspect-compare.sh` compares `inspect` across all storage formats.
- `tools/fixtures/` builds synthetic homes for tools without local data (Roo Code, Kilo Code, Antigravity,
  including a fake Antigravity language server).
- `scripts/pty-smoke.py` drives the interactive picker in a pseudo-terminal.

Results, known differences and open items are in [`docs/PROGRESS.md`](docs/PROGRESS.md); the design and
the divergence register are in [`docs/SPEC.md`](docs/SPEC.md).

## Development

```bash
cargo build --release
cargo test
scripts/diff-real.sh list           # needs the TS reference checkout at ~/cli-continues (built dist/)
```

Session files are never modified; all parsers open storage read-only.
