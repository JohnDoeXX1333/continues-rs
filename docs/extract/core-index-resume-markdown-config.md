## 0. Port-critical findings

1. **No size thresholds exist.** Inline vs reference is chosen only by the `--reference` flag (`src/commands/resume-cmd.ts:67`). `HandoffOptions.maxConversationBytes` is declared (`src/types/index.ts:353`) and referenced nowhere else. `markdown.ts:192` takes a `_mode` parameter that is never used.
2. **The reference prompt has no blank lines.** The array is passed through `.filter(Boolean)` (`src/utils/resume.ts:219`), which also removes the intentional `''` entries.
3. **Mapper warnings are dropped on the cross-tool path.** `crossToolResume` reads only `mappedArgs`/`extraArgs` from the resolution (`resume.ts:178-180`). `warnings` is computed (`forward-flags.ts:289`) but not displayed in these files.
4. **`supportsCwdLookup` is inert.** It is declared (`src/parsers/registry.ts:68`) and set for claude (`:725`) and one other adapter (`:1061`), but nothing reads it. `getSessionsByCwd` always builds the full global index (`src/utils/index.ts:244-246`).
5. **Adapter failures are silent.** Rejected `parseSessions` results are filtered out without logging (`index.ts:139-143`).
6. **Index record field order is not fixed.** It is whatever the parser's object literal yields. `serializeSessions` spreads the session and overwrites `createdAt`/`updatedAt` in place (`index.ts:71-75`).
7. **Invalid config discards every user override.** On zod failure, `parseUserConfig` returns the bare preset (`src/config/verbosity.ts:547-552`).
8. **No config env var overrides exist.** Discovery is file-based only (`verbosity.ts:565-595`).
9. **`subagentSummary` mislabels Task calls without a type.** It returns `task-output: ...` (`src/utils/tool-summarizer.ts:88-90`) and is called for `Task` (`src/utils/tool-extraction.ts:297`).
10. **Alias names fall back to 5 samples.** The per-category limit map has only canonical keys (`tool-summarizer.ts:96-120`). Default is `DEFAULT_SAMPLE_LIMIT = 5` (`:122`, `:160`). Keys such as `write_file`, `edit_file`, `read_file`, `apply_patch` therefore get 5.
11. **Truncation markers inflate added counts.** The marker `+N lines truncated` starts with `+` (`src/utils/diff.ts:27`), and `countDiffStats` counts it as added (`diff.ts:77`).
12. **Four adapters share binary `code`** (`registry.ts:887`, `:903`, `:925`, with `binaryName: 'code'`). Their `nativeResumeArgs` return `[]` (`:890`, `:906`, `:928`).

---

## 1. Session index cache (`src/utils/index.ts`)

**Paths** (`index.ts:13-15`, `:66`)
- `~/.continues/` (`homeDir()` + `.continues`)
- Global index: `~/.continues/sessions.jsonl`
- Per-source index: `~/.continues/sessions.<source>.jsonl`, one per `ALL_TOOLS` entry (`index.ts:157-159`, written even when empty)
- Saved handoffs: `~/.continues/contexts/<sessionId>.md` (`index.ts:15`, `:269-276`)
- `ensureDirectories()` creates `~/.continues` and `contexts` recursively (`index.ts:87-98`).

**File format**
- Line 1 is the env fingerprint: `#env:<sha256hex>` (`index.ts:21`, `:80`).
- Each following line is `JSON.stringify({...session, createdAt: ISO, updatedAt: ISO})` (`index.ts:69-77`). Dates use `Date.prototype.toISOString()` (millisecond precision, `Z` suffix).
- The file ends with `\n` (`index.ts:81`).
- Key order is the parser's object order, with the spread first. Overwritten date keys keep their original position.
- `loadIndex` strips the `#env:` prefix and empty lines, parses each line, and skips unparseable lines with a debug log (`index.ts:197-225`). It revives dates with `new Date(string)`.

**Env fingerprint** (`index.ts:27-46`)
- For the global index, collect `envVar` and `extraEnvVars` from every adapter (`:30`). For a per-source index, use only that adapter (`:30`, `:112`).
- Deduplicate names (`:31-36`). Each entry is `NAME=<value or "">`, from `process.env[name] || ''` (`:34-35`).
- Sort the entries, join with `|`, and take SHA-256 hex (`:45`).
- Registry sources of env names: e.g. `CLAUDE_CONFIG_DIR` (`registry.ts:722`), `CODEX_HOME` (`:739`), `GEMINI_CLI_HOME` (`:771`), `XDG_DATA_HOME` (`:787`), `CRUSH_DB`, `CRUSH_DB_PATH`, `CRUSH_DATA_DIR`, `CRUSH_GLOBAL_DATA`, `XDG_DATA_HOME` (`:870`), `CONTINUES_CLINE_STORAGE_PATH` (`:886`), `ROO_CODE_STORAGE_PATH` and two aliases (`:901-902`), `KILO_DB` and extras (`:917-918`), `ANTIGRAVITY_HOME` and extras (`:939-942`), `KIMI_SHARE_DIR` (`:957`). A complete list needs the full registry and was not enumerated.

**TTL and staleness** (`index.ts:17-18`, `:103-122`)
- `INDEX_TTL = 5 * 60 * 1000` (300000 ms).
- Age is `Date.now() - stat.mtime` (file mtime, not per-session).
- Rebuild if `age > INDEX_TTL` (strict), then if the stored fingerprint differs, then if the stat or read throws (`index.ts:119-120`, returns true).
- The fingerprint check runs only after the age check passes.

**Rebuild triggers**
- `force` argument: `buildIndex(true)` from `commands/rebuild.ts:16`; `--rebuild` passed through `getSessionsByCwd(currentDir, options.rebuild)` in `commands/pick.ts:71`.
- Stale age, fingerprint mismatch, missing or unreadable file (above).

**Build** (`index.ts:127-162`)
1. `ensureDirectories()`. If not forced and not stale, `loadIndex()`.
2. `Promise.allSettled(Object.values(adapters).map(a => a.parseSessions({ lightweight: true })))` (`:139`).
3. Keep fulfilled results, flatten (`:141-143`).
4. Sort `updatedAt` descending: `b.updatedAt.getTime() - a.updatedAt.getTime()` (`:146`). The comparator is stable, so ties keep adapter order.
5. Write the global file (`:149`), then group by `source` and write every `ALL_TOOLS` source file (`:151-159`).

**Per-source** (`index.ts:167-192`)
- Fresh per-source file: load it (`:174-176`).
- Global fresh but source stale: filter the global load by `source`, rewrite the per-source file, return (`:179-183`). The parsers are not run.
- Otherwise: `adapter.parseSessions(parseOptions)` with default `{ lightweight: true }` (`:170`, `:188`), sort, write (`:189-191`).

**Lightweight mode.** `SessionParseOptions.lightweight` means "favor fast picker/list metadata over exact counts or full timestamp scans" (`src/types/index.ts:47-49`). Parsers were not read, so the exact effect on `lines` and `bytes` is unverified.

**Other helpers**
- `findSession(id)`: first session where `matchesSessionId(s.id, id)` over all sessions (`index.ts:252-255`).
- `getSessionsByCwd(cwd, force)`: `buildIndex` then `filterSessionsForDir` (`index.ts:244-247`).
- `formatSession` (`index.ts:294-304`): `tag = "[" + source + "]"`, padded to 10. Date is `updatedAt.toISOString().slice(0,16).replace('T',' ')`. Repo is `(repo || last cwd segment).slice(0,20).padEnd(20)`. Branch is `slice(0,15).padEnd(15)`. Summary is `slice(0,40)` padded to 40. ID is `shortSessionId(id, 12)`. Template: `` `${source} ${date}  ${repo} ${branch} ${summary.padEnd(40)} ${id}` `` (two spaces after the date).
- `sessionsToJsonl` (`index.ts:309-319`) joins records with `\n` and adds no trailing newline.
- `getCachedContext` reads `contexts/<id>.md` if it exists (`:281-289`).

**Edge case.** `readStoredFingerprint` uses `content.slice(0, content.indexOf('\n'))` (`index.ts:54`). With no newline, `indexOf` returns -1 and the slice drops the last character. Files written by this code always end the first line with `\n`, so this only affects hand-edited files.

---

## 2. Resume (`src/utils/resume.ts`)

**Entry** (`resume.ts:241-263`)
- `actualTarget = target || session.source`.
- `debugPrompt` with same-tool target throws `'--debug-prompt requires a cross-tool handoff target. Use --in <tool> different from the source session.'` (`:250-254`).
- Same tool: `nativeResume` (`:256-258`). Otherwise `crossToolResume` (`:259-262`).
- The CLI rejects `--debug-prompt` without `--in` (`resume-cmd.ts:75-78`).

**Native** (`resume.ts:121-127`)
- `cwd = session.cwd || process.cwd()`.
- `binaryName = requireToolBinaryName(source)`, then `runCommand(binaryName, adapter.nativeResumeArgs(session), cwd)`. No prompt and no forwarding.

**Cross-tool** (`resume.ts:132-181`), in order:
1. `context = extractContext(session, resolveHandoffConfig(contextOptions))` (`:142`).
2. `cwd = session.cwd || process.cwd()` (`:143`).
3. Write `path.join(cwd, '.continues-handoff.md')` with `context.markdown` (`:146-153`). Failure is logged at debug only.
4. `saveContext(context)` writes `~/.continues/contexts/<id>.md` (`:156`). Not inside a try, so an fs error propagates.
5. On Windows, if step 3 failed, throw `Failed to write handoff file to ${localPath}. Cross-tool resume on Windows requires this file. Check directory permissions.` (`:158-163`).
6. Choose the prompt (`:166-170`): Windows always uses `buildWindowsSafePrompt`. Otherwise `inline` uses `buildInlinePrompt`, and `reference` uses `buildReferencePrompt`.
7. If `debugPrompt`: `console.log(prompt)` and return (`:172-175`). This happens before binary resolution, so it works without the target installed. Steps 1-4 have already written files.
8. `binaryName = requireToolBinaryName(target)` (`:177`).
9. `resolved = resolveCrossToolForwarding(target, forwarding)` (`:178`).
10. `defaultInitArgs = getDefaultHandoffInitArgs(target, resolved.extraArgs)` (`:179`).
11. `runCommand(binaryName, [...defaultInitArgs, ...resolved.extraArgs, ...adapter.crossToolArgs(prompt, cwd)], cwd)` (`:180`).

**Prompt templates**

Inline (`resume.ts:187-195`):
- `sourceLabel = getSourceLabels()[source] || source`.
- `sessionFileRef = originalPath ? " (original session: \`" + safePath(originalPath) + "\`)" : ''`.
- `intro = "I'm continuing a coding session from **" + sourceLabel + "**" + sessionFileRef + ". Here's the full context:\n\n---\n\n"`.
- Result: `intro + context.markdown`. The whole markdown goes into argv. No size check.

Reference (`resume.ts:201-221`), lines joined with `\n` after `.filter(Boolean)`:
```
# 🔄 Session Handoff

Picking up a coding session from **${sourceLabel}**. The full context is in `.continues-handoff.md`.

| Detail | Value |
|--------|-------|
| Previous tool | ${sourceLabel} |
| Working directory | `${session.cwd}` |
| Original session file | `${safePath(originalPath)}` |   (only if originalPath)
| Context file | `.continues-handoff.md` |
| Last task | ${summary.slice(0, 80)} |   (only if summary)

Read `.continues-handoff.md` first, then continue the work.
```
After `filter(Boolean)` the blank lines are gone, so the output has no blank lines. Working directory is raw `session.cwd` with no `safePath`.

Windows (`resume.ts:234-236`), single line: `` `Continuing a coding session from ${session.source}. Read the file .continues-handoff.md in the current directory for full context and continue where it left off.` ``. This uses the raw source id, not the label.

**Binary resolution**
- `getToolBinaryCandidates(tool)` = `[adapter.binaryName, ...(adapter.binaryFallbacks ?? [])]` (`resume.ts:27-31`). Example: cursor is `cursor-agent` with fallback `agent` (`registry.ts:818-819`).
- `isBinaryAvailable(name)` spawns `WHICH_CMD` with `stdio: 'ignore'` (`resume.ts:301-307`). `WHICH_CMD` is `where` on Windows, `which` elsewhere (`src/utils/platform.ts:9-12`). Exit 0 means available. Spawn error means unavailable.
- `resolveToolBinaryName` returns the first available candidate, in order (`resume.ts:309-317`). The name is used as-is, not resolved to an absolute path.
- `requireToolBinaryName` throws `ToolNotAvailableError(label)` (`resume.ts:319-325`). Message: `Tool not available: ${tool}. Is it installed and on your PATH?` (`src/errors.ts:38-42`), where `tool` is the adapter label.
- `getAvailableTools` runs the checks in parallel with `allSettled` and keeps the ones that resolve (`resume.ts:330-343`).

**Spawn** (`resume.ts:268-296`)
- `stdio` is `'inherit'`. A `'pipe'` variant exists only when `stdinData` is given, and no caller in these files passes it.
- Unix: `spawn(command, args, { cwd, stdio })`. No `shell`, no `env` option (child inherits `process.env`).
- Windows: `spawn(process.env.ComSpec ?? 'cmd.exe', ['/c', command, ...args], { cwd, stdio })`. Comment states no `shell: true` (avoids DEP0190 and injection).
- `close` with code 0 resolves. Any other code rejects with `Command exited with code ${code}` (so a null code from a signal reads `code null`). `error` rejects with the spawn error.
- The CLI-level handling of that rejection (exit code mapping) is in `commands/resume-cmd.ts` and was not read. Treat it as unverified.

**Working directory.** `resume.ts` never calls `process.chdir`. It passes `cwd` to `spawn`. Commands call `process.chdir(session.cwd)` separately: `commands/_shared.ts:69`, `commands/resume-cmd.ts:100,126,142`, `commands/pick.ts:122,277`, `commands/quick-resume.ts:26`.

**Default codex init args** (`resume.ts:70-88`). For target `codex` only, these are prepended unless the forwarded args already set the key:
- `-c model_reasoning_effort="high"` (`:75-76`)
- `-c model_reasoning_summary="detailed"` (`:79-80`)
- `-c model_supports_reasoning_summaries=true` (`:83-84`)

The quotes are literal characters in the argument. `hasConfigOverride` (`:45-68`) matches `-c`/`--config` followed by `key=`, `-c=key=`, or `--config=key=`, after trimming.

**Config resolution for handoff** (`resume.ts:90-116`)
- `loadConfig(configPath)`. If `preset` is set, `getPreset(preset)` replaces the whole config. An invalid preset is silently ignored (`try/catch`, `:94-100`).
- If `chain === false`, set `agents.claude.chainCompactedHistory = false` (`:102-113`). The default is true (`verbosity.ts:107`, `:221`, `:302`). Flag is `--no-chain` (`src/cli.ts:87`).

**Display command** (`resume.ts:348-366`). Same-tool returns `resumeCommandDisplay(session)`. Cross-tool returns `` `continues resume ${session.id} --in ${target}${suffix}` `` where `suffix` is `" " + formatForwardArgs([...defaultInit, ...extra])` when nonempty.

---

## 3. Forward flags (`src/utils/forward-flags.ts`, mappers in `src/parsers/registry.ts`)

**Tail and raw args**
- `splitTailArgs` splits `process.argv.slice(2)` at the first `--` (`src/cli.ts:29-35`).
- Resume passes `{ rawArgs: rawForwardArgs, tailArgs }` (`cli.ts:211`). `rawForwardArgs` comes from `getExtraCommandArgs(command, 1)` (`cli.ts:201`).
- Pick uses `[...rawForwardArgs, ...tailArgs]` (`cli.ts:165`). The default TUI uses `forwardArgs: tailArgs` (`cli.ts:140`).
- `gatherRawForwardArgs` = `[...rawArgs, ...tailArgs]` (`forward-flags.ts:333-335`, `:347`). Raw args come before tail args.

**Canonical keys** (`forward-flags.ts:3-32`): `model yolo force allowAll fullAuto dangerouslyBypass dangerouslySkipPermissions sandbox askForApproval permissionMode approvalMode plan mode addDir includeDirectories allowedTools disallowedTools allowTool denyTool agent debug logLevel mcpConfig allowedMcpServerNames additionalMcpConfig approveMcps cd workspace config`.

**FLAG_SPECS** (`forward-flags.ts:68-98`). Format is `names` and `valueMode`:

| key | names | valueMode |
|---|---|---|
| dangerouslyBypass | `--dangerously-bypass-approvals-and-sandbox` | none |
| dangerouslySkipPermissions | `--dangerously-skip-permissions` | none |
| fullAuto | `--full-auto` | none |
| askForApproval | `--ask-for-approval`, `-a` | required |
| approvalMode | `--approval-mode` | required |
| permissionMode | `--permission-mode` | required |
| allowedMcpServerNames | `--allowed-mcp-server-names` | required |
| additionalMcpConfig | `--additional-mcp-config` | required |
| includeDirectories | `--include-directories` | required |
| disallowedTools | `--disallowed-tools`, `--disallowedTools` | required |
| allowedTools | `--allowed-tools`, `--allowedTools` | required |
| allowTool | `--allow-tool` | required |
| denyTool | `--deny-tool` | required |
| approveMcps | `--approve-mcps` | none |
| addDir | `--add-dir` | required |
| agent | `--agent` | required |
| logLevel | `--log-level` | required |
| mcpConfig | `--mcp-config` | required |
| workspace | `--workspace` | required |
| sandbox | `--sandbox`, `-s` | optional |
| model | `--model`, `-m` | required |
| yolo | `--yolo`, `-y` | none |
| allowAll | `--allow-all` | none |
| force | `--force`, `-f` | none |
| debug | `--debug`, `-d` | optional |
| plan | `--plan` | none |
| mode | `--mode` | required |
| cd | `--cd`, `-C` | required |
| config | `--config`, `-c` | required |

**Matching rules** (`forward-flags.ts:109-180`)
- Specs are tried in table order; the first match wins. A token matches a name exactly or as `name=value` (`splitInlineValue`, `:104-107`).
- `none`: an occurrence with `value: true`. An inline `=value` is accepted and ignored (`:121-126`).
- Inline `name=value` gives the value directly (`:128-133`).
- Otherwise the next token is consumed if it exists and does not start with `-` (`isOptionLike`, `:100-102`, `:135-141`).
- `optional` with no consumable next token gives `value: true` (`:143-148`). So `--debug trace` consumes `trace`, and `--sandbox` followed by a flag does not.
- `required` with no value: the token is left in passthrough and nothing is recorded (`:150-151`).

**Resolution** (`forward-flags.ts:280-312`)
- `ForwardFlagMapContext` has `consume*` helpers that mark raw indices consumed (`:238-270`). `all()` filters out consumed indices and sorts by position (`:208-212`).
- `resolveWith(mapper)`: `mappedArgs = mapper(ctx).mappedArgs`, `passthroughArgs = tokens not consumed`, `extraArgs = [...mappedArgs, ...passthroughArgs]` (`:285-288`).
- `warnings = [...ctx.warnings, ...(result.warnings || [])]`. `ctx.warnings` is never pushed to in these files, so only mapper warnings can appear.
- With no mapper, or no tokens: `extraArgs = tokens` raw (`:300-309`).

**Helpers**
- `splitCsv`: split each value on `,`, trim, drop empty (`:186-191`).
- `parseBooleanLike`: true for `1 true yes on enabled`, false for `0 false no off disabled`, case-insensitive, otherwise undefined (`:193-199`).
- `normalizeAgentSandbox` (`:314-322`): enabled for `enabled on true 1 read-only workspace-write`; disabled for `disabled off false 0 danger-full-access`.
- `formatForwardArgs` (`:324-331`): arg is bare if it matches `/^[A-Za-z0-9_./:=-]+$/`, else `JSON.stringify(arg)`.

**Per-target mappers** (`src/parsers/registry.ts`). Each is registered via `mapHandoffFlags` (`registry.ts:730` claude, `:746` codex, `:762` copilot, `:778` gemini, `:794` opencode, `:809` droid, `:825` cursor, `:841` amp, `:856` kiro, `:876` crush). Kimi and grok have mapper functions (`:545`, `:676`); their registration lines were not confirmed.

- **codex** (`:105-163`). Auto-approve (`yolo`, `force`, `allowAll`, `dangerouslyBypass`, `dangerouslySkipPermissions`) emits `--dangerously-bypass-approvals-and-sandbox` and warns `Codex precedence: auto-approve flags override --full-auto, --sandbox, and --ask-for-approval.` (`:114-120`). Else `fullAuto` emits `--full-auto` with warning `Codex precedence: --full-auto overrides --sandbox and --ask-for-approval.` (`:121-127`). Else `--sandbox <v>` and `--ask-for-approval <v>` (latest string). Then `--model`, `--add-dir` per CSV item (`addDir`, `includeDirectories`), `--cd` (`cd`, `workspace`), and `--config <v>` for each `config` string.
- **claude** (`:219-285`). Auto-approve emits `--dangerously-skip-permissions` and, if `permissionMode` or plan was set, warns `Claude precedence: auto-approve flags override permission-mode planning options.` Else `--permission-mode <v>`, or `--permission-mode plan` for plan flags. Then `--model`, `--add-dir`, `--allowed-tools`, `--disallowed-tools` (`disallowedTools`, `denyTool`), `--agent`, `--debug [value]`, and `--mcp-config` for each `mcpConfig`/`additionalMcpConfig`.
- **gemini** (`:165-217`). Auto emits `--approval-mode yolo`. Else `--approval-mode <v>`, else `plan` for plan flags. `--sandbox` only for boolean true or truthy string. `--model`, `--debug`, `--include-directories`, `--allowed-tools` (`allowedTools`, `allowTool`), `--allowed-mcp-server-names`. No warnings.
- **droid** (`:287-346`). Auto (or `fullAuto`, `askForApproval=never`, or `approvalMode=yolo`) emits `--skip-permissions-unsafe`. Warnings: `Droid precedence: auto-approve mapping overrides unsupported ask-for-approval values.`; `Droid: --approval-mode is not supported by droid exec and was ignored.`. Non-auto with ask/sandbox/approval-mode: `Droid: --ask-for-approval and --sandbox are not supported by droid exec and were ignored.`. Then `--model`, `--cwd` (`workspace`, `cd`).
- **opencode** (`:348-399`). Any auto, fullAuto, ask, sandbox, approvalMode, or permissionMode consumes them and warns `OpenCode: auto-approval, permission, and sandbox forwarding flags are not supported and were ignored.` Then `--model`, `--agent`, `--log-level`.
- **amp** (`:401-448`). Auto emits `--dangerously-allow-all`. Warnings: `Amp precedence: auto-approve mapping overrides unsupported ask-for-approval values.`; `Amp: --approval-mode is not supported and was ignored.`. Non-auto ask/sandbox warns `Amp: --ask-for-approval and --sandbox are not supported and were ignored.`. No other args.
- **copilot** (`:450-499`). `allowAll` only (every auto occurrence is allowAll) emits `--allow-all`. Otherwise any auto emits `--yolo`. Then `--model`, `--add-dir`, `--allow-tool`, `--deny-tool`, `--agent`, `--log-level`, `--additional-mcp-config` (`additionalMcpConfig`, `mcpConfig`). No warnings.
- **cursor-agent** (`:501-543`). Auto or fullAuto emits `--yolo`. `--model`. Sandbox normalized to `--sandbox enabled|disabled`. Plan emits `--plan`. `workspace`/`cd` emits `--workspace`. `approveMcps` boolean emits `--approve-mcps`.
- **kimi** (`:545-602`). Auto, fullAuto, `approvalMode=yolo`, or `askForApproval=never` emits `--yolo`. Otherwise ask/sandbox/approvalMode warn `Kimi: --ask-for-approval, --approval-mode, and --sandbox are not supported and were ignored.`. Then `--model`, `--add-dir`, `--work-dir` (`workspace`, `cd`), `--agent`.
- **kiro** (`:604-641`). Auto or fullAuto or yolo or never emits `--trust-all-tools`. Otherwise warns `Kiro: --ask-for-approval, --approval-mode, and --sandbox are not supported and were ignored.`. Then `--agent`.
- **crush** (`:643-674`). Auto emits `--yolo`. Otherwise warns `Crush: --ask-for-approval, --approval-mode, and --sandbox are not supported and were ignored.`. No other args.
- **grok** (`:676-714`). Auto emits `--always-approve`. Else `--permission-mode <v>` or `plan`. `--model`, `--cwd` (`cd`, `workspace`), `--debug`. No warnings.

---

## 4. Handoff markdown (`generateHandoffMarkdown`, `src/utils/markdown.ts:184-350`)

**Signature**: `(session, messages, filesModified, pendingTasks, toolSummaries = [], sessionNotes?, config = getPreset('standard'), _mode = 'inline', timeline = [])`.

**Output**: `lines.join('\n')` with no trailing newline. Blank spacing is pushed as pairs of `''`, so many sections end with a blank line.

**Path helpers**
- `_home = os.homedir()` (`markdown.ts:32`).
- `safePath(p)` (`:33-36`): if `p === home` or starts with `home + sep`, replace the home prefix with `~`. Then escape each backtick as `` \` ``.
- `displayPath(p, cwd, config)` (`:38-45`):
  - `pathPolicy === 'raw'`: `p` with backticks escaped.
  - If `cwd` and `pathIsInside(p, cwd)`: `rel = p === cwd ? '.' : './' + p.slice(cwd.length).replace(/^\/+/,'')`, backticks escaped.
  - Otherwise `safePath(p)`.
- `pathIsInside` (`:47-52`): requires `candidate` to start with `/`. Strips trailing slashes. Equal or startsWith `root + '/'`.
- Working Directory calls `displayPath(cwd, undefined)`, so it gets home-relative only (`:209`). Session File, Files Modified, and Session Origin pass `session.cwd` as the root (`:213`, `:313`, `:333`). Project directory in Session Origin passes undefined (`:336`).

**Dates and durations**
- `formatTimestamp(d)` (`:54-59`): `d.toISOString().replace('T',' ').replace(/\.\d{3}Z$/,' UTC')`. Example: `2026-10-31 12:00:00 UTC`.
- `formatDuration(ms)` (`:61-66`): if `ms < 60000`, `` `${Math.max(1, Math.round(ms/1000))} sec` ``; else `` `${Math.round(ms/60000)} min` ``.
- `truncateWithMarker(text, max)` (`:68-71`): if `len > max`, `` `${text.slice(0,max)}\n\n[...${(len-max).toLocaleString()} chars omitted]` ``. `toLocaleString` is locale-dependent. The port must produce en-US grouping (`1,234`) to match.

**Section order** (`markdown.ts:199-349`)

1. Title and table header:
```
# Session Handoff Context


## Session Overview

| Field | Value |
|-------|-------|
```
2. Rows, in this order:
   - `| **Source** | ${sourceLabel} |`. Label from `adapter.label` (`:75-80`).
   - `` | **Session ID** | `${session.id}` | ``
   - `` | **Working Directory** | `${displayPath(cwd, undefined)}` | ``
   - if `originalPath`: `` | **Session File** | `${displayPath(originalPath, cwd)}` | ``
   - if `repo`: `| **Repository** | ${repo}` plus ` @ \`${branch}\`` if branch, then ` |`
   - if `model`: `| **Model** | ${model} |`
   - if `gitSha`: `` | **Git SHA** | `${gitSha.slice(0,12)}` | ``
   - if `sessionNotes.model` differs from `session.model`: another `| **Model** |` row (`:225-227`).
   - always: `| **Last Active** | ${formatTimestamp(updatedAt)} |`
   - if `tokenUsage` and (input > 0 or output > 0): `| **Tokens Used** | ${in.toLocaleString()} in / ${out.toLocaleString()} out |`
   - if `cacheTokens` and (read > 0 or creation > 0): `| **Cache Tokens** | ${read} read / ${creation} created |` (locale grouping)
   - if `thinkingTokens > 0`: `| **Thinking Tokens** | ${n.toLocaleString()} |`
   - if `activeTimeMs` (truthy): `| **Active Time** | ${formatDuration(ms)} |`
   - always: `| **Files Modified** | ${filesModified.length} |`
   - always: `| **Messages** | ${messages.length} |`. This is the array passed in, not the total session count.
   - then `''`, `''`.
3. **Source Fidelity** (`:151-178`), only if `rawAccess` or nonempty warnings:
   - heading `## Source Fidelity` then `''`
   - `- **Raw source**: ${kind} at ${location}`. `kind` is `SQLite database` for sqlite, otherwise the raw string. `location` is `path redacted by parser` if redacted, else `` `${displayPath(path, cwd)}` ``.
   - one `- **Fidelity warning**: ${w}` per warning. Each warning has whitespace collapsed (`/\s+/g` to a space) and trimmed. Empty results are dropped.
   - then `''`, `''`.
4. `## Summary`, then `''`, then `> ${session.summary}`, `''`, `''`. Only if `summary`. Not escaped; a newline in the summary breaks the blockquote.
5. `## Session Context (Compacted)`, then `> ${compactSummary}`. Only if `sessionNotes.compactSummary` (`:262-268`).
6. `## Current State`, then `truncateWithMarker(content, handoff.finalAnswerChars)`. Uses the last `assistant` message with truthy `content` (`:270-277`).
7. `## Subagent Results` (see below), if `subagentResults` nonempty (`:280-282`).
8. `## Key Decisions`, then `- ${thought}` for `reasoning.slice(0, thinking.maxHighlights)`. Only if `reasoning` nonempty (`:284-292`).
9. `## Reasoning Chain` (see below), if `reasoningSteps` nonempty (`:295-297`).
10. `## Recent Conversation` (see below). Only if events exist (`:299`).
11. `## Tool Activity`, then the rendered sections, then `''`. Only if `includeToolAppendix` and `toolSummaries` nonempty (`:302-307`).
12. `## Files Modified`, then `` - `${displayPath(file, cwd)}` `` for each file, then `''`, `''` (`:309-317`). Not capped.
13. `## Pending Tasks`, then `- [ ] ${task}` for each, then `''`, `''` (`:319-327`). Not capped here; `maxTasks` is applied upstream (not read).
14. `## Session Origin` if `originalPath` (`:329-341`):
```
## Session Origin

This session was extracted from **${label}** session data.
- **Session file**: `${displayPath(originalPath, cwd)}`
- **Session ID**: `${session.id}`
- **Project directory**: `${displayPath(cwd, undefined)}`   (only if cwd)

> To access the raw session data, inspect the file path above.

```
The trailing `''` comes from the final push.
15. Footer (`:343-347`):
```
---

**You are continuing this session. Pick up exactly where it left off — review the conversation above, check pending tasks, and keep going.**
```
The em dash is in the source and must be kept.

**Not rendered** by this function: `externalToolResults`, `lifecycle`, `bootstrap`, `sourceMetadata`, `fileHistorySnapshots`, `SessionNotes.model` beyond the duplicate row, `SessionEvent.filePaths`, `SessionEvent.isFinalAnswer`.

**Recent Conversation** (`renderRecentActivity`, `:359-435`)
- `window = handoff.timelineWindow`. `messageWindow = min(window, recentMessages)`.
- If `window <= 0`: no events. If `timeline` nonempty: sort by `sequence`, take last `window`. Else `messagesToTimeline(messages.slice(-messageWindow))` (`:364-371`).
- Heading `## Recent Conversation`, then `''`.
- `timestamp = event.timestamp ? " (" + formatTimestamp(ts) + ")" : ''`.
- `message`: role label `User` / `System` / else `Assistant`. Header `### ${role}${timestamp}`, `''`. Body: `content.slice(0, maxMessageChars) + (len > max ? '…' : '')`. The ellipsis is U+2026 with no count. Empty content gives no body line. Then `''`.
- `tool_call` / `tool_result`: label `Tool Call` / `Tool Result`. Header `### ${label}${name}${status}${timestamp}`, with `name = ': ' + toolName` and `status = ' ' + status`. Then `''`.
  - If `arguments` nonempty: `Arguments:`, `` ```json ``, `truncateWithMarker(JSON.stringify(args), 500)`, `` ``` ``, `''`.
  - If `result`: `truncateWithMarker(result, maxMessageChars)`, `''`. Else if `content`: same with `content`, `''`.
- `lifecycle` / `metadata` / `warning` / `reasoning`: titles `Lifecycle`, `Metadata`, `Note`, `Note`. Header `### ${title}${status}${timestamp}` (no tool name). If `content`: `truncateWithMarker(content, maxMessageChars)`. Else if `metadata`: `` ```json ``, `truncateWithMarker(JSON.stringify(metadata), 500)`, `` ``` ``. Then `''`.
- The function returns the lines and a final `''`.

**Tool Activity** (`renderToolActivity`, `:504-545`)
- `groupMcpByNamespace(summaries, caps.mcpTaskAsk)` (`:456-500`): an entry with category `mcp` and name starting `mcp__` with at least 3 `__` parts is grouped by `parts[1]`. Groups of 2 or more become `{ name: 'MCP: ' + ns, count: sum, errorCount: sum only if > 0, samples: first mcpSampleCap samples }`. Singletons are kept unchanged.
- Sort by `CATEGORY_ORDER` of the tool name (`:507`). Unknown names get 10.
- Each section is followed by `''` (`:541`).

Dispatch by `detectCategory(tool)` (`:548-553`): the first sample's `data.category`, else `classifyToolName(name) || 'mcp'`. Note: `reasoning` has no case, so it falls to the fallback.

**Category sort orders** (`:110-131`): shell 0 (`SHELL_TOOLS`), write 1, edit 2, read 3, grep 4, glob 5, search 6, fetch 7, task 8 (`TASK_TOOLS`, `TASK_OUTPUT_TOOLS`), ask 9, other 10.

**Section renderers**

- **Shell** (`:557-607`). Header `### Shell (${count} calls${errorStr})`, `''`, where `errorStr = tool.errorCount ? ", N errors" : ''`. Detailed samples are `slice(0, shell.maxSamples)`. Remainder line: `*...and ${remaining} more shell calls${allOk}*` with `allOk = !errorCount ? ' (all exit 0)' : ''`. Sample:
  - no shell data: `` > `${summary}` `` then `''`.
  - `` > `$ ${command}` ``
  - if `exitCode !== undefined`: `> Exit: ${exitCode}` plus `  **[ERROR]**` (two spaces) if errored.
  - if `stdoutTail`: `> ```` then `> ${line}` for each of the first `shell.stdoutLines` lines, then `> ```` .
  - else if errored and `errorMessage`: same fenced block with error lines.
  - then `''`.
- **Write** (`:611-679`). Header `### Write (...)`. Detailed = first `write.maxSamples`. Sample header: `` > **`${filePath}`**${newTag}${statsTag} `` with `newTag = ' (new file)'` if `isNewFile`, `statsTag = ' (+N lines)'` if `diffStats`. Diff body: split on `\n`, drop lines starting with `---` or `+++`, cap at `write.diffLines`. Fence `> ```diff`, each `> ${line}`, `> ```. If truncated: `> *+${n} lines truncated*`. If `errorMessage`: `> **Error:**`, fence, first 3 lines (hardcoded). Overflow samples (beyond detailed, only category `write`): `` `${filePath}` `` plus ` (+a -r)`, joined with `, `, appended as `: list`. Remainder: `*...and ${remaining} more writes${fileList}*`.
- **Edit** (`:683-748`). Same as Write with `### Edit`, header stats ` (+a -r lines)`, remainder `more edits`, `edit.maxSamples`, `edit.diffLines`.
- **Read** (`:752-779`). Header `### Read (...)`. Entry `` - `${filePath}`${range} `` where `range` is ` (lines S-E)` if both, ` (from line S)` if only start. Remainder `- *...and N more files read*`. Caps: `read.maxSamples`.
- **Grep** (`:783-803`). Entry `` - `"${pattern}"`${path}${count} `` where `path = ' in `' + targetPath + '`'` and `count = ' — N matches'` (em dash in source). Remainder `- *...and N more grep searches*`. Cap `grep.maxSamples`.
- **Glob** (`:807-826`). Entry `` - `${pattern}`${count} `` with `count = ' — N files'`. Remainder `- *...and N more glob calls*`.
- **Compact** (`:830-853`). Heading `### ${label} (${count} calls${errorStr})`, labels Search, Fetch, Task, Ask, MCP. Cap: search and fetch use `grep.maxSamples`, others use `mcp.maxSamplesPerNamespace`. Each entry `- ${formatCompactSample}`. Remainder `- *...and N more*`.
  - search: `"${query}"` + ` — N results` + ` "${preview.slice(0,60)}..."` (the `...` is always appended).
  - fetch: `` `${url}` `` + ` — "${preview}..."`.
  - task: `"${description}"` + ` (type: \`${agentType}\`)` + ` — "${resultSummary}"`.
  - ask: `"${question}"`.
  - mcp: `` `${toolName}(${params})` `` (params only if set) + ` — "${result}"`.
- **Fallback** (`:942-951`). `### ${tool.name} (${count} calls)`, `''`, first 5 samples as `` - `${summary}` ``, remainder `- *...and N more*` with `N = count - min(samples.length, 5)`. Used for `reasoning` and unknown categories.

**Subagent Results** (`:888-918`)
- `## Subagent Results`, `''`.
- Per result: `### ${description} (${taskId})`.
- If `completed` and `result`: truncate to `task.subagentResultChars` plus `\u2026`, then each line `> ${line}`.
- Else if `completed`: `> ✅ Completed`.
- Else: `` > \u26a0\ufe0f ${capitalize(status)} `` (`Killed`, `Error`).
- If `toolCallCount > 0`: `> Tools used: N`. Then `''`.
- Ends with an extra `''`.

**Reasoning Chain** (`:922-938`)
- Heading `## Reasoning Chain`, `''`.
- Per step: `**${capitalize(purpose)}** (step ${stepNumber}/${totalSteps})`. Thought is cut to 200 chars plus `\u2026` if longer.
- Line `${stepNumber}. ${label}: ${thought}`. If `nextAction`, append `\n   \u2192 Next: ${nextAction}`.
- `outcome` is not rendered.

---

## 5. Tool summarizer and extraction

**Helpers** (`src/utils/tool-summarizer.ts`)
- `truncate(s, max)` (`:14-17`): if longer, `s.slice(0, max-3) + '...'`.
- `extractExitCode` (`:20-24`): `/exit(?:ed with)? code[:\s]+(\d+)/i`.
- `withResult(summary, result)` (`:27-30`): `summary + ' → "' + truncate(result, 80) + '"'` if result.
- `shellSummary(cmd, result)` (`:33-42`): `` `$ ${truncate(cmd,80)}` `` plus ` → exit N` if an exit code, else ` → "truncate(result,80)"`.
- `fileSummary(op, path, diffStat?, isNew?)` (`:45-58`): `` `${op} ${path}` `` plus ` (new file)` if new, else ` (+a -r lines)` if diffStat.
- `grepSummary` (`:61-63`): `` `grep "${pattern}" ${target||''}`.trim() ``.
- `globSummary`: `glob "${pattern}"`. `searchSummary`: `search "${truncate(q,60)}"`. `fetchSummary`: `fetch ${truncate(url,80)}`.
- `mcpSummary(name, args, result?)` (`:81-85`): `name(args)` plus ` → "truncate(result,80)"`.
- `subagentSummary(desc, type?)` (`:88-91`): `task "${truncate(d,60)}" (${type})` if type, else `task-output: ${truncate(d,80)}`.

**SummaryCollector** (`tool-summarizer.ts:141-191`)
- State: `Map<category, {count, errorCount, samples[]}>`, `Set<filePath>`, `categoryLimits`.
- Constructor uses `getPreset('standard')` if no config (`:147`).
- `add(category, summary, opts?)` (`:152-170`): increments `count`, increments `errorCount` if `isError`. Pushes `{summary, data?}` while `samples.length < limits[category] ?? 5`. Adds `filePath` to the set when `isWrite && filePath`. No dedupe of samples; the file set dedupes.
- `trackFile(path)`: add to file set only.
- `getSummaries()` (`:178-185`): insertion order of the Map. `errorCount` included only if > 0.
- `getFilesModified()`: set in insertion order.

**Category limits** (`:96-120`):
- `Bash`, `shell` → shell.maxSamples
- `Write`, `write` → write.maxSamples
- `Edit`, `edit` → edit.maxSamples
- `Read`, `read` → read.maxSamples
- `Grep`, `Glob`, `WebSearch`, `WebFetch` → grep.maxSamples
- `Task`, `TaskOutput`, `AskUserQuestion` → mcp.maxSamplesPerNamespace
- Everything else (aliases, `mcp__*`, `reasoning`) → 5

**Extraction** (`src/utils/tool-extraction.ts:91-372`, `extractAnthropicToolData`)
- Pass 1 (`:111-132`): map `tool_use_id` to `{text, isError}`. Text is the `string` content, or the first `type:'text'` block's text. Truncated to `firstPassMaxChars = max(shell.maxChars, write.maxChars, edit.maxChars, mcp.resultChars, task.subagentResultChars, thinkingTools.maxReasoningChars)` (`:102-109`).
- Pass 2 (`:135-369`): skip names in `SKIP_TOOLS` (`:141`). `input = tu.input || {}`. `fp = input.file_path || input.path`. Branch order: shell, read, write, edit, grep, glob, fetch, search, task, task-output, ask, then `name.startsWith('mcp__') || name.includes('___') || name.includes('-')` (MCP or reasoning), else generic.
- Shell (`:149-164`): `cmd = input.command || input.cmd`. `exitCode = extractExitCode(result)`. `errored = isError || (exitCode !== undefined && exitCode !== 0)`. `stdoutTail = extractStdoutTail(result, shell.stdoutLines)`. `errorMessage = result.slice(0, shell.maxChars)` if errored. Collector key `Bash`.
- Read (`:165-180`): `lineStart = offset || start_line`. `lineEnd = limit ? (lineStart||1) + limit - 1 : end_line`. Summary `withResult(fileSummary('read', fp), result?.slice(0,80))`. Key = raw name.
- Write (`:181-212`): `content = input.content || input.file_text`. `isNewFile` is true for `Create`, `create`, `create_file`. Otherwise if result matches `/\b(created|new file|overwr)/i`, true only for `created|new file`. Else undefined. Diff via `formatNewFileDiff(content, fp, 200)`. Error: `result.slice(0, write.maxChars)` if isError. Key = raw name. `isWrite: true`.
- Edit (`:213-246`): `oldStr = old_string || old_str`, `newStr = new_string || new_str`, `patchText = input || patch || content`. `patchFiles` parsed from patch headers. `targetPath = fp || patchFiles[0] || ''`. If old or new: `formatEditDiff(old, new, targetPath, 200)`. Else if patch and files: `truncate(patchText, edit.maxChars)`. Each patch file tracked via `trackFile`.
- Grep (`:247-259`): `pattern = pattern || query`, `targetPath = input.path`, `matchCount = parseMatchCount(result)`. Key `Grep`.
- Glob (`:260-269`): `pattern = pattern || path`, `resultCount = parseFileCount(result)`. Key `Glob`.
- Fetch (`:270-277`): `url = input.url`, `resultPreview = result.slice(0,100)`. Key `WebFetch`.
- Search (`:278-288`): `query = input.query`, `resultCount`, `resultPreview` (100). Key `WebSearch`.
- Task (`:289-297`): `description`, `agentType = subagent_type`. Key `Task`.
- TaskOutput (`:298-307`): `description = content || result`, `resultSummary` (100). Key `TaskOutput`.
- Ask (`:308-311`): `question = truncate(question || prompt || '', 80)`. Summary `ask: "${question}"`. Key `AskUserQuestion`.
- MCP/reasoning (`:312-350`): if `extractReasoning` and name includes `think` (case-insensitive, `isThinkingTool` at `:377-379`): `thought`, `outcome` truncated to `maxReasoningChars`. `next_action` is string or JSON. `step_number` if number. Summary `reasoning step #N: ${truncate(thought||outcome||'thinking', 60)}`. Else `params = truncateParams(input, paramChars)` and `result.slice(0, resultChars)`. Summary `mcpSummary(name, JSON.stringify(input).slice(0, paramChars), result?.slice(0,80))`.
- Generic (`:351-367`): same as MCP, summary `withResult(name + '(' + JSON.stringify(input).slice(0, paramChars) + ')', result?.slice(0,80))`.
- `truncateParams` (`:400-407`): `key=value` pairs joined with `, `, values truncated.
- `parseMatchCount` (`:410-414`): `/(?:found|matched)\s+(\d+)/i`, else `/(\d+)\s+(?:match|result|hit)/i`.
- `parseFileCount` (`:417-421`): `/(?:found|returned)\s+(\d+)/i`, else `/(\d+)\s+(?:file|match|result|entr)/i`.
- `extractPatchFilePaths` (`:386-397`): `*** Add|Update|Delete File: X` or `---`/`+++` with optional `a/` or `b/`, excluding `/dev/null`.
- `extractThinkingHighlights` (`:428-453`): first segment split on `.` or newline, trimmed, for thinking blocks longer than 20 chars, truncated to 200.

---

## 6. Config and verbosity (`src/config/verbosity.ts`, `src/config/index.ts`)

**Exports**: `PresetName`, `VerbosityConfig`, `getPreset`, `loadConfig`, `mergeConfig`, `VerbosityConfigSchema` (`config/index.ts:3-4`).

**Discovery** (`verbosity.ts:565-595`), first existing file that parses wins:
1. Explicit path from `--config` (`path.resolve`).
2. `./.continues.yml` (`process.cwd()`).
3. `~/.continues/config.yml`.
4. Built-in `standard` preset.

A missing explicit path falls through silently (debug log only). A YAML parse error logs a warn and continues to the next candidate. Only `.continues.yml` is checked in cwd (no alternate names).

**Merge** (`verbosity.ts:490-522`)
- `parseUserConfig` (`:529-553`): base = preset named by `raw.preset` if it is a valid name, else `standard`. Then `deepMerge(base, raw)`. Objects merge key by key. Arrays and primitives replace. `undefined` is skipped; `null` is assigned.
- Validate with `VerbosityConfigSchema.safeParse`. Unknown keys are stripped by zod. On failure, warn and return the **bare base** (`:547-552`).
- Non-object YAML returns `standard` with a warn (`:530-533`).

**Env vars**: none in config. `CONTINUES_DEBUG` belongs to the logger (`src/logger.ts:77`).

**CLI preset override** (`resume.ts:90-100`): `--preset` replaces the whole config with `getPreset`, dropping file overrides. Invalid names keep the loaded config.

**Schema** (zod, `verbosity.ts:26-138`). All `z.number().int().min(0)` unless noted.

| path | fields (default) |
|---|---|
| top | `preset` (enum `minimal|standard|verbose|full`, default `standard`), `recentMessages` (10), `maxMessageChars` (500) |
| shell | `maxSamples` (8), `stdoutLines` (5), `stderrLines` (5), `maxChars` (2000), `showCommand` (true), `showExitCode` (true) |
| read | `maxSamples` (20), `maxChars` (0), `showLineRange` (true) |
| write | `maxSamples` (5), `diffLines` (200), `maxChars` (5000) |
| edit | `maxSamples` (5), `diffLines` (200), `maxChars` (5000) |
| grep | `maxSamples` (10), `maxChars` (500), `showPattern` (true), `matchLines` (5) |
| mcp | `maxSamplesPerNamespace` (5), `paramChars` (100), `resultChars` (100), `thinkingTools.extractReasoning` (true), `thinkingTools.maxReasoningChars` (500) |
| task | `maxSamples` (5), `includeSubagentResults` (true), `subagentResultChars` (500), `recurseSubagents` (false) |
| thinking | `include` (true), `maxChars` (1000), `maxHighlights` (5) |
| compactSummary | `maxChars` (500) |
| pendingTasks | `extractFromThinking` (true), `extractFromSubagents` (true), `maxTasks` (10) |
| handoff | `finalAnswerChars` (4000), `timelineWindow` (20), `includeToolAppendix` (true), `pathPolicy` (enum `home-relative|raw`, default `home-relative`) |
| agents.claude | `filterProgressEvents` (true), `parseSubagents` (true), `parseToolResultsDir` (true), `separateHumanFromToolResults` (true), `chainCompactedHistory` (true), `chainMaxDepth` (2), `chainSummaryChars` (800) |

`agents` is an object with `claude` plus a catchall of boolean/number/string records (`:112-118`).

**Presets** (`verbosity.ts:147-469`). The comments give rough sizes (`~2KB`, `~8KB`, `~30KB`, unlimited). These are not enforced.

Values in order: minimal / standard / verbose / full.

- recentMessages: 3 / 10 / 20 / 50
- maxMessageChars: 200 / 500 / 2000 / 10000
- shell.maxSamples: 3 / 8 / 15 / 999
- shell.stdoutLines: 3 / 5 / 20 / 100
- shell.stderrLines: 3 / 5 / 20 / 100
- shell.maxChars: 500 / 2000 / 8000 / 50000
- shell.showCommand, showExitCode: true in all four
- read.maxSamples: 5 / 20 / 50 / 999
- read.maxChars: 0 / 0 / 500 / 10000
- read.showLineRange: false / true / true / true
- write.maxSamples: 3 / 5 / 15 / 999
- write.diffLines: 20 / 200 / 500 / 999
- write.maxChars: 1000 / 5000 / 10000 / 50000
- edit: identical to write in all four presets
- grep.maxSamples: 3 / 10 / 20 / 999
- grep.maxChars: 200 / 500 / 1000 / 10000
- grep.showPattern: true in all four
- grep.matchLines: 2 / 5 / 10 / 50
- mcp.maxSamplesPerNamespace: 1 / 5 / 10 / 999
- mcp.paramChars: 50 / 100 / 500 / 10000
- mcp.resultChars: 50 / 100 / 1000 / 10000
- mcp.thinkingTools.extractReasoning: false / true / true / true
- mcp.thinkingTools.maxReasoningChars: 0 / 500 / 2000 / 10000
- task.maxSamples: 2 / 5 / 10 / 999
- task.includeSubagentResults: false / true / true / true
- task.subagentResultChars: 0 / 500 / 2000 / 10000
- task.recurseSubagents: false / false / true / true
- thinking.include: false / true / true / true
- thinking.maxChars: 0 / 1000 / 5000 / 50000
- thinking.maxHighlights: 0 / 5 / 10 / 50
- compactSummary.maxChars: 200 / 500 / 1000 / 5000
- pendingTasks.extractFromThinking: false / true / true / true
- pendingTasks.extractFromSubagents: false / true / true / true
- pendingTasks.maxTasks: 5 / 10 / 20 / 100
- handoff.finalAnswerChars: 2000 / 4000 / 8000 / 20000
- handoff.timelineWindow: 8 / 20 / 40 / 200
- handoff.includeToolAppendix: true in all four
- handoff.pathPolicy: `home-relative` in all four
- agents.claude.filterProgressEvents: true / true / true / false
- agents.claude.parseSubagents: false / true / true / true
- agents.claude.parseToolResultsDir: false / true / true / true
- agents.claude.separateHumanFromToolResults: false / true / true / true
- agents.claude.chainCompactedHistory: true in all four
- agents.claude.chainMaxDepth: 1 / 2 / 4 / 8
- agents.claude.chainSummaryChars: 300 / 800 / 2000 / 5000

`getPreset` returns `structuredClone` (`:510-517`). Unknown name throws `Unknown verbosity preset "X". Valid presets: minimal, standard, verbose, full`.

**Note.** The `*.maxSamples` in the collector and renderers map to these fields (see sections 4 and 5). `DisplayCaps` is built from the config (`markdown.ts:95-105`).

---

## 7. Types

**`src/types/index.ts`**

- `UnifiedSession` (`:13-40`): `id: string`, `source: SessionSource`, `cwd: string`, `repo?`, `branch?`, `gitSha?`, `summary?`, `lines: number`, `bytes: number`, `createdAt: Date`, `updatedAt: Date`, `originalPath: string`, `model?`.
- `SessionParseOptions` (`:43-50`): `cwd?`, `limit?`, `lightweight?`.
- `ConversationMessage` (`:53-64`): `role: 'user'|'assistant'|'system'`, `content: string`, `timestamp?: Date`, `toolCalls?: ToolCall[]`, `sourceId?`, `sourceParentId?`, `isMeta?`.
- `ToolCall` (`:67-77`): `name`, `id?`, `arguments?: Record<string,unknown>`, `result?`, `success?: boolean`, `metadata?: Record<string,unknown>`.
- `SessionEventKind` (`:79-86`): `message | tool_call | tool_result | lifecycle | reasoning | metadata | warning`.
- `SessionEvent` (`:88-106`): `kind`, `sequence: number`, `timestamp?`, `role?`, `content?`, `id?`, `sourceId?`, `sourceParentId?`, `toolName?`, `toolCallId?`, `status?`, `arguments?`, `result?`, `filePaths?: string[]`, `metadata?`, `isFinalAnswer?`, `isMeta?`.
- Structured samples (`:111-216`), discriminated by `category`:
  - `ShellSampleData`: `command`, `exitCode?`, `stdoutTail?`, `errored?`, `errorMessage?`
  - `ReadSampleData`: `filePath`, `lineStart?`, `lineEnd?`
  - `WriteSampleData`: `filePath`, `isNewFile?`, `diff?`, `diffStats?: {added, removed}`, `errorMessage?`
  - `EditSampleData`: `filePath`, `diff?`, `diffStats?`, `errorMessage?`
  - `GrepSampleData`: `pattern`, `targetPath?`, `matchCount?`
  - `GlobSampleData`: `pattern`, `resultCount?`
  - `SearchSampleData`: `query`, `resultCount?`, `resultPreview?`
  - `FetchSampleData`: `url`, `resultPreview?`
  - `TaskSampleData`: `description`, `agentType?`, `resultSummary?`
  - `AskSampleData`: `question`
  - `McpSampleData`: `toolName`, `params?`, `result?`
  - `ReasoningSampleData`: `toolName`, `stepNumber?`, `thought?`, `outcome?`, `nextAction?`
- `StructuredToolSample` (`:222-234`): union of the 12 above.
- `ToolSample` (`:237-244`): `summary`, `data?`, `sourceEventId?`.
- `ToolUsageSummary` (`:247-258`): `name`, `count`, `errorCount?`, `samples: ToolSample[]`, `sourceEventIds?`.
- `SubagentResult` (`:261-269`): `taskId`, `description`, `status: 'completed'|'killed'|'error'`, `result?`, `toolCallCount`.
- `ReasoningStep` (`:272-280`): `stepNumber`, `totalSteps`, `purpose`, `thought`, `outcome`, `nextAction`.
- `SessionNotes` (`:283-316`): `model?`, `reasoning?: string[]`, `tokenUsage?: {input, output}`, `cacheTokens?: {creation, read}`, `thinkingTokens?`, `activeTimeMs?`, `compactSummary?`, `subagentResults?`, `reasoningSteps?`, `externalToolResults?: {name,sizeBytes,preview}[]`, `lifecycle?: {type,timestamp?,message?,metadata?}[]`, `bootstrap?: {type,content,timestamp?,metadata?}[]`, `sourceMetadata?`, `fileHistorySnapshots?: {timestamp?,cwd?,metadata?}[]`, `rawAccess?: {kind:'file'|'directory'|'sqlite', path, redacted?}`, `fidelityWarnings?: string[]`.
- `SessionContext` (`:319-335`): `session`, `recentMessages`, `filesModified`, `pendingTasks`, `toolSummaries`, `sessionNotes?`, `timeline?`, `markdown`.
- `ContextArtifact` (`:338-346`): `contextId`, `session`, `path`, `generatedAt: Date`, `sha256`, `markdown`, `fidelityWarnings`. Not referenced in the files read.
- `HandoffOptions` (`:349-354`): `mode: 'inline'|'reference'`, `maxConversationBytes?` (unused, see section 0).
- Re-exports: `ContentBlock`, `TextBlock`, `ThinkingBlock`, `ToolResultBlock`, `ToolUseBlock` from `content-blocks.ts`, and `SessionSource`, `TOOL_NAMES`, `isSessionSource`, `ToolSampleCategory` from `tool-names.ts` (`:9-10`).

**`src/types/tool-names.ts`**
- `TOOL_NAMES` (`:7-30`), 22 entries in order: `claude, codex, copilot, gemini, opencode, droid, cursor, amp, kiro, crush, cline, roo-code, kilo-code, antigravity, kimi, qwen-code, pi, omp, devin, cmd, grok, dst`.
- `SessionSource` = the union of those (`:33`). `isSessionSource` (`:35-37`).
- `SHELL_TOOLS` (`:44-54`): `Bash, bash, terminal, run_terminal_command, run_shell_command, Shell, exec_command, shell_command, Execute`.
- `READ_TOOLS` (`:57`): `Read, ReadFile, read_file`.
- `WRITE_TOOLS` (`:60-68`): `Write, write, WriteFile, write_file, Create, create, create_file`.
- `EDIT_TOOLS` (`:71-83`): `Edit, EditFile, edit_file, edit, apply_diff, apply_patch, ApplyPatch, replace, search_replace, mcp__morph__edit_file, morph___edit_file`.
- `GREP_TOOLS` (`:86-93`): `Grep, grep, grep_search, codebase_search, search_file_content, SearchFiles`.
- `GLOB_TOOLS` (`:96-106`): `Glob, glob, list_directory, list_dir, ListFiles, file_search, LS, FindFiles, ReadFolder`.
- `SEARCH_TOOLS` (`:109`): `WebSearch, web_search, web_search_call`.
- `FETCH_TOOLS` (`:112`): `WebFetch, web_fetch`.
- `TASK_TOOLS` (`:115`): `Task, task, Agent, spawn_subagent`.
- `TASK_OUTPUT_TOOLS` (`:118`): `TaskOutput`.
- `ASK_TOOLS` (`:121`): `AskUserQuestion, request_user_input`.
- `SKIP_TOOLS` (`:124-136`): `TaskStop, TodoWrite, todo_write, SaveMemory, save_memory, Skill, skill, Lsp, lsp, update_plan, view_image`.
- `ToolSampleCategory` (`:141-152`): `shell read write edit grep glob search fetch task ask mcp`. Note: `reasoning` is absent, though `ReasoningSampleData` exists.
- `classifyToolName` (`:159-172`): SKIP, then SHELL, READ, WRITE, EDIT, GREP, GLOB, SEARCH, FETCH, TASK/TASK_OUTPUT (`task`), ASK, else `mcp`.

**`src/types/schemas.ts`** (776 lines, 79 exports) holds zod schemas for raw source records (e.g. `ClaudeMessageSchema` at `:20`, `CodexSessionMetaSchema` at `:51`). Not expanded here.

---

## 8. Small utils

**Slug** (`src/utils/slug.ts`)
- No encoder lives in this file. The only encoder seen is in `src/parsers/claude.ts:35`: `cwd.replace(/\\/g,'/').replace(/:/g,'').replace(/[/.]/g,'-')`. Slugs replace `/` and `.` with `-`.
- `cwdFromSlug(slug)` (`:12-83`) decodes by backtracking:
  - Split on `-`. `isDriveSlug` if the first part is one letter (`:15`).
  - `candidatePaths(segments)` (`:17-27`): `/` + join. For a drive letter first segment, add `X:/rest`. Order is `[win, unix]` on Windows, `[unix, win]` elsewhere.
  - `MAX_MERGES = 2` (`:32`). Dot and dash merges are capped.
  - At each part, try in order (`:57-69`): new segment (separator); merge as `last.part` (dot); merge as `last-part` (dash). Merges are allowed only while `mergesLeft > 0`.
  - Prune (`:39-42`): if the closed prefix (all but the last segment) matches no existing path, stop.
  - At the end (`:44-51`), accept the first candidate that `fs.existsSync`.
  - Fallback (`:76-82`): on Windows with a drive slug, `X:/rest`; else `/` + `slug.replace(/-/g,'/')`.
- `matchesCwd(sessionCwd, target)` (`:89-95`): false if either is empty. Strip trailing slashes from target; empty result (root) gives false. Strip trailing slashes from session cwd. Match if equal or session starts with `target + '/'`.

**Session cwd** (`src/utils/session-cwd.ts`)
- `findRepoRoot(dir)` (`:12-20`): walk up from `path.resolve(dir)`, returning the first directory with a `.git` entry (file or dir). Returns undefined if that directory equals `homeDir()` (so a dotfiles repo at `$HOME` does not count), or none is found.
- `filterSessionsForDir(sessions, dir)` (`:26-35`): keep `matchesCwd(s.cwd, dir)`. Also keep sessions where `repoRoot` is defined, `adapters[s.source].recordsRepoRoot === true`, and `s.cwd` (trailing slashes stripped) equals `repoRoot`. `recordsRepoRoot` is set in `registry.ts:70` (declared; which adapters set it was not enumerated).

**Session ID** (`src/utils/session-id.ts`)
- `SESSION_ID_PREFIX = /^session-/` (`:2`). Legacy DeepSeek ids are `session-<uuid>`.
- `shortSessionId(id, len=8)` (`:7-9`): strip prefix, slice to len.
- `matchesSessionId(sessionId, query)` (`:14-16`): `startsWith(query)` on the full id, or on the stripped id.

**Repo extraction** (`src/utils/parser-helpers.ts`, `src/utils/content.ts`)
- `extractRepoFromCwd(cwd)` (`parser-helpers.ts:17-24`): split on `/`, drop empties. If 2 or more parts, join the last two with `/`. If one, that part. Empty input gives `''`.
- `extractRepoFromGitUrl(url)` (`content.ts:51-55`): regex `/[/:]([\w-]+)\/([\w.-]+?)(?:\.git)?$/`, returns `owner/repo` or `''`. Handles https and scp-style ssh.
- `extractRepo({gitUrl, cwd})` (`parser-helpers.ts:30-36`): URL first, else cwd.
- `cleanSummary(text, 50)` (`parser-helpers.ts:9-11`): newlines to spaces, collapse whitespace, trim, slice to 50.
- `trimMessages(msgs, 10)` (`:51-65`): last N. If the tail has a user message, or total is at most N, return the tail. Else find the last `user` message index `i` and return `msgs.slice(i, i+N)`. This keeps the messages after the user message from the start, not the newest ones (it can drop the final turns).
- `homeDir()` = `os.homedir()` (`:42-44`).

**Content helpers** (`src/utils/content.ts`)
- `extractTextFromBlocks` (`:11-19`): string as-is. Array: `type === 'text' && text`, joined with `\n`.
- `isSystemContent` (`:26-35`): `startsWith` any of `<system-reminder>`, `<permissions`, `<environment_context>`, `<external_links>`, `<image_files>`, `# AGENTS.md`.
- `isRealUserMessage` (`:41-44`): nonempty, not starting `<` or `/`, not containing `Session Handoff`.
- `cleanUserQueryText` (`:61-64`): regex `/<user_query>\s*([\s\S]*?)\s*<\/user_query>/`. Returns the trimmed inner text, else the input.

**Diff helpers** (`src/utils/diff.ts`)
- `formatNewFileDiff(content, path, maxLines=200)` (`:17-31`): lines = `content.split('\n')`. Header `--- /dev/null\n+++ b/${path}`. Body `+${line}` for the first `maxLines`. `truncated = max(0, lines - maxLines)`. If truncated: append `\n+${truncated} lines truncated`.
- `formatEditDiff(old, new, path, maxLines=200)` (`:38-60`): header `--- a/${path}\n+++ b/${path}`. Body: each old line `-line`, then each new line `+line`. Cap at `maxLines` lines (note: the cap counts body lines, the header is separate). Same truncation marker.
- `extractStdoutTail(output, n=5)` (`:65-68`): drop whitespace-only lines, last n, joined with `\n`.
- `countDiffStats(diff)` (`:73-81`): count lines starting `+` but not `+++` as added, and `-` but not `---` as removed. Truncation markers are counted (see section 0).

**Filesystem and JSONL** (not fully read)
- `scanJsonlLines`, `readJsonlFile`, `scanJsonlHead`, `scanJsonlFile`, `getFileStats` (`src/utils/jsonl.ts:36`, `:137`, `:165`, `:252`, `:278`). `JsonlReadOptions` has `maxLineChars` (oversized records skipped) and `maxBytes` (`:20-30`). Default numeric values beyond `HEAD_SCAN_CHUNK_BYTES = 64 * 1024` (`:18`) were not read.
- `findFiles`, `listSubdirectories`, `mapConcurrent` (`src/utils/fs-helpers.ts:22`, `:67`, `:94`). `FindFilesOptions` has `match`, `recursive` (default true), `maxDepth` (default Infinity) (`:8-19`).

---

## Gaps and limits

- Not read: the parsers under `src/parsers/*.ts` (the `parseSessions` and `extractContext` implementations that produce the inputs above). Their `pendingTasks` logic, `maxTasks` use, `filesModified` and `lines`/`bytes` semantics are unverified.
- Not read: `src/commands/resume-cmd.ts` error handling and exit code mapping, and any caller that prints `ForwardResolution.warnings`.
- Registry: the full list of `envVar`/`extraEnvVars` and `recordsRepoRoot` adapters was not enumerated. Kimi and grok `mapHandoffFlags` registration was not confirmed.
- `schemas.ts` (79 exports) and the remaining `jsonl.ts` and `fs-helpers.ts` constants were summarized only.
- The text of `Working Directory` and `Session File` relies on `pathPolicy` being `home-relative` in all presets. A `raw` config changes `displayPath` output for every path.
- Locale: `toLocaleString` output depends on the runtime locale. Port to en-US grouping (`1,234`) unless the source locale is known.
