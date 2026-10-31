# continues-rs: implementation plan

Companion to `docs/SPEC.md`. Milestones run in order; work inside a milestone can run in parallel where
noted. Each milestone ends with its proof commands passing, and the results are appended to
`docs/PROGRESS.md` (date, commit, commands, output summary) before the next one starts.

## M0. Pin the reference and build the oracle

Inputs: `~/cli-continues` working tree, SPEC sections 4 and 11.2.

1. Commit the pending TS fixes (dst short IDs, repo-root cwd matching) on `feat/pi-omp-cmd-support`.
   **Needs the user's OK** (commits in the TS repo are not authorized yet). Record the SHA in
   `tests/golden/REF`.
2. `tools/oracle/package.json` running `tsx` from `~/cli-continues/node_modules`; `tools/oracle/env.ts`
   sets `HOME`, `TZ=UTC`, `LANG=en_US.UTF-8`, freezes `Date.now`, and fixes mtimes.
3. Fixture factories for `pi`, `omp`, `cmd`, modeled on one real session file each (content replaced
   with synthetic text; no real prompts or paths committed).
4. Generators: `vectors.ts` (V1), `render.ts` (V2: `SessionContext` JSON plus markdown per preset),
   `parse.ts` (V3), `prompts.ts` (V4, 462 pairs x inline, reference, windows), `cli.ts` (V5 command
   outputs against the fixture HOME), `handoff.ts` (V6 single-session printer).
5. Antigravity RPC stub server with recorded responses.

Proof: `cd tools/oracle && npx tsx generate.ts` writes `tests/golden/**`; running it twice gives no
`git diff`. Golden count printed per layer.

## M1. Workspace and jscompat

1. Cargo workspace with `jscompat`, `core`, `parsers`, `cli`. Re-check crate versions (`cargo search`).
2. `jscompat`: UTF-16 string ops with lone-surrogate output, JS trim, `JsValue`, JSON parse and
   stringify (compact and indent 2), `ryu-js` numbers, `toLocaleString` en-US, `parseInt`, `toFixed`,
   `Math.round`, JS date parse and `toISOString`, path helpers.
3. Probe and record: Node `birthtime` on a filesystem without btime; match it.

Proof: `cargo test -p jscompat` green against every V1 vector, under `TZ=UTC` and `TZ=Europe/Berlin`.

## M2. Core: config, summarizer, renderer

1. Types (SPEC 5.4), config schema, presets, YAML discovery and merge, zod-equivalent validation.
2. `diff.rs`, `tool_summarizer.rs` (`SummaryCollector`, summary helpers, category limits),
   `tool_extraction.rs` (`extractAnthropicToolData`, thinking highlights).
3. `markdown.rs`: `generateHandoffMarkdown` with all sections and renderers.
4. Prompt builders (inline, reference, windows) and `getResumeCommand` display.

Proof: `cargo test -p core` with zero V2 golden diffs for every fixture and preset.

## M3. JSONL and JSON parsers (parallelizable per tool)

Order by usage on this machine: claude, droid, cursor, pi, omp, codex, grok, cmd, qwen-code, kimi,
gemini, amp, copilot, kiro, cline, roo-code, kilo-code (JSON path). Shared helpers (SPEC section 8)
first.

Proof: `cargo test -p parsers` with zero V3 diffs for these tools, and V4 diffs zero for every pair whose
source is done.

## M4. SQLite, zstd and binary parsers

opencode (SQLite and JSON tree), crush, kilo-code SQLite, devin, dst (zstd, fast path), antigravity
(offline brain artifacts, state protobuf, legacy files, live RPC against the stub).

Proof: zero V3 and V4 diffs for all 22 tools. `cargo test --workspace` green.

## M5. Index and non-interactive commands

1. Index v2 (SPEC section 7): cache units, strategies, revalidation, atomic writes, lock.
2. `list`, `scan`, `rebuild`, `dump`, `inspect` (including `--truncate`, `--write-md`), `grep`,
   `doctor`, quick-resume lookup.
3. `__oracle list` and `__oracle handoff` hidden commands.

Proof: V5 goldens for these commands pass; `scripts/diff-real.sh --list` shows the Rust session list
equal to TS `getAllSessions(true)` on real data (ignoring sessions changed in the last 10 minutes).

## M6. Resume, forwarding, hybrid

1. Argument pre-pass (SPEC 9.1), forward-flag specs and the 12 mappers, codex default args.
2. Native and cross-tool launch, `--debug-prompt`, `--reference`, signal handling, exit mapping.
3. `hybrid` with stub `codex` and `devin` scripts.

Proof: V5 goldens for `resume --debug-prompt` across all pairs; stub-binary tests check argv, cwd, stdin
and exit-code mapping for native, cross-tool and hybrid paths.

## M7. TUI

1. Probe `cliclack` and `inquire` for filtered autocomplete; pick one or write a crossterm widget.
2. Banner with Tab cycling, star prompt, picker screens, target selection, warnings countdown.
3. Resolve divergence rows 2 and 3 with the user before this milestone.

Proof: scripted PTY tests (`expectrl` or `rexpect`) walk every screen and check options, counts and the
final spawned command against a stub target; one manual run in a real terminal per screen, recorded in
PROGRESS.md as manual evidence.

## M8. Real-data differential and performance

1. `scripts/diff-real.sh` over all sessions: handoff prompts for every session into one other target,
   all four presets for a sample of 20 per source.
2. `scripts/bench.sh`: every target in SPEC section 3, two readings each.
3. Fix every mismatch at its cause, add a golden or vector that would have caught it, rerun.

Proof: diff report with zero mismatches (antigravity live fields excepted); bench report meeting all
targets.

## M9. Cutover

1. `scripts/install.sh`: release build, install `continues` and `cont` into `~/.local/bin`.
2. Replace the global npm-linked `cont` (`~/.bun/bin/cont` points at `~/cli-continues/dist/cli.js`).
   **Needs the user's OK.** Keep the TS build reachable as `cont-ts` for a fallback period.
3. Live checks on real data: `cont list`, `cont` picker in a repo subdirectory with dst sessions,
   native resume and one handoff each for claude, codex, devin, dst and cmd (as done for TS on
   2026-10-31), antigravity live context with the IDE running.

Proof: the live check list in PROGRESS.md with commands, dates and outcomes.

## Open questions for the user

1. OK to commit the pending TS fixes in `~/cli-continues` to pin `REF` (M0 step 1)?
2. Divergence row 2: implement `cont <n>` or drop it from the banner?
3. Divergence row 3: should quick-resume forward args after `--`, or should the help text change?
4. Divergence row 12: keep dst's hardcoded 4 recent messages, or fix dst to honor the preset in TS first?
