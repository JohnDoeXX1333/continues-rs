## Port-relevant findings (decide before porting)

1. **`--no-tui` has no effect.** Commander stores `--no-tui` as `tui`, but every check reads `noTui`: `/home/coder/cli-continues/src/cli.ts:155,196`, `/home/coder/cli-continues/src/commands/pick.ts:33`, `/home/coder/cli-continues/src/commands/resume-cmd.ts:29,87`. A Commander 14 parse check in node produced `options seen by action: {"tui":false}`.
2. **`cont <n>` is not implemented.** Only `<tool> [n]` exists. `continues 3` fails with `error: too many arguments. Expected 0 arguments but got 1.` (root has no declared arguments; `node_modules/commander/lib/command.js:2146-2152`, confirmed by a parse check). The banner still advertises it: `/home/coder/cli-continues/src/display/banner.ts:310` ("cont <n> or continues <tool> to quick-resume").
3. **Quick-resume drops tail args.** Help shows `continues claude 1 -- --help` (`/home/coder/cli-continues/src/cli.ts:124`), but the quick-resume action takes only `n` and calls `resumeBySource(tool, n)` (`cli.ts:306-307`). Quick-resume is always native.
4. **SIGTERM does not exit.** The handler sets `exitCode = 0` and returns (`cli.ts:67-72`), so the process keeps running.
5. **Logger info and debug go to stdout.** `logger.ts:63-71` uses `console.info` and `console.debug`. With `--debug`, a stale-index message can appear before `list --json` output (`utils/index.ts` logs at debug on the stale path).
6. **The C1-C4 stage labels do not exist.** `HybridLaunchError` uses stages `'packet' | 'lead' | 'sidekick'` and codes `INVALID_PACKET | TOOL_UNAVAILABLE | COMMAND_FAILED` (`/home/coder/cli-continues/src/errors.ts:63-73`). A repo-wide grep for `C1`-`C4` finds nothing. `hybrid.ts` has no timeout anywhere.
7. **Banner count is stale.** `banner.ts:284` says "14 AI coding agents"; the registry has 22 tools.

## 1. Global CLI

**Names and binaries.** Program name `continues` (`cli.ts:78`). `package.json:14-17` maps both `continues` and `cont` to `dist/cli.js`. Help text: `cont -> continues`, `ls -> list`, `r -> resume` (`cli.ts:127-130`).

**Root options** (inherited via `program.opts()`):

| Flag | Type | Default | Effect | Evidence |
|---|---|---|---|---|
| `--verbose` | bool | off | log level info | `cli.ts:83`, `:92` |
| `--debug` | bool | off | log level debug (wins over verbose) | `cli.ts:84`, `:91` |
| `--config <path>` | string | none | explicit config file | `cli.ts:85` |
| `--preset <name>` | string | none (config default `standard`) | one of `minimal`, `standard`, `verbose`, `full`; not validated at parse | `cli.ts:86`; invalid name silently keeps loaded config (`dump.ts:83-89`, `inspect.ts:634-640`) |
| `--no-chain` | bool | `chain` true | sets `agents.claude.chainCompactedHistory=false` | `cli.ts:87`; `dump.ts:91-102` |
| `-a, --all` | bool | off | skip cwd filtering (root action and `pick`) | `cli.ts:135`, `:154` |
| `-h, --help` | | | | `cli.ts:88` |
| `-V, --version` | | | prints package version (Commander auto) | `cli.ts:82`, `:43` |

`--preset` and `--config` reach `pick`, `resume`, `dump`, `inspect`, and the root action. `list`, `scan`, `grep`, `doctor`, `rebuild`, and quick-resume do not read them.

**Environment variables:**
- `CONTINUES_DEBUG` set to `1` or `true` sets debug level at import (`logger.ts:77-79`).
- `NO_COLOR` (any non-empty value) disables the banner (`cli.ts:47`, `supportsColor`). Chalk's own color detection is separate.
- `CI` (truthy) disables banner key cycling (`banner.ts:145`).
- `ComSpec` (Windows only, `resume.ts:276`).
- Storage overrides come from each registry `envVar` and `extraEnvVars` (Section 2 table). They are hashed into the index fingerprint (`utils/index.ts:20-40`).

**Argument handling:**
- argv is split at the first `--` (`cli.ts:29-36`). Tokens before it go to Commander; tokens after it are `tailArgs` and forwarded.
- Parse call: `program.parse([argv0, argv1, ...commandArgs])` (`cli.ts:312`).
- `pick` and `resume` set `allowUnknownOption(true)` and `allowExcessArguments(true)` (`cli.ts:157-158`, `:197-198`). Their unknown flags and extra positionals become forwarded args.
- Commander builds `command.args = operands.concat(unknown)` (`command.js:1556`). Forwarded tokens are therefore operands first, then unknown flags, not original order.
- Other subcommands get Commander defaults: unknown option is an error, excess argument is an error, exit 1.

**Default action (no subcommand):**
- TTY: interactive picker (`cli.ts:135-147`, then Section 3).
- Non-TTY: prints `Interactive mode requires a TTY. Use "continues list" instead.` in yellow to stdout, sets `exitCode=1` (`pick.ts:33-36`).
- TTY check is `process.stdout.isTTY` only (`cli.ts:46`).

**Exit codes:**
- 0: success, and also "no sessions" paths in `quick-resume` and `grep` (no `exitCode` set).
- 1: command error paths set `process.exitCode = 1`. Commander parse errors also exit 1.
- 130: first SIGINT when `exitCode` is unset (`cli.ts:53-65`); Ctrl+C on the banner (`banner.ts:183-191`).
- Child process: resume's non-zero child exit becomes `Command exited with code N` and then exit 1 (`resume.ts:288`). Hybrid returns the child's code (`hybrid.ts:309`).
- Clack prompt cancel returns without setting `exitCode` (exit 0), per the code paths in `pick.ts:198-200`.

**ExperimentalWarning suppression.** `cli.ts:4-9` removes all `warning` listeners and re-adds one that calls `console.warn(warning)` for every warning except name `ExperimentalWarning`. This silences `node:sqlite`.

**SIGINT and SIGTERM (`cli.ts:53-72`).**
- SIGINT, first time only: TTY prints `clack.cancel('Cancelled by user')`; non-TTY prints `\nCancelled.`; `exitCode` becomes 130 if unset.
- SIGTERM, first time only: `exitCode = 0` (no exit call).

## 2. Commands

**Shared formats (`display/format.ts`, `utils/index.ts`).** Dates are UTC: `updatedAt.toISOString().slice(0,16).replace('T',' ')`, giving `YYYY-MM-DD HH:MM`.

`formatSessionColored` (`format.ts:18-37`), used by list, scan, resume:
`[src].padEnd(10)` (source color), space, date (gray), two spaces, `repo || last two cwd segments joined "/"` `.slice(0,20).padEnd(20)` (cyan), two spaces, `summary.slice(0,44).padEnd(44)` (white; or `(no summary)` in gray, padded), two spaces, `shortSessionId(id)` (8 chars, gray).

`formatSessionForSelect` (`format.ts:42-50`), used by pick: `[src].padEnd(10)`, two spaces, date, two spaces, `(repo || last cwd segment).padEnd(20)` (cyan), two spaces, `(summary || "(no summary)").slice(0,48)`. No padding on summary.

`formatSession` (`utils/index.ts:294-303`), used by resume and inspect `Session:` line: `[src].padEnd(10) date  repo20 branch15 summary40 id12` (`repo` is `(repo || last cwd segment)`, branch `slice(0,15).padEnd(15)`, summary `slice(0,40).padEnd(40)`, id `shortSessionId(id,12)`).

`shortSessionId` (`utils/session-id.ts:7`): strip leading `session-`, take 8 chars. `matchesSessionId` (`:14-16`): prefix match on the raw id or on the stripped id.

**Registry table** (`/home/coder/cli-continues/src/parsers/registry.ts`, 22 entries, all with `name`/`label`/`color`):

| name | label | color | binary | envVar | native resume args | handoff args |
|---|---|---|---|---|---|---|
| claude | Claude Code | blue | claude | CLAUDE_CONFIG_DIR | `--resume <id>` | `<prompt>` |
| codex | Codex CLI | magenta | codex | CODEX_HOME | `resume <id>` | `<prompt>` |
| copilot | GitHub Copilot CLI | green | copilot | COPILOT_HOME | `--resume <id>` | `-i <prompt>` |
| gemini | Gemini CLI | cyan | gemini | GEMINI_CLI_HOME | `--resume` | `<prompt>` |
| opencode | OpenCode | yellow | opencode | XDG_DATA_HOME | `--session <id>` | `run <prompt>` |
| droid | Factory Droid | red | droid | (none) | `--resume <id>` | `exec <prompt>` |
| cursor | Cursor AI | blueBright | cursor-agent | (none) | `--resume <id>` | `<prompt>` |
| amp | Amp CLI | #FF6B35 | amp | XDG_DATA_HOME | `--thread <id>` | `<prompt>` |
| kiro | Kiro IDE | #7B68EE | kiro | (none) | none | `<prompt>` |
| crush | Crush CLI | #E63946 | crush | (see grep: CRUSH_*) | `--session <id>` | `<prompt>` |
| cline | Cline | #00D4AA | code | CLINE_STORAGE_PATH | none | `<prompt>` |
| roo-code | Roo Code | #FF8C42 | code | ROO_CODE_STORAGE_PATH | none | `<prompt>` |
| kilo-code | Kilo Code | #6C5CE7 | code | KILO_DB | none | `<prompt>` |
| antigravity | Antigravity | #A8DADC | antigravity | ANTIGRAVITY_HOME | none | `<prompt>` |
| kimi | Kimi CLI | #00D4AA | kimi | KIMI_SHARE_DIR | `--session <id>` | `--prompt <prompt>` |
| qwen-code | Qwen Code | #6366F1 | qwen | QWEN_RUNTIME_DIR | `--resume <id>` | `<prompt>` |
| pi | Pi Coding Agent | #F59E0B | pi | PI_CODING_AGENT_SESSION_DIR | `--session <id>` | `<prompt>` |
| omp | Oh My Pi | #22C55E | omp | (none) | `--resume <id>` | `<prompt>` |
| devin | Devin CLI | #A78BFA | devin | DEVIN_CLI_HOME | `--resume <id>` | `-- <prompt>` |
| cmd | CommandCode | #38BDF8 | cmd | COMMANDCODE_HOME | `--resume <id>` | `<prompt>` |
| grok | Grok | #A1A1AA | grok | GROK_HOME | `--resume <id>` | `<prompt>` |
| dst | DeepSeek Harness | #4D9DE0 | dsh | DSH_HOME | `--profile dsh-tui --resume <id>` | `--profile dsh-tui -- <prompt>` |

Notes: `dst` has `binaryFallbacks: ['dsh-tui','dst']` (`registry.ts:1077`), the only fallback entry. Quick-resume and handoff names use the `name` column (so the command is `cmd`, not `commandcode`). Native `gemini` takes no id. Source `cmd` is `TOOL_NAMES[19]`. Full `TOOL_NAMES` order is in `/home/coder/cli-continues/src/types/tool-names.ts:7-30`. The `colors` cell is the registry `color` value.

Binary resolution: `[binaryName, ...binaryFallbacks]`, each checked with `which` (or `where` on Windows) (`resume.ts:27-31`, `:301-317`, `utils/platform.ts:9-12`).

**Index files (`utils/index.ts`).**
- Global cache `~/.continues/sessions.jsonl`; per-source `~/.continues/sessions.<source>.jsonl` (`:13-14`, `sourceIndexFile`).
- Context cache `~/.continues/contexts/<id>.md` (`:15`).
- Line 1 is `#env:<sha256 hex>` over sorted `NAME=value` for each adapter's `envVar` and `extraEnvVars` (`:20-40`). Lines after are one JSON object per session, `createdAt` and `updatedAt` as ISO strings, trailing newline (`:57-67`).
- TTL 5 minutes, `INDEX_TTL = 5*60*1000` (`:18`). Stale if mtime age exceeds TTL or fingerprint differs (`:103-115`).
- Rebuild calls every adapter with `lightweight: true` in `Promise.allSettled`, sorts by `updatedAt` descending (`:127-165`).

**`pick` / root default action.** Options: `-s, --source <source>` (help string `Filter by source (claude, codex, ...)` from `SOURCE_HELP`, `registry.ts:1103`; not validated), `-a, --all`, `--no-tui` (broken, finding 1), `--rebuild`. Behavior is the picker in Section 3. Non-TTY: the message above, exit 1.

**`list` / `ls`** (`cli.ts:175-186`, `list.ts`):
- `-s, --source <source>` (not validated; `getSessionsBySource`).
- `-n, --limit <number>`, default string `'50'`, `parseInt(…,10)`, `slice(0, limit)`. `NaN` gives an empty list with header `showing 0`.
- `--json`: `JSON.stringify(displaySessions, null, 2)`, even for `[]`. Dates serialize as ISO strings.
- `--jsonl`: `sessionsToJsonl(displaySessions)` (`utils/index.ts:309-320`): one object per line, no trailing newline, then console.log newline. Key order is the parser's object key order.
- Spinner `Loading sessions...` only when TTY and neither JSON flag.
- Zero sessions: TTY prints `showNoSessionsHelp()`; non-TTY prints `No sessions found.` and exits 0.
- Otherwise: gray `Found ${total} sessions (showing ${shown}):`, blank line, then one `formatSessionColored` row per session.
- Error: `Error:` (red) and message to stderr, exit 1.
- `--rebuild`: `getAllSessions(true)` or `getSessionsBySource(src, true)`.

`showNoSessionsHelp` (`display/help.ts:8-16`): `clack.log.error('No sessions found.')`, blank line, gray `Sessions are stored in:`, then per adapter `  <storagePath>` plus gray ` (override: $<envVar>)` when `envVar` is set.

**`resume` / `r <session-id>`** (`cli.ts:189-213`, `resume-cmd.ts`):
- `-i, --in <cli-tool>`: validated with `isSessionSource`; invalid gives red `Error:` + `Unknown target tool: <x>. Expected one of: <TOOL_NAMES joined ", ">.` exit 1 (`resume-cmd.ts:57-64`).
- `--reference`: prompt mode `reference` (default `inline`).
- `--debug-prompt`: print the handoff prompt instead of launching. Requires `--in`, otherwise `Error: --debug-prompt requires --in <cli-tool>.` exit 1 (`:75-79`).
- `--no-tui`: broken (finding 1).
- Extra positionals and unknown flags become `rawArgs` (`getExtraCommandArgs(command, 1)`, `commands/_shared.ts:110-112`); `tailArgs` are also passed (`cli.ts:211`). Forwarding applies only to cross-tool targets (`resume-cmd.ts:81-84`).
- Lookup: `findSession(id)`, first session whose id matches by prefix (`utils/index.ts:252-258`). Not found: red `Session not found: <id>`, then if any sessions contain the query in id or summary (case-insensitive, `.slice(0,3)`), yellow `\nDid you mean one of these?` and each `  <formatSessionColored>`. Exit 1.
- Non-TTY or `--no-tui` path (inert): if cross-tool, forwarding warnings (no countdown, since not TTY); if not `--debug-prompt`, prints `Session: <formatSession>` and `Command: <getResumeCommand>` (gray labels, cyan command), blank line; `chdir(session.cwd)`; `resume(...)`.
- TTY with no `--in`: intro `Resume session` (bold), `formatSessionColored` row, blank, target selection (`selectTargetTool`, native included), then `Handing off to <tool>...` and `Launching <tool>` (not with `--debug-prompt`), `chdir`, `resume`.
- TTY with `--in`: same as non-TTY path.
- Error (not Clack cancel): red `Error:` plus message, exit 1. Clack cancel: `Cancelled`, return.

**`scan`** (`scan.ts`, `--rebuild` only):
- TTY: spinner `Scanning session directories...`; intro `Session Discovery Statistics` (bold); outro gray `Run "continues" to pick a session`.
- Output: blank, bold `Total sessions: <n>`, blank, then one line per source sorted by count descending: `${color(source.padEnd(8))}: ${count.padStart(4)} ${gray(bar)}`, where `bar = "█".repeat(min(50, floor(count/10)))` (`scan.ts:35-39`). Sources with fewer than 10 sessions get an empty bar.
- Error: `Error:` red to stderr, exit 1.

**`rebuild`** (`rebuild.ts`, no options): `buildIndex(true)`.
- TTY: `clack.spinner` with `Rebuilding session index...`, then stop text `Index rebuilt with <n> sessions`.
- Non-TTY: `Index rebuilt with <n> sessions`.
- Then for each source in first-seen order (`sessions` are sorted by updatedAt desc): gray `  <source>: <count> sessions`.
- Error: spinner stops with `Failed to rebuild index`; `Error:` red to stderr; exit 1.

**`dump <source|all> <directory>`** (`cli.ts:233-252`, `dump.ts`):
- `--json`: `.json` file with `JSON.stringify(session, null, 2)` (no extraction, no config effect).
- Default: `.md` file from `adapters[source].extractContext(session, config).markdown`.
- `--limit <number>` (no default): if given, must parse to a finite positive integer. Otherwise red `--limit must be a positive integer`, exit 1. Checked after the empty-session check.
- `--rebuild`.
- Flow: validate source (`all` or `ALL_TOOLS`; invalid gives red `Invalid source: <x>` and gray `Valid sources: all, <tools>`, exit 1). Load sessions (spinner `Loading sessions...` on TTY). Zero sessions: yellow `No sessions found.`, exit 0. Apply limit. `mkdir -p` target (`path.resolve(directory)`); failure: `Failed to create directory: <dir>` plus message, exit 1.
- Config: `loadConfig(configPath)`; `--preset` overrides if valid; `--no-chain` disables claude chaining.
- Filename: `${source}_${session.id}.${json|md}` (not sanitized). Per session on TTY: `\r<gray i/N> Exporting: <source>/<short8>...` to stdout. Failure: non-TTY prints red `Failed: <id>` and message to stderr; errors are counted.
- Summary, after clearing the line on TTY (80 spaces then `\r`):
  ```
  Dump complete:                      (green, bold)
    Files:     <n> exported
    Errors:     <n> failed            (red, only if errors)
    Directory: <absolute dir>
    Time:      <seconds, 1 decimal>s

    By source:
      <source padEnd(12)> <count>     (sorted by count desc)
  ```
- Exit 1 if any export failed (even when others succeeded).

**`inspect <session-id>`** (`cli.ts:255-271`, `inspect.ts`, detailed in Section 5):
- `--truncate <n>`: `parseInt`; truthy values give compact one-liners; `0` or `NaN` falls back to full output.
- `--write-md [path]`: bare flag gives `true` and writes `inspect-<short8>.md` in the cwd; a string is the path. Writes `context.markdown` and prints green `Markdown written to <path>` before the report (`inspect.ts:724-728`).
- Not found: red `Session not found: <id>`, exit 1.

**`doctor`** (`doctor.ts`, no options): output in Section 5.

**`grep <term>`** (`cli.ts:282-289`, `grep.ts`):
- `--source <tool>`: validated with `isSessionSource`; invalid gives red `Unknown source: <x>` and exit 1 (`grep.ts:61-65`). Not in the help string (the help says `Limit search to one tool`).
- `--limit <n>`: `Number.parseInt`, default `DEFAULT_LIMIT = 20`.
- Empty or whitespace-only term: red `Usage: cont grep <term> [--source <tool>] [--limit <n>]`, exit 1.
- Matching details in Section 5.

**`hybrid --packet <path>`** (`cli.ts:292-298`, `hybrid.ts`): `--packet` is required (Commander error if missing, exit 1). Full detail in Section 4.

**Quick-resume `<tool> [n]`** (`cli.ts:300-309`, `commands/quick-resume.ts`):
- One subcommand per `ALL_TOOLS` entry, description `Resume Nth newest <label> session (default: 1)`.
- `n` defaults to `'1'`; `parseInt(n,10)`.
- Load `getSessionsBySource(source)` (no rebuild flag).
- Zero sessions: yellow `No <source> sessions found.`, return (exit 0).
- Index clamp: `max(0, min(n-1, len-1))`. `0` acts as 1; values above the count clamp to the last session but the label still prints the requested number's clamped index (`#<index+1>`).
- Prints gray `Resuming <source> session #<index+1>:`, the `formatSessionColored` row, blank line.
- `chdir(session.cwd)` then `nativeResume(session)`. No handoff path, no tail args (finding 3).
- Errors: `Error:` red to stderr, exit 1. Non-numeric `n`: `parseInt` gives `NaN`, the clamp yields `NaN`, `sessions[NaN]` is `undefined`, and `formatSessionColored(undefined)` throws. The result is an `Error:` line with exit 1 (inferred from JS semantics, not run).

## 3. Interactive TUI (pick and resume target selection)

**Entry guard.** Non-TTY or `--no-tui`: message in Section 2, exit 1. (The `--no-tui` half never triggers, finding 1.)

**Screen 0: banner** (`display/banner.ts`, called from `pick.ts:39`).
- `showBanner(version, supportsColor)` returns immediately if `!supportsColor` (`banner.ts:242`). Otherwise prints a 3-row block-letter `continues` with a per-letter gradient (`banner.ts:245-268`), then `  v<version> — never lose context across 14 AI coding agents` (`:280-285`), then a feature line (`🔄 Cross-tool handoff · 🔎 Inspect mode · ⚙️ YAML config · 🌍 Env var overrides`), then `🎛️ Try Presets: minimal · standard · verbose · full (eg: npx continues --preset full for better context handoff!)`, then `💡 cont <n> or continues <tool> to quick-resume` (`:310`).
- Rotating line (`showRotatingBannerLine`, `:141-235`). Tab cycles promo lines, not presets.
  - Initial pick weights: 50% preset promo, 10% star promo, 40% general tips (`:110-115`); rest is a Fisher-Yates shuffle (`:117-134`).
  - Interactive only when stdin and stdout are TTY, `CI` unset, and `setRawMode` exists (`:145`). Otherwise prints one line (index 0) and returns false.
  - Interactive: raw mode and keypress listeners. Tab advances the index and re-renders `\r\x1B[2K  <line> [Tab to cycle]`. Each keypress re-arms a `TAB_CYCLE_TIMEOUT_MS = 1400` timer (`:7`, `:196`).
  - Enter, Esc, or Space finishes; timeout finishes. Finish writes `\n\n`, restores raw mode, returns false.
  - Ctrl+C: writes `\n\n`, sets `exitCode=130` if undefined, returns true. `pick` then returns without starting the picker (`pick.ts:39-40`).

**Screen 1: GitHub star prompt** (`display/star-prompt.ts`, called from `pick.ts:41`).
- Runs only when stdin and stdout are TTY.
- Skipped when `~/.continues/star-prompt.json` has a string `prompted_at` (`:18-32`).
- `gh --version` must succeed within 3000 ms (`:40-48`). If `gh` is absent, the state is not written, so the check repeats next run.
- Writes `{"prompted_at": "<ISO>"}` (2-space JSON) before asking, so an interrupted run never re-prompts (`:34-38`, `:66`).
- Confirm: `clack.confirm`, message `⭐ Enjoying continues? Star it on GitHub?` (`:69`), initial value true. Cancel or no: return.
- Yes: `gh api -X PUT /user/starred/yigitkonur/cli-continues` with 10000 ms timeout (`:50-58`). Success: `clack.log.success('Thanks for the star! 🎉')`.

**Screen 2: intro.** `continue` + `s` (cyan bold) + ` — session picker` (gray) (`pick.ts:42`).

**Scope setup** (`pick.ts:44-79`):
- `dirName` = last path segment of `process.cwd()`.
- `cwdSessions` = `filterSessionsForDir(sessions, cwd)` unless `--all` (`session-cwd.ts:26-31`): sessions whose cwd equals or is under the dir (`slug.ts:89-95`, trailing slashes stripped), plus sessions from tools with `recordsRepoRoot` whose cwd equals the nearest `.git` root (`findRepoRoot`, `session-cwd.ts:12-20`, never `$HOME`).
- Without `--source`: if cwd sessions exist, `sessions = cwdSessions`; else `sessions = all` (with info line below).
- With `--source`: `sessions` is source-filtered, `cwdSessions` the cwd subset. Step 1 is skipped, and `filteredSessions` becomes the cwd subset if non-empty, otherwise the whole source set. Scope toggle does not appear.
- Spinner `Loading sessions...`.

**Empty:** `showNoSessionsHelp()`, outro gray `No sessions to resume`, return.

**Info line:** if not `--all`, no cwd sessions, and sessions exist: `clack.log.info` gray `No sessions in <dirName>, showing all`.

**Auto-select** (only when exactly one cwd session and no `--source`):
- Prints gray `  Auto-selected the only matching session:` then `  <formatSessionForSelect>`, blank.
- `checkSingleToolAutoResume` (`_shared.ts:61-74`): if the only installed tool is the session's own tool, prints `Resuming natively in <tool>...`, outro `Launching <tool>`, `chdir`, native resume, and skips all prompts.
- Otherwise goes to target selection (Screen 4), then the handoff summary (Screen 5).

**Screen 3: tool filter (Step 1)** (not shown when `--source` is set):
- `scope` starts as `cwd` if cwd sessions exist, else `all`. Loop re-renders after scope toggles.
- Message:
  - cwd scope: `<dirName> — <n> session(s)` (`s` unless n is 1).
  - all scope with cwd sessions: `All sessions — <n> total`.
  - all scope without cwd sessions: `<n> sessions across <t> tool(s)`.
- Options in order:
  1. One per source, sorted by count descending, label `<color>(Capitalized) (<count>)` (`pick.ts:161-169`). Capitalization is `charAt(0).toUpperCase()+slice(1)`, so `roo-code` becomes `Roo-code` and `cmd` becomes `Cmd`.
  2. `All tools (<pool length>)`, value `all-in-scope`.
  3. Scope toggle, only when cwd sessions exist and `--all` is off:
     - in cwd scope: dim `Show all sessions (<sessions.length>)` if all sessions are loaded, else dim `Show all sessions`;
     - in all scope: dim `This directory (<cwd count>)`.
- `initialValue: 'all-in-scope'`.
- Toggle to all loads all sessions (`loadAllSessions`, spinner `Loading all sessions...`) and flips scope. Toggle back flips to cwd.
- Cancel: `Cancelled`, return.

**Screen 4: session select (Step 2).**
- `PAGE_SIZE = 500`; first 500 shown. If more: info gray `Showing first 500 of <n> sessions. Use --source to narrow results.`
- Autocomplete message `Select a session (<n> available)`, `maxItems: 15`.
- Label `formatSessionForSelect`; hint `shortSessionId(id)` (8 chars).
- Cancel: `Cancelled`, return.

**Screen 5: target selection** (`_shared.ts:15-55`, `selectTargetTool`, called with `excludeSource: false` from pick and resume):
- Options are `getAvailableTools()` (binary found) in `ALL_TOOLS` order. The source tool appears with suffix ` (native resume)`. Others show the capitalized name.
- Message: `Continue <colored source> session in:`. `initialValue` is the source (native).
- If only the source tool is installed: `clack.log.warn` `Only <source> is installed. Install at least one more (<missing labels>) to enable cross-tool handoff.`, return null.
- Cancel: `Cancelled`, return null.

**Screen 6: forwarding warnings** (`_shared.ts:83-104`), only for cross-tool targets with forwarded args. Each warning printed with `clack.log.warn`. In TTY, counts down 5 seconds with `\rContinuing in <n>s... ` in yellow, then clears the line (24 spaces). Non-TTY: no countdown.

**Screen 7: handoff summary and launch** (pick only):
- `Working directory: <cwd>` and `Command: <getResumeCommand>` (cyan values, `clack.log.info`), blank, `clack.log.step('Handing off to <tool>...')`, `clack.outro('Launching <tool>')`.
- `chdir(session.cwd)`, then `resume(session, tool, 'inline', forwarding, {preset, configPath, chain})`.
- Native (tool equals source): forwarding undefined, native spawn.

**Native vs handoff** (`utils/resume.ts:241-263`): same tool means native (`nativeResume`: spawn the binary with `nativeResumeArgs`, cwd = `session.cwd || process.cwd()`, stdio inherit). Different tool means handoff (Section 4 covers the mechanics; here: writes `<cwd>/.continues-handoff.md`, saves context to `~/.continues/contexts/<id>.md`, spawns the target with its `crossToolArgs`).

**Errors in the TUI:** `clack.log.error(message)` and `exitCode=1` (`pick.ts:288-289`). Clack cancel inside `try`: `Cancelled`, return.

**Command-line equivalent for display:** `getResumeCommand` (`resume.ts:348-366`): native prints `resumeCommandDisplay`; handoff prints `continues resume <session.id> --in <tool>` plus formatted forwarded args (`formatForwardArgs`, `forward-flags.ts:324-331`: tokens matching `^[A-Za-z0-9_./:=-]+$` stay bare, others are JSON-quoted). Codex handoffs add default `-c` args (below).

**Codex handoff defaults** (`resume.ts:70-88`): unless the user already set the key, add `-c model_reasoning_effort="high"`, `-c model_reasoning_summary="detailed"`, `-c model_supports_reasoning_summaries=true`. Override detection accepts `-c key=…`, `--config key=…`, `-c=…`, `--config=…`.

## 4. hybrid (`src/commands/hybrid.ts`)

**Purpose (`hybrid.ts:1-13`).** One Codex lead turn via `codex exec`, a sanitized sidekick packet written to `<packet>.sidekick.md`, then one bounded Devin SWE-2 turn in the packet repository.

**Packet schema** (`HybridTaskPacket`, `hybrid.ts:23-34`):
```
{ "version": 1,
  "repository": "<absolute path>",
  "objective": "<non-empty string>",
  "leadPrompt": "<non-empty string>",
  "sidekick": { "task": "<non-empty>", "allowedPaths": ["<non-empty>", ...], "verification": ["<non-empty>", ...] } }
```
Extra keys are accepted and ignored.

**Validation** (`readTaskPacket` `:153-175`, `validatePacket` `:124-151`). Exact messages, in check order:
1. Read failure: `Cannot read packet at <path>: <err>`.
2. Invalid JSON: `Packet at <path> is not valid JSON: <err>`.
3. `Packet must be a JSON object` (null, array, or non-object).
4. `Packet "version" must be 1`.
5. `Packet "repository" must be a non-empty string`.
6. `Packet "repository" must be an absolute path` (`path.isAbsolute`, platform-dependent).
7. `Packet "objective" must be a non-empty string`.
8. `Packet "leadPrompt" must be a non-empty string`.
9. `Packet "sidekick" must be an object`.
10. `Packet "sidekick.task" must be a non-empty string`.
11. `Packet "sidekick.allowedPaths" must be a non-empty string array`.
12. `Packet "sidekick.verification" must be a non-empty string array`.

Non-empty string means `trim().length > 0`. Arrays must be non-empty and every element a non-empty string. All of these are stage `packet`, code `INVALID_PACKET`.

**Child environment** (`sanitizedChildEnv`, `hybrid.ts:65-84`). Computed once from `process.env` and shared by both children. Removed when the key matches the suffix regex (case-insensitive, end-anchored):
`(API_?KEY|API_?SECRET|API_?TOKEN|ACCESS_?KEY|ACCESS_?TOKEN|AUTH_?TOKEN|BEARER_?TOKEN|REFRESH_?TOKEN|SESSION_?TOKEN|SECRET_?KEY|CLIENT_?SECRET|CREDENTIALS?)`,
or is one of: `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `WINDSURF_API_KEY`, `DEVIN_API_KEY`, `CODEX_ACCESS_TOKEN`.
Everything else is inherited (including `CODEX_HOME`, `PATH`, `HOME`).

**Lead step (stage `lead`).**
- Command `codex`, args exactly `['exec']` (`buildCodexLeadArgs`, `:180-182`).
- `cwd` = `packet.repository`. Stdin = `packet.leadPrompt` (written, then closed).
- Spawn uses `stdio: ['pipe','pipe','pipe']`; stdout and stderr accumulated as UTF-8 strings. No timeout (`defaultRunner`, `:217-238`).

**Sanitization of lead stdout** (`sanitizeLeadOutput`, `:97-108`), applied in order:
1. `Bearer\s+[A-Za-z0-9._~+/=-]{6,}` replaced with `Bearer [REDACTED]` (global).
2. Quoted key/value pairs (case-insensitive) for `access_token|refresh_token|id_token|api_key|apiKey|client_secret|secret`, when the value is 8+ characters, not containing quotes or whitespace, and wrapped in quotes: value replaced with `[REDACTED]`, keeping quotes.
3. Every value of a credential-looking env var (explicit list or suffix) with length 8 or more is replaced with `[REDACTED]` (split/join).

Stderr from the lead is not included in the packet.

**Sidekick packet** (`renderSidekickPacket`, `:191-212`), written UTF-8 to `${packetPath}.sidekick.md` (overwrites). Path is the packet path as given, not resolved. Exact layout (lines joined with `\n`, trailing newline):
```
# Sidekick Task Packet
source: codex-chatgpt-subscription

## Objective
<objective>

## Task
<sidekick.task>

## Allowed paths
- <each path>

## Verification
- `<each command>`

## Lead output (sanitized)
<sanitized lead stdout, untrimmed, or "_Lead produced no output._" if its trim is empty>
```

**Sidekick step (stage `sidekick`).**
- Command `devin`, args exactly `['--model','swe-2-max','--permission-mode','accept-edits','--prompt-file','<sidekickPacketPath>','-p']` (`buildDevinSidekickArgs`, `:185-187`).
- `cwd` = `packet.repository`, same scrubbed env. Stdin is closed immediately (no input). No timeout.

**Child failure mapping** (`invoke`, `:244-273`):
- Spawn error with code `ENOENT`, or exit code 127: `HybridLaunchError(stage,'TOOL_UNAVAILABLE', '<command> is not installed or not on PATH')`.
- Non-zero exit: `HybridLaunchError(stage,'COMMAND_FAILED', '<command> exited <code>' + (': ' + detail.slice(0,400)))`, where detail is trimmed stderr, else trimmed stdout, and `exitCode` is the child's code. A signal-killed child maps to exit code 1 (`code ?? 1`).
- A missing `repository` directory makes spawn fail with `ENOENT` (Node behavior, inferred, not run), which would be reported as `TOOL_UNAVAILABLE` at the lead stage with the misleading "not installed" message.
- Errors that are not `HybridLaunchError` (for example, failing to write the sidekick packet) are not wrapped and propagate out of `hybridCommand`.

**Stages and codes actually defined** (`errors.ts:63-73`): stage `'packet' | 'lead' | 'sidekick'`, code `'INVALID_PACKET' | 'TOOL_UNAVAILABLE' | 'COMMAND_FAILED'`, plus optional `exitCode`. `HybridLaunchError` is not re-exported from `/home/coder/cli-continues/src/index.ts`.

**CLI output** (`hybridCommand`, `:302-315`):
- Success: stdout `Hybrid launcher complete: <sidekickPacketPath>`. Lead and sidekick stdout are not printed (returned by `runHybridLauncher` only).
- Failure: stderr `Hybrid launcher failed at <stage>: <message>`; `process.exitCode = err.exitCode ?? 1`.

## 5. inspect, dump, grep, doctor

**inspect** (`/home/coder/cli-continues/src/commands/inspect.ts`):
- Format by source (`getSessionFormat`, `:25-60`): `jsonl` for claude, codex, droid, cursor, and the default for any unlisted source (dst, grok, pi, omp, qwen-code, kimi, cmd); `json` for gemini, amp, kiro, cline, roo-code, kilo-code; `sqlite` for crush, opencode, devin; `yaml` for copilot; antigravity is `binary` unless the id starts with `legacy:` and the path ends in `.jsonl` or `.json`.
- Raw read (`:659-688`): path ending `.zstd` goes through `readDstSessionText` and each non-empty line is JSON-parsed (bad lines skipped); `jsonl` uses `readJsonlFile`; `json` uses `JSON.parse` (non-array wrapped; failure note `(JSON parse failed)`); `sqlite`, `yaml`, `binary` give notes `(raw event analysis not available for SQLite sessions)`, `…for YAML sessions)`, `…for binary/artifact-backed sessions)`.
- Line count: `jsonl` = parsed message count; `binary` and `sqlite` = `session.lines`; others = newline count (`countLines`, `:90-103`).
- Claude only (`:707-716`): subagents at `<path minus .jsonl>/subagents/*.jsonl`, `tool-results/` files (name, lines, size). A subagent is `killed` if any assistant text contains `out of extra usage` or `rate limit` (case-insensitive) or if it fails to parse; otherwise `completed` (`:234-284`).
- Analysis (`analyzeRawMessages`, `:156-215`): counts `type` (default `unknown`), first `model`, block types in `message.content`, and tool categories via `classifyToolName`. Category labels (`:217-230`): shell→`Shell/Bash`, read→`Read`, write→`Write`, edit→`Edit`, grep and glob→`Grep/Glob`, search→`Search`, fetch→`Fetch`, task→`Task (subagent)`, ask→`Ask`, mcp→`MCP`, reasoning→`Reasoning`.
- Markdown stats: `sections` = count of lines starting `## ` (`:302`); the others come from `SessionContext`.
- `--write-md` (`:724-728`): see Section 2.
- Full report, in order (`:754-783`):
  1. Header: blank, 66 `═`, `  SESSION INSPECTION: <session.id>`, 66 `═`, blank.
  2. `📂 Source Files`: `  Main JSONL:   <path> (<lines> lines, <size>)`; for subagents `  Subagents:    N files (T total lines)` and per file `    <name padEnd 30> <lines rpad 5> lines    ✓ completed (<n> tools)` or `✗ killed`; `  Tool Results: N files (<size> total)` and per file `    <name padEnd 45> <lines rpad 5> lines  (<size>)`.
  3. `📊 Raw Event Distribution (<source> session)`: one row per type, sorted by count descending: `  <bar 30 chars> ` + `pad(type:, maxLabel+1)` + ` rpad(count,6)  (rpad(pct,5)%)`, where bar is `█` × round(frac×30) then `░`. Footer `TOTAL:` row.
  4. Optional raw-note line.
  5. `📊 Content Blocks (from messages)` if any blocks.
  6. `🔧 Tool Calls by Category` if any tools: bar of `█` scaled to max count with width 20 (min 1); footer `TOTAL:` with rpad 5.
  7. `🔍 Subagent Analysis (<n> found)`: header row `Name`(30) `Status`(12) `Tools`(rpad 5) `Lines`(rpad 5); rows with `.jsonl` stripped; status colored green or red.
  8. `🧠 Reasoning Chain (<n> steps extracted)` if steps exist: `  Step i/N (purpose):  "<thought>"` with thought over 60 chars cut to 57 + `...`; ` → Next: "<nextAction>"` with nextAction over 30 cut to 27 + `...`.
  9. `📝 Markdown Output (preset: <opts.preset ?? config.preset ?? 'standard'>)` box table; `Total chars` uses `toLocaleString()` (locale-dependent).
  10. `📈 Conversion Summary`: `Raw input:` (main + tool-result bytes, with subagent and tool-result counts), `Markdown:` (UTF-8 bytes), `Ratio:` (`toFixed(1)` %), coverage lines with `✓`.
- Byte format (`formatBytes`, `:65-70`): `<n> B`, then `KB`/`MB`/`GB` with one decimal.
- `--truncate` (`renderTruncated`, `:527-609`): lines `SESSION:`, `EVENTS:`, `BLOCKS:`, `TOOLS:` (with `total=`), `SUBS:` (only with subagents, entries `<name without agent- and .jsonl>=<status>(<n>t,<n>L)`), `REASON:` (only with reasoning, `step i/N(purpose→next[0:15])`), `OUTPUT:`, `RATIO:`. Each truncated by `truncateLine` (`:522-525`): over the limit gives `slice(0, n-3) + "..."`. A note line is printed when there are no raw messages.

**dump** (`dump.ts`):
- Markdown: `adapter.extractContext(session, config).markdown`; JSON: `JSON.stringify(session, null, 2)`.
- Field order in JSON follows the `UnifiedSession` object at export time (`types/index.ts:13-38`: id, source, cwd, repo, branch, gitSha, summary, lines, bytes, createdAt, updatedAt, originalPath, model), as built by each parser (parser literal order not checked).

**grep** (`grep.ts`):
- Text per session (`sessionText`, `:26-53`):
  - directory-backed (`statSync` isDirectory): `findFiles` with `maxDepth: 3`, files matching `/\.(jsonl|json|txt|md)$/iu`, first 8 files, read as UTF-8 (failures become empty), joined by `\n`.
  - `.zstd`: `readDstSessionText`.
  - `.db` (devin, opencode, and other SQLite stores): not byte-scanned despite the comment at `grep.ts:40-41`; uses `extractContext` markdown plus `recentMessages` contents. Failure gives no match.
  - Other files: whole-file UTF-8 read.
  - Any stat or read error gives no match.
- Matching: `text.toLowerCase().indexOf(term.toLowerCase())`; the term is not trimmed. Concurrency 16 (`mapConcurrent`).
- Snippet (`:78-83`): the line containing the first match, trimmed; over 100 chars cut to 100 plus `…` (U+2026).
- Ordering: by `updatedAt` descending, before the limit.
- Output: none found gives yellow `No sessions contain "<term>".`, exit 0. Otherwise bold `\n<n> session(s) contain "<term>":\n`, then per hit (up to limit, default 20): `[src]`.padEnd(12) (magenta), space, date (gray), two spaces, short8 (cyan), two spaces, `(summary ?? "(untitled)").slice(0,48)`; then `    <snippet>` in gray.
- Overflow: gray `\n… and <n> more (--limit to widen)`.
- `--limit abc`: `parseInt` gives `NaN`; `slice(0,NaN)` is empty, so no rows print under the header (inferred from JS semantics).

**doctor** (`doctor.ts`):
- Checks, in output order:
  1. `Tool binaries`: for each ALL_TOOLS entry, `✓` (green) `<label padEnd 22> (<binary>)` if found, else `○` (yellow) `<label padEnd 22> (<binary> not on PATH)`.
  2. `Sessions`: `<n> sessions indexed`, plus yellow ` — index stale, run \`cont rebuild\`` if `indexNeedsRebuild()` (counts as an issue). Second line `  <source>:<count>` pairs joined by two spaces, in first-seen order.
  3. `Working directories`: sessions whose cwd is non-empty and does not exist. If any: yellow `!` `<n> sessions point at deleted directories`, then up to 5 examples `    <source> <short8> → <cwd>` (counts as one issue). Else green `✓ all session cwds exist`.
  4. `Locked sessions` (only if any): for dst sessions with `session.lock` beside `originalPath`: up to 5 lines `  ● dst <short8> — <summary or untitled>`, then `  … and N more`, then gray `session.lock may be stale if a TUI was killed; dsh refuses resume on live locks`. Not counted as an issue.
  5. `Build`: `dist/cli.js` next to the package root. Missing: red `✗ dist/cli.js missing — run pnpm build` (issue). Present but older than the newest `.ts` under `src` (depth 5 walk, `newestFileMtime`): red `✗ dist/cli.js is stale — src changed <ISO19> after build <ISO19> — run pnpm build` (issue). Otherwise green `✓ dist/cli.js is up to date with src/`.
- Trailer: if tools missing, gray `\n<n> tool(s) not installed: <ids>`. Then yellow `\n<issues> issue(s) found` or green `\nEverything looks sane`.
- Exit code: not set by the command (stays 0 even with issues).

## 6. Logger and errors

**Logger** (`/home/coder/cli-continues/src/logger.ts`):
- Levels, lowest to highest: `silent`(0), `error`(1), `warn`(2), `info`(3), `debug`(4). Default `silent` (`:30`). A message prints when its level is at or below the current level.
- Output `[continues:<level>] <args>`: strings raw, other values `JSON.stringify`, joined with a space.
- Sinks: `error`→`console.error`, `warn`→`console.warn`, `info`→`console.info` (stdout), `debug`→`console.debug` (stdout).
- Setting: `--verbose` → info, `--debug` → debug (`cli.ts:89-93`, preAction hook; `--debug` wins). `CONTINUES_DEBUG=1|true` → debug at import (`logger.ts:77-79`).
- Current `info` call sites: `loadConfig` logs `Loaded config from <path>` (`config/verbosity.ts`); parse failure logs `warn` `Failed to read config at <path>: <msg>`. Index code logs at debug only (`utils/index.ts`, including `index: env fingerprint changed, rebuilding`).

**Error classes** (`/home/coder/cli-continues/src/errors.ts`):

| Class | Message format | Evidence |
|---|---|---|
| `ContinuesError` | base, name `ContinuesError` | `:12-14` |
| `ParseError(source, filePath, message, opts)` | `[<source>] <message> (<filePath>)` | `:17-27` |
| `SessionNotFoundError(sessionId)` | `Session not found: <id>` | `:30-35` |
| `ToolNotAvailableError(tool)` | `Tool not available: <tool>. Is it installed and on your PATH?` (`tool` is the adapter label, e.g. `Codex CLI`) | `:38-43`, `resume.ts:324` |
| `UnknownSourceError(source)` | `Unknown source: "<source>". Valid sources: <TOOL_NAMES joined ", ">` | `:46-51` |
| `IndexError` | no custom message | `:54-56` |
| `HybridLaunchError(stage, code, message, exitCode?)` | the message as given | `:63-73` |
| `StorageError(filePath, message, opts)` | `<message>: <filePath>` | `:76-85` |

Thrown in the listed command paths: `UnknownSourceError` (`resume.ts`), `ToolNotAvailableError` (`resume.ts:324`), `HybridLaunchError`. Plain `Error` for Windows handoff write failure (`resume.ts:160-162`) and `--debug-prompt` in native mode (`resume.ts:251-253`).

**Error channels by command:**
- `list`, `scan`, `rebuild`, `dump`, `grep`, `resume`, quick-resume: `console.error(chalk.red('Error:'), message)`, exit 1.
- `pick` and the TUI: `clack.log.error(message)`, exit 1.
- `resume` not-found: `console.error(chalk.red('Session not found: <id>'))`, no `Error:` prefix, exit 1.
- `hybrid`: `Hybrid launcher failed at <stage>: <message>` on stderr; non-`HybridLaunchError` rethrows (uncaught).
- Commander errors: Commander's own messages, exit 1.
