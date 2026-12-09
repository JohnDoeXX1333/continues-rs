# Progress log

## 2026-10-31

- REF pinned: `~/cli-continues` commit `e67ffcb` (two commits on `feat/pi-omp-cmd-support`:
  `98f4401` short IDs + repo-root cwd, `e67ffcb` --no-tui, quick-resume tail args, dst preset,
  Devin NULL rows, logger to stderr, banner text). TS suite: 36 files, 1408 passed, 2 skipped.
- User decisions: divergence row 2 -> banner no longer advertises `cont <n>` (fixed in TS);
  row 3 -> quick-resume forwards tail args (fixed in TS); row 12 -> dst honors the preset (fixed in TS).
- Deviation from SPEC 5.1: one Cargo package (`continues`, lib + bin) instead of a 4-crate
  workspace; module boundaries are the same (`jscompat`, `core`, `parsers`, `cli`).
- Deviation from PLAN M0: the primary oracle is the real-data differential (`tools/oracle/oracle.mjs`
  against the built TS `dist` at REF), because the existing TS fixture tests replicate parser logic
  instead of running the parsers against a fake HOME. Fixture goldens for tools without local data
  (roo-code, kilo-code) come later.
- Oracle check: `node tools/oracle/oracle.mjs list` -> 5679 sessions, 5.26 s.

### Parsers verified against the oracle (real data, byte-identical)

Run 2026-10-31 at REF `09f37d3`, `scripts/diff-real.sh list` (all sources, one run) and
`scripts/diff-real.sh handoffs --source S` per source (standard preset).

| Source | list | handoffs | Notes |
|---|---|---|---|
| claude | 1118/1118 | 1120/1126 | the 6 misses are sessions written during the 20-min TS run (Last Active differs); rechecked alone |
| pi | 806 | 806 | |
| omp | 299 | 299 | |
| droid | 637 | 637 | TS bug fixed first: structured `todo_state` arrays (TS `09f37d3`) |
| dst | 692 | 693 | |
| devin | 593 | 593 | SQLite read sequentially (TS and Rust raced on WAL when run in parallel) |
| cursor | 488 | 488 | |
| grok | 463 | 463 | |
| opencode | 263 | 263 | |
| cmd | 210 | 210 | |
| amp | 31 | 31 | |
| codex | 24 | 24 | |
| kiro | 17 | 17 | |
| antigravity | 12 | 12 | offline path; live RPC verified separately (below) |
| cline | 5 | 5 | |
| copilot | 5 | 5 | |
| qwen-code | 4 | 4 | |
| crush, gemini, kimi | 1 each | 1 each | |
| total | 5670/5670, order equal | 5673 of 5679 | |

Synthetic fixtures (no local data), TS and Rust run with `HOME` pointed at the fixture:
- `tools/fixtures/cline-family.mjs`: cline 3, roo-code 4, kilo-code 4 (kilo.db with tool/file/retry/patch/
  subtask/compaction parts, seconds timestamps, project worktree fallback, task-dir vs DB precedence),
  list and handoffs byte-identical.
- `tools/fixtures/antigravity-home.mjs` + `tools/fixtures/language_server_fake.mjs` (self-signed HTTPS,
  csrf header checked): live summaries, steps, planner tool calls, trajectory tail, diff stats, brain
  `.resolved` artifacts, legacy code_tracker logs. 6/6 handoffs byte-identical.

Uncached discovery, all 5670 sessions: Rust 0.73 s / 0.81 s, TS oracle 8.65 s / 8.35 s (one machine,
background load present; formal bench pending).

- REF moved to `09f37d3` (droid structured todos fix). TS suite: 37 files, 1409 passed.
- Hook note: the destructive-command guard reads the word for SQL table clearing inside shell heredocs as a
  destructive command; Rust sources and docs are written with the file tools instead.

### CLI layer (2026-10-31)

Ported: Commander-compatible argv parsing (root options consumed anywhere, unknown options re-parsed by the
subcommand, `pick`/`resume` forwarding as operands then unknown flags then tail args), Commander help
formatting, `pick` (banner, star prompt, scope toggle, tool filter, session select, target select),
`list`/`ls`, `resume`/`r`, `scan`, `rebuild`, `dump`, `inspect`, `doctor`, `grep`, `hybrid`, the 22
quick-resume commands, all 12 forward-flag mappers, codex default `-c` args, inline/reference prompts,
`.continues-handoff.md` + `~/.continues/contexts/<id>.md`, and the index v2 cache (`src/index.rs`).

Verification (ANSI stripped, exit codes compared; `scripts/cli-compare.sh`, `scripts/inspect-compare.sh`):
- `--help` for root and all 12 command shapes: identical.
- 17 error paths (unknown option, excess/missing arguments, missing option value, mandatory `--packet`,
  invalid sources, session not found with suggestions, `--debug-prompt` without `--in`, `-V`): identical.
- `list` (table, `--json`, `--jsonl`, `--source`, `-n abc`, `-n -5`), `scan`: identical except sessions
  being written during the run.
- `resume --debug-prompt` inline and `--reference`, chdir failure text, both handoff files: identical
  (fixture HOME, `tools/fixtures/antigravity-home.mjs`).
- Forwarded flags: 105/105 identical `Command:` lines and warnings (15 targets x 7 flag sets).
- `dump` md (cursor, 40), json (dst, 30), `--preset verbose` md (devin, 20): identical trees.
- `inspect` full and compact for 18 sessions across all storage formats plus `--preset full` on a claude
  session with tool-results and subagents: identical.
- `grep`: identical on 7 queries. Divergence: TS cannot read files over V8's string limit (~512 MB) and
  skips them silently; Rust searches them (one 654 MB claude transcript here). TS also runs out of heap
  (4 GB) on `grep Cursor`; Rust finishes in 1.6 s / 812 MB with a line-streaming search.
- `doctor`: identical except the Build section (divergence #17).
- Indexed `list --jsonl` (TTL 0, incremental) equals a fresh full parse: 5684 sessions, same order.
- Stamp change detection (temp copy of pi sessions via `PI_CODING_AGENT_SESSION_DIR`, tree stamp): new file
  2 -> 3 sessions, appended file bytes 1496 -> 1606, removed file 3 -> 2, each picked up with TTL 0.
- Live: stub `gemini`/`codex` on PATH for handoff spawn (args, cwd, prompt bytes, child exit 3 mapped to
  `Command exited with code 3`), identical to TS; real `cont claude 1 -- --version` and
  `cont codex 1 -- --version` launched the native tools in the session cwd, exit 0.
- TUI (behavior class): `scripts/pty-smoke.py` drove banner, scope menu, session list and target menu in a
  130x40 PTY and cancelled with Esc, exit 0.

### Performance (scripts/bench.sh, 2026-10-31, two readings each)

| Metric | Target | Rust reading 1 / 2 | TS |
|---|---|---|---|
| `--version` | < 10 ms | 0.93 / 0.93 ms | 166 ms |
| `list --limit 5`, index fresh | < 30 ms | 15.3 / 15.0 ms | 190 ms (its 5-min index) |
| `list --limit 5`, revalidation, files unchanged | < 150 ms | 115 / 113 ms | n/a |
| full rebuild | < 1500 ms | 585 / 579 ms | 5093 ms |
| rebuild peak RSS | < 300 MB | 119 / 113 MB | 520 MB |
| dst discovery, full parse | < 800 ms | 402 / 409 ms | 3179-3268 ms (baseline) |
| binary size | < 25 MB | 9.7 MB | n/a |

Also hoisted the per-call regex builds in cline `first_xml_tag` and antigravity `port_flag` (cline 3, roo 4,
antigravity 12 handoffs rechecked identical).

Changes made to reach them: typed index records stored in final order (43 -> 15 ms warm list); stat-only
stamps for dst, claude, pi, omp, droid, grok, cursor, cmd, qwen-code, kiro, devin (162 -> 113 ms
revalidation); dst discovery streams zstd line by line instead of decompressing whole files (339 -> 119 MB
peak RSS; dst list parity rechecked 693/693).

### Install (2026-10-31)

`scripts/install.sh`: release build, `~/.local/bin/continues` plus `cont` symlink (ahead of `~/.bun/bin`
on PATH, so `cont` now runs Rust), TS kept as `cont-ts` -> `~/cli-continues/dist/cli.js`.
`scripts/install.sh --uninstall` removes the three entries and the TS `cont` takes over again.

### Not done / limits

- No cargo golden suites (SPEC V1-V5); verification is the differential harness above plus 6 unit tests.
- Antigravity live RPC verified only against `tools/fixtures/language_server_fake.mjs`, not the real IDE.
- Cross-tool launches verified with stub targets; no real agent was started with a handoff prompt.
- SIGINT outside a running child prints `Cancelled.` and exits 130 immediately (TS keeps running to the
  end of the command with exit code 130).
- `hybrid`: verified with stub `codex`/`devin` (success, sidekick exit 4, invalid packet, lead failure): output,
  exit codes, sidekick packet, redaction and credential env scrubbing identical to TS.

## 2026-11-14: Antigravity CLI (`agy`) and the shared conversation stores

Findings: `docs/extract/antigravity-agy-store.md` (raw probes of `agy` 1.5.6, both stores, one live
`agy -p` run in `/tmp/agy-scratch` with before/after `ls -la --time-style=full-iso` snapshots).

Decision: `agy` is its own source, not a launch mode of `antigravity`. It has its own store
(`~/.gemini/antigravity-cli`), binary and resume flag (`agy --conversation <id>`), its language server runs
inside the CLI process (no RPC discovery), and `agy --conversation <IDE id>` fails ("not found in any
store"), so IDE sessions cannot resume through it. Each store's index mirrors the other's conversations;
a conversation belongs to the store that holds `conversations/<id>.(db|pb)` or `brain/<id>/`, so mirrored
rows are never listed twice (532 ids appear in both indexes; 0 duplicates listed).

TS first (`~/cli-continues` branch `feat/agy-cli`, commit `f65dd04`, REF updated):
- 4 new tests in `src/__tests__/antigravity-parser.test.ts`, red before the change (`parseAgySessions is
  not a function`, missing `agy` adapter, IDE `.db` session without title/cwd), green after.
- Full suite: 37 files, 1501 passed, 2 skipped (`npx vitest run`, 2026-11-14). `tsc --noEmit` clean,
  biome clean except the pre-existing `doctor.ts` info.
- IDE extraction unchanged: old TS (09f37d3, temporary worktree) vs new on the 40 real IDE sessions: same
  ids, conversation/artifact/summary body identical in 40/40; 33 differ only in the overview, summary line
  and origin block (corrected titles, dates and `.db` paths).

Rust port (branch `feat/agy-cli`): `parse_agy`/`extract_agy`, IDE store summaries and `.db`
conversations in `src/parsers/antigravity.rs`, `agy` in the registry, `map_agy` in `src/forward.rs`,
`agy` -> sqlite in `inspect`.

Proof (2026-11-14):
- `scripts/diff-real.sh list|handoffs --source antigravity`: 40/40 and 40/40; `--source agy`: 501/501 and
  501/501, order equal. 424 of 501 `agy` handoffs carry a conversation; the other 77 have no indexed text
  (no title or preview in either index either).
- Fixture (`tools/fixtures/antigravity-home.mjs`, now with an IDE `.db` conversation, both summary proto
  files with mirrored rows, and a CLI full-text index with multibyte text): antigravity handoffs 7/7, agy
  list 2/2 and handoffs 2/2.
- CLI compare on the fixture HOME (ANSI stripped, exit codes): `list --rebuild`, `list --source agy`
  (table and `--json`), `resume legacy:proj:sess1 --in agy --debug-prompt` (inline and `--reference`),
  `resume 77777777 --in claude --debug-prompt`, the `Command:` line with forwarded flags
  (`continues resume legacy:proj:sess1 --in agy --dangerously-skip-permissions --model gemini-4 --mode plan
  --add-dir a --add-dir b --sandbox --effort high`), `resume 77777777` (`Command: agy --conversation …`),
  `agy 1`, `inspect`, `grep --source agy`: all identical.
- Stub `agy` on a temporary PATH, identical argv from TS and Rust: native `agy --conversation <id>
  --effort high` in the session cwd; handoff `agy --dangerously-skip-permissions --model gemini-4 -i <prompt>`.
- Live, IDE closed (no `language_server_*` process): the scratch session `f1019daf` is first in
  `cont list --source agy`; `cont agy 1` launched `agy`, whose log shows `Resuming conversation
  f1019daf-…`; conversation count 500 before and after.
- Revalidation with the new source: 128 / 124 ms (target < 150 ms); `agy` discovery about 28 ms.

Side effect of the live run: `agy` keeps at most 500 conversations. After the test session became the
501st, the next `agy` start removed the oldest CLI conversation, `86dcc412-…` ("Passport Image Data
Extraction", 2026-08-11): its `.db` and brain directory are gone, its index row remains. No backup existed.

Not done: discovery with the IDE open (needs the IDE running).

## 2026-12-09: Mistral Vibe (`vibe`)

Findings: `docs/extract/vibe-store.md` (vibe 3.2.1, 30 local sessions, read-only probes).

TS first (`~/cli-continues` branch `feat/agy-cli`, commit `e4c691a`, REF updated):
- `src/__tests__/vibe-parser.test.ts`: 5 tests, red before the parser existed (`Cannot find module
  '../parsers/vibe.js'`), green after. Full suite: 38 files, 1598 passed, 2 skipped (`npx vitest run`).
  `tsc --noEmit` clean, biome clean except the pre-existing `doctor.ts` info.

Rust port: `src/parsers/vibe.rs`, `vibe` in the registry, `map_vibe` in `src/forward.rs`, `vibe` -> binary
(directory-backed) in `inspect`.

Proof (2026-12-09):
- `scripts/diff-real.sh list --source vibe`: 30/30 (29 on the rerun; the 30th was touched by the live
  check and skipped as recent); `handoffs --source vibe`: 30/30 with presets standard, minimal and full.
- `scripts/diff-real.sh list` over every source: 5368 sessions, order equal, 0 mismatches.
- Fixture (`tools/fixtures/vibe-home.mjs`: journal deltas after the snapshot, failed effect, new-file
  write, process.start, unknown tool, multibyte text, title and branch, non-sessions): list 3/3,
  handoffs 3/3.
- CLI compare on the fixture HOME (ANSI stripped, exit codes): `list --rebuild`, `list --source vibe
  --json`, `resume cccccccc --in claude --debug-prompt` (inline and `--reference` into gemini), `resume
  bbbbbbbb --in vibe`, `resume aaaaaaaa --in codex --yolo`, `resume cccccccc` (`Command: vibe --resume
  cccccccc-…`), `vibe 2`, `inspect`, `grep --source vibe`, `--preset full dump vibe`: all identical.
- Stub `vibe` on a temporary PATH, identical argv from TS and Rust: native `vibe --resume <id> --trust`;
  handoff `vibe --auto-approve --model devstral --add-dir a --add-dir b <prompt>`.
- Live: `cont vibe 1` in a PTY (no prompt sent, Ctrl+C) started the real `vibe`, which updated
  `meta.json` of that session (`52c89810`) at launch; session count 30 before and after.
- Speed: `vibe` discovery 8 ms; revalidation with all 24 sources 96 / 94 ms (target < 150 ms).

Limits: subagent child sessions (`parent_session_id`) and `git_commit` are unverified (none locally).
The live check shows `vibe` opened the session, not that a further turn works.

### Benchmark rerun (scripts/bench.sh, 2026-12-09, commit 9c47f28, 24 sources, 5378 sessions)

Machine load average about 3 during the run. TS is `~/cli-continues` at `e4c691a` on Node v26.13.1.

| Metric | Target | Rust reading 1 / 2 | TS |
|---|---|---|---|
| `--version` | < 10 ms | 1.0 / 1.1 ms | 172 ms |
| `list --limit 5`, index fresh | < 30 ms | 14.7 / 14.4 ms | 192 ms (its 5-min index) |
| `list --limit 5`, revalidation, files unchanged | < 150 ms | 97 / 100 ms | n/a |
| full rebuild | < 1500 ms | 629 / 593 ms | 4821 ms |
| rebuild peak RSS | < 300 MB | 111 / 119 MiB | 548 MiB |
| dst discovery, full parse | < 800 ms | 434 / 401 ms | not rerun |
| binary size | < 25 MB | 9.74 MB | n/a |

The first rebuild reading was noisy (plus or minus 60 ms). Earlier revalidation readings for comparison:
113 to 115 ms on 2026-10-31 (22 sources, 5684 sessions) and 124 to 128 ms on 2026-11-14 (23 sources, with
501 `agy` conversations). The session set differs between runs (356 `agy` conversations were archived on
2026-11-14), so these are not a controlled comparison.
