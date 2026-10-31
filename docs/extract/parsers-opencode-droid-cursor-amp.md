## Shared helpers (resolved)

- `cleanSummary(text, maxLen=50)`: newlines to spaces, collapse whitespace, trim, slice (`parser-helpers.ts:9-11`).
- `extractRepoFromCwd`: last two path parts joined with `/` (`:17-24`).
- `extractRepo({gitUrl, cwd})`: git URL first, then cwd (`:30-36`). URL regex is `/[/:]([\w-]+)\/([\w.-]+?)(?:\.git)?$/` (`content.ts:53`).
- `trimMessages(messages, max)`: `slice(-max)`; if no user message in the tail, returns `messages.slice(i, i+max)` from the last user index (`parser-helpers.ts:51-65`).
- `isSystemContent`: prefix test for `<system-reminder>`, `<permissions`, `<environment_context>`, `<external_links>`, `<image_files>`, `# AGENTS.md` (`content.ts:26-35`).
- `isRealUserMessage`: not starting with `<` or `/`, and not containing `Session Handoff` (`content.ts:41-44`).
- `extractTextFromBlocks`: keeps `type==='text' && text`, joins with `\n` (`content.ts:11-19`).
- `cleanUserQueryText`: extracts inner text of `<user_query>` (`content.ts:61-63`).

---

## OpenCode (`src/parsers/opencode.ts`, 1421 lines)

### 1. Storage
- Base: `$XDG_DATA_HOME/opencode` if set, else `~/.local/share/opencode` (`:89-93`).
- JSON tree under `<base>/storage`: `session/<projectDir>/ses_*.json` (`:530-542`), `message/<sid>/msg_*.json` (`:582`), `part/<msgId>/prt_*.json` (`:601`), `project/<projectId>.json` (`:564`).
- SQLite path resolution (`:99-131`):
  1. `OPENCODE_DB` set: that path only, with no existence check (`:100-102`).
  2. Else `<base>/opencode.db` if it exists (`:104-109`).
  3. Then channel DBs matching `/^opencode-[^.]+\.db$/` in `<base>`, sorted by mtime descending, then name (`:112-120`), deduplicated.
- Preference: `hasSqliteDb()` is "any path exists" (`:507-509`). SQLite is used first for sessions (`:649-657`), messages (`:787-795`), and tool data (`:931-939`). Notes try SQLite then JSON (`:1277-1279`). Pending tasks are SQLite-only (`:1281`).
- Depth: `listSubdirectories(session/)` then non-recursive `findFiles` (`:533-538`). Message and part dirs are flat `readdirSync`.
- Filters: `ses_` prefix plus `.json`; `msg_` and `prt_` prefix plus `.json`; default JS string sort (`:536`, `:588`, `:606`).
- SQLite is opened per call with `new DatabaseSync(dbPath, {open:true, readOnly:true})` and closed in `finally` (`:514-525`).

### 2. File format
- SQLite tables and queries (exact):
  - Session list: `SELECT id, project_id, slug, directory, title, version, summary_additions, summary_deletions, summary_files, time_created, time_updated FROM session ORDER BY time_updated DESC` (`:673-675`).
  - Projects: `SELECT id, worktree FROM project` (`:679`).
  - Message count: `SELECT COUNT(*) as cnt FROM message WHERE session_id = ?` (`:686`).
  - First user text: `SELECT m.id, p.data FROM message m JOIN part p ON p.message_id = m.id WHERE m.session_id = ? AND m.data LIKE '%"role":"user"%' AND p.data LIKE '%"type":"text"%' ORDER BY m.time_created ASC LIMIT 1` (`:695`).
  - Messages: `SELECT id, session_id, time_created, data FROM message WHERE session_id = ? ORDER BY time_created ASC` (`:810`, `:1124`).
  - Parts by message: `SELECT data FROM part WHERE message_id = ? ORDER BY time_created ASC, id ASC` (`:823`).
  - Parts by session (tool data): `SELECT data FROM part WHERE session_id = ? ORDER BY time_created ASC, id ASC` (`:980`).
  - Reasoning parts: `SELECT data FROM part WHERE session_id = ? AND data LIKE '%"type":"reasoning"%' ORDER BY time_created ASC, id ASC` (`:1155`).
  - Session edit stats: `SELECT summary_additions, summary_deletions, summary_files FROM session WHERE id = ?` (`:944`), and `SELECT project_id, slug, version FROM session WHERE id = ?` (`:1174`).
  - Todos: `SELECT content, status, priority FROM todo WHERE session_id = ? ORDER BY position ASC` (`:1289`).
- Message `data` blob (`SqliteMsgDataSchema`, `:75-83`): `role` (string, required), `modelID?`, `providerID?`, `cost?`, `tokens?` = `{total, input, output, reasoning, cache:{read, write}}` (all optional numbers, `:59-72`). Passthrough.
- Part `data` blob (`:87`): `type` (string, required), `text?`.
- JSON session (`src/types/schemas.ts:359-379`): `id, slug?, version?, projectID, directory, title?, time{created, updated}, summary?{additions, deletions, files}`.
- JSON project (`schemas.ts:381-393`): `id, worktree, vcs?, time?`.
- JSON message (`schemas.ts:395-407`): `id, sessionID, role (user|assistant), time{created, completed?}, summary?{title?}, path?{cwd, root}`. Notes read top-level `modelID` and `tokens` from raw JSON (`opencode.ts:1220`, `:1225`).
- JSON part (`schemas.ts:409-416`): `id, sessionID, messageID, type, text?`. Tool fields read from raw: `tool`, `callID`, `state{status, input, output, error, metadata, title}`, `patch`, `diff`, `files`.
- All time values are passed straight to `new Date(n)`. No unit conversion, so they are treated as milliseconds.

### 3. Session discovery
- `parseOpenCodeSessions()` takes no options (`:649`). No `cwd` fast path.
- SQLite per DB (`:663-737`):
  - `id` = `row.id`.
  - `cwd` = `row.directory || projectMap.get(project_id) || ''` (`:683`).
  - `repo` = `extractRepoFromCwd(cwd)`.
  - `lines` = message COUNT, `bytes` = 0 (`:716-717`).
  - `createdAt` = `time_created`, `updatedAt` = `time_updated`.
  - `originalPath` = the DB file path, not a session file (`:720`).
  - `summary`: `row.title || ''`. If empty or starts with `New session`, use the first user text: `JSON.parse(data).text`, whitespace-collapsed, `.slice(0,50)` (`:691-709`). Final value is `summary?.slice(0,60) || row.slug || undefined` (`:721`).
  - `model` = undefined (`:722`). No branch or gitSha.
  - Across DBs, dedupe by id; a later row replaces an earlier one only if strictly newer (`:725-728`).
  - Per-DB errors are caught and logged; that DB is skipped (`:730-731`).
- JSON fallback (`:743-782`), only if SQLite yielded 0 sessions:
  - Each `ses_*.json` is schema-validated. Skip if no `id`.
  - `cwd` = `session.directory || project?.worktree || ''`.
  - `summary` = `session.title || firstUserMessage.replace(/\n/g,' ').replace(/\s+/g,' ').trim().slice(0,50)`, then `|| session.slug || undefined` (`:758`, `:773`). Title is not truncated here.
  - First user text (`getFirstUserMessage`, `:581-628`): walk user messages in sorted order; the first `text` part with a truthy `text` is returned raw (not collapsed).
  - `lines` = count of `msg_*.json` files (`:633-644`). `bytes` = session file size. `createdAt` = `time.created`, `updatedAt` = `time.updated`.
  - No dedupe, no empty-summary filter.
- Sort: `updatedAt` descending in both paths.

### 4. Context extraction
- Message build, SQLite (`:801-864`):
  - Role: `data.role === 'user' ? 'user' : 'assistant'` (`:820`).
  - Part rendering by `renderHighValuePart` (`:237-264`):
    - `text`: content = `text` string. Empty results are dropped (`:840`).
    - `reasoning`: `[reasoning] <preview>`, preview from keys `text, summary, content`.
    - `tool`: `renderToolPart` (`:188-235`). Content is `[tool:<name>[ <status>]] <argPreview> <resultPreview>`. `argPreview` = preview of `state.input` at 120 chars. `resultPreview` = preview of output or error at 160 chars.
    - `patch, compaction, snapshot, agent, retry, subtask`: `[<type>] <preview>`. Preview keys: `text, title, summary, message, content, patch, diff`, then `state.output, state.error, state.title, state.input`.
    - Anything else (for example `step-start`, `step-finish`, `file`): dropped.
  - `previewUnknown`: strings are whitespace-collapsed then truncated (`:141-160`). `truncate(s,max)` keeps `max-3` chars plus `...` (`tool-summarizer.ts:14-17`).
  - Message content = parts joined by `\n`, trimmed. A message with empty content is dropped, including its tool calls (`:844-852`).
  - `timestamp` = `new Date(time_created)`, `sourceId` not set.
  - Tool call object: `name` = `tool` or `'tool'`; `id` = `callID`; `arguments` = `state.input` if a record, `{value: input}` if primitive; `result` = full untruncated output string, else error string; `success` = false if status `error` or exit code non-zero, true if `completed`, else undefined; `metadata` = `state.metadata` if non-empty (`:219-233`).
  - Exit code: `firstNumber(metadata, ['exit','exitCode'])` (`:204`).
- JSON message build (`:869-926`): same renderer, timestamp = `msg.time.created`. Part files are read in sorted order.
- Window: `trimMessages(recentMessages, 10)` (`:1316`).
- Timeline: `buildOpenCodeTimeline(trimmed, handoff.timelineWindow)` (`:1317`, `:1343-1421`). Built only from the trimmed messages, not the full history:
  - One `message` event per message, then one `tool_call` event per tool call of that message. `tool_call` events carry `toolName`, `toolCallId`, `status` ('success' | 'error' | undefined), `arguments`, `result`, `metadata`.
  - Budget only when `timelineWindow > 0` and total events exceed it. If message count alone exceeds the window, keep the last `window` message events and drop all tool events (`:1388-1396`). Otherwise tool budget = window minus message count, allocated newest cluster first, and each cluster keeps its last N tools (`:1398-1412`).
  - Sequence numbers are assigned before budgeting and not renumbered.
- Tool summaries, `SummaryCollector.add(category, summary, {data, filePath?, isWrite?, isError?})` (`tool-summarizer.ts:152`). Per part (`summarizeOpenCodeToolPart`, `:360-502`):

| part / tool | category passed to add | summary and data |
|---|---|---|
| `patch` part | none (no summary) | `trackPatchPart` tracks `files[]`, then patch headers (`:331-341`) |
| `bash` | `'bash'` | `command` from `input.command` or `cmd`. exitCode from metadata or `extractExitCode(output)`. `errored` = status error or exit≠0. `stdoutTail` (5 lines) only if not errored. `errorMessage` only if errored. `isError: errored` (`:377-398`) |
| `glob` | `'glob'` | pattern from `pattern, path, query`. `resultCount` from metadata `count, resultCount` (`:400-411`) |
| `grep` | `'grep'` | pattern from `pattern, query, regex`. `targetPath` from `path, include, filePath`. `matchCount` from metadata `count, matchCount` (`:413-426`) |
| `read` | `'read'` | `filePath` from `filePath` or `path`. Status suffix. No file tracking (`:428-436`) |
| `write` | `'write'` | `filePath`, `isWrite: true` (`:438-447`) |
| `edit` / `apply_patch` | tool name | patch from `patchText, patch, diff` or part `patch, diff, text`. `filePath` = input or `files[0]` or `(multiple)`. `diff` = first 2000 chars. `diffStats` via `countDiffStats`. `isWrite` = filePath is not `(multiple)` (`:449-471`) |
| `web_search` | `'web_search'` | `query` from `query, search`, `resultPreview` (`:473-479`) |
| `web_fetch` | `'web_fetch'` | `url`, `resultPreview` (`:481-487`) |
| default | tool name | `mcp` category, `params` JSON truncated 100, `result` preview, `isError` = status error (`:489-500`) |

- Bash file writes (`trackShellFileWrites`, `:343-358`), first match wins: `>` or `>>` target; else `tee` target; else last argument of `^(?:mv|cp)\s+.+\s+`. These call `trackFile` only, with no summary entry.
- Patch paths (`extractPatchFiles`, `:310-323`): regex `^\*\*\* (?:Add|Update|Delete) File: (.+)$` and `^(?:---|\+\+\+) [ab]\/(.+)$` (excluding `/dev/null`).
- Session-level edit summary, category `'Edit'`, text `${files} file(s) changed (+${added} -${removed})`, data `{category:'edit', filePath:'(N files)', diffStats}` (`:957-962`). From SQLite session columns, or from the JSON session file (`:1020-1031`, first matching project dir then break).
- Pending tasks: SQLite todos where status is not `completed`, formatted `[${priority}] ${content}`, no cap (`:1289-1291`). JSON path has none.
- Notes, SQLite (`:1113-1193`):
  - `model`: first assistant `modelID` (`:1141`).
  - `tokenUsage`: sum of `tokens.input` and `tokens.output` over all messages with a tokens object (`:1083-1089`).
  - `thinkingTokens`: sum of `tokens.reasoning` when >0.
  - `cacheTokens`: `read` = `cache.read`, `creation` = `cache.write`.
  - `activeTimeMs` = last message `time_created` minus first (`:1147-1151`).
  - `reasoning`: reasoning parts, cap 10 (hard-coded, not config). Text = first of `text, summary, content`; must be >20 chars; take first segment split on `.` or newline (`:1109`); truncate 200 (`:1103-1111`).
  - `sourceMetadata` = `{slug, version, projectId}` when session row exists (`:1177-1183`).
  - Returns undefined if no keys.
- Notes, JSON (`:1195-1275`): model from top-level `modelID` on assistant messages. Tokens from top-level `tokens`. Reasoning from all part files. `activeTimeMs` set after loop. `sourceMetadata` from session file.
- Return (`:1331-1340`): `session` unchanged (no model enrichment), `recentMessages` (trimmed), `filesModified`, `pendingTasks`, `toolSummaries`, `sessionNotes` (only if defined), `timeline`, `markdown` (`'inline'` mode).

### 5. Quirks and edge cases
- Preference chain: SQLite wins for sessions only if it returns ≥1 session. A DB with sessions but zero messages falls through to JSON messages (`:787-795`).
- Tool data falls back to JSON when SQLite gave no summaries and no files (`:934`).
- `OPENCODE_DB` set to a missing path: `openDb` returns null, so `hasSqliteDb` is false and the JSON tree is used.
- SQLite per-row errors are skipped (`:819`, `:838`, `:993`). JSON per-file parse errors abort the whole loop (outer catch, `:920-922`, `:1076-1078`), so the result is partial.
- JSON notes: a parse error mid-loop skips `activeTimeMs` and `sourceMetadata`, but tokens and reasoning already collected are kept (`:1199-1273`).
- Title handling differs: SQL truncates title to 60; JSON uses title unsliced. Placeholder check `startsWith('New session')` is SQL-only.
- Message `data LIKE '%"role":"user"%'` pre-filter assumes compact JSON spacing (`:695`).
- `reasoning` cap is hard-coded 10 here, not the config value of 5.

### 6. External dependencies
- `node:sqlite` `DatabaseSync` loaded via `createRequire(import.meta.url)` (`:517-519`), read-only, per-call open and close. Node 22+ is stated in CLAUDE.md, not checked in code.
- `node:fs` sync reads and `readdirSync`/`statSync`. `node:path`.
- `zod` schemas (`:4`, `:59-87`, `schemas.ts`).
- `utils/diff.js` (`countDiffStats`, `extractStdoutTail`), `utils/tool-summarizer.js` (`extractExitCode`, `shellSummary`, `grepSummary`, `globSummary`, `searchSummary`, `fetchSummary`, `fileSummary`, `mcpSummary`, `SummaryCollector`, `truncate`). Not read.

---

## Droid (`src/parsers/droid.ts`, 422 lines)

### 1. Storage
- Roots: `~/.factory/projects` and `~/.factory/sessions` (`:36-38`), via `os.homedir()`. No env override.
- Walk: `findFiles(root, {match, maxDepth: 3})` (`:48-61`), recursive by default. `walk(root,0)` returns when `depth > maxDepth` (`fs-helpers.ts:27-31`). Expected layout is `<root>/<slug>/<uuid>.jsonl`.
- Filename filter: `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.jsonl$/i` (`:54`).
- Both roots are merged in a `Set` of paths (`:49-60`).
- Settings sibling: `jsonlPath.replace(/\.jsonl$/, '.settings.json')` (`:67`).

### 2. File format
- JSONL, one event per line. Context uses `readJsonlFile<DroidEvent>` with a cast and no validation (`:330`). Discovery visitor reads raw fields without validation (`:100-135`). Invalid JSON lines are skipped (`jsonl.ts:137-150`).
- Event shapes (`src/types/schemas.ts`):
  - `session_start` (`:465-476`): `id, title, sessionTitle, owner?, version?, cwd`, plus passthrough.
  - `message` (`:479-492`): `id, timestamp, parentId?, message{role (user|assistant), content[]}`. Blocks are `{type, text?}` passthrough. The code reads `type==='text'` and `text`. Other block types (for example `tool_use`, `thinking`) go to `tool-extraction.ts`.
  - `todo_state` (`:494-502`): `id, timestamp, todos` (string, or object with `todos: string`), `messageIndex?`.
  - `compaction_state` (`:504-516`): `summaryText?, summaryTokens?, summaryKind?, anchorMessage?, removedCount?, systemInfo?`.
- Settings JSON (`:525-546`): `assistantActiveTimeMs, model, reasoningEffort, interactionMode, autonomyMode, providerLock, providerLockTimestamp, apiProviderLock, specModeReasoningEffort`, and `tokenUsage{inputTokens, outputTokens, cacheCreationTokens, cacheReadTokens, thinkingTokens}`.

### 3. Session discovery
- `parseDroidSessions(options)` uses only `options.lightweight` (`:152-220`). No `cwd` or `limit`.
- `parseSessionInfo` (`:84-147`):
  - Lightweight: `scanJsonlHead(filePath, 100, …)`, stop once `sessionStart` and `firstUserMessage` are both found (`:137-141`).
  - Full: `scanJsonlFile` over the whole file (`:143`).
  - First `session_start` is kept (`:103-105`). `firstTimestamp` = first event with string `timestamp`, `lastTimestamp` = last (`:107-110`).
  - `firstUserMessage` = first user text block that, after stripping, is non-empty, does not start with `<` or `/`, and does not include `Session Handoff` (`:112-130`).
  - `cwdIsNotGitRepo` set when a user text block contains both `<system-reminder>` and `fatal: not a git repository` before the first user message is captured (`:117-119`).
- Per file (`:157-204`):
  - No `session_start` gives null (`:163`).
  - Stats: if lightweight and size > 8192 bytes (`SMALL_FILE_EXACT_COUNT_BYTES`, `:40`), `lines = 0`. Otherwise `getFileStats` (`:170-173`).
  - `cwd` = `sessionStart.cwd || cwdFromSlug(basename(dirname(file)))` (`:176-177`).
  - `summary` = `cleanSummary(firstUserMessage) || sessionStart.sessionTitle || undefined` (`:179`, `:197`).
  - `model` = `settings.model` only (`:198`).
  - `repo` = undefined if `cwdIsNotGitRepo`, else `extractRepoFromCwd(cwd)` (`:191`).
  - `createdAt` = `firstTimestamp` parsed, else `birthtime`. `updatedAt` = `mtime` if lightweight, else `lastTimestamp` parsed, else `mtime` (`:184-185`).
  - `id` = `sessionStart.id`. `bytes` = size. `originalPath` = jsonl path. No branch or gitSha.
- Dedupe by id (`:206-215`): a later candidate replaces an earlier one if strictly newer. On an exact tie, the `.factory/projects` path wins.
- Filter: `lines === 0 || lines > 1` (`:218`). Sort by `updatedAt` descending (`:219`).

### 4. Context extraction
- Messages (`:343-379`): for each `message` event, keep text blocks after `stripDroidInjectedText` and `!isSystemContent`. Join with `\n`, trim, skip if empty. Role is `user` or `assistant`. Timestamp and `sourceId`/`sourceParentId` from event `timestamp`, `id`, `parentId`.
- `stripDroidInjectedText` (`:407-422`):
  - Removes `<system-reminder>…</system-reminder>`, `<local-command-stdout>…</…>`, `<command-name>…</…>` (case-insensitive, lazy).
  - Only if a system-reminder was present, removes one `TodoWrite` tool-list block. That regex is non-global, so only the first match is removed (`:419`).
- Window: `recentMessages.slice(-10)` (`:381`). The returned `timeline` is not trimmed (`:370-378`, `:402`).
- Tool data: `extractAnthropicToolData(anthropicMsgs, resolvedConfig)` (`:338`). Mapping lives in `src/utils/tool-extraction.ts`, not read here. Its category names are Claude-style (`Bash`, `Grep`, `Glob`, `WebFetch`, `WebSearch`, `Task`, `TaskOutput`, `AskUserQuestion`, `mcp__*`).
- Notes (`:225-295`):
  - `model` from settings.
  - `tokenUsage` set whenever `settings.tokenUsage` exists (`:229-233`), with `inputTokens || 0`, `outputTokens || 0`.
  - `cacheTokens` only if creation or read is non-zero. `thinkingTokens` only if truthy. `activeTimeMs` = `assistantActiveTimeMs` if truthy (`:243-245`).
  - `sourceMetadata` from each `session_start`: `sessionTitle, owner, version, cwd` (later events overwrite, `:249-255`).
  - `bootstrap` entries for text blocks that contain `<system-reminder>` or both `git rev-parse` and `fatal: not a git repository`. Content is the raw unstripped text, with `timestamp` and `metadata{messageId, parentId}` (`:259-272`).
  - `compactSummary` = last `compaction_state.summaryText` truncated to 500 (`:276-284`).
  - `reasoning` = `extractThinkingHighlights(anthropicMsgs)` with no config argument, so the standard default of 5 applies regardless of user config (`:291`, `tool-extraction.ts:428-433`).
- Pending tasks (`:300-323`): from the last `todo_state` only. `todos` can be a string or `.todos`. Each line matching `^\d+\.\s*\[(in_progress|pending)\]\s+(.+)` is taken, cap 5 (`tasks.length < 5`).
- Return (`:395-404`): `session` with `model` replaced by `sessionNotes.model` if set, plus `recentMessages`, `filesModified`, `pendingTasks`, `toolSummaries`, `sessionNotes`, `timeline`, `markdown`. Markdown uses `'inline'` mode.

### 5. Quirks and edge cases
- Discovery is wrapped in try/catch and skips bad sessions. Context has no try, so a `message` event without `message.content` throws in `extractDroidContext` (`:336`, `:351`).
- Settings failing schema validation returns null (`:70-72`).
- Dedupe tie-break prefers `projects/` (`:211-212`).
- Lightweight `lines` is 0 for files over 8 KB, so the filter keeps them (`:218`).
- `updatedAt` in lightweight mode is file mtime, not the last transcript timestamp (`:185`).
- `repo` is suppressed when the transcript shows a non-git-repo warning (`:191`).
- `isSystemContent` is applied to the already-stripped text (`:354`).

### 6. External dependencies
- `node:fs` (`existsSync`, `readFileSync`, `statSync`), `node:path`.
- `utils/jsonl.ts`: `readJsonlFile`, `scanJsonlHead`, `scanJsonlFile`, `getFileStats` (`createReadStream` at `:285`).
- `utils/fs-helpers.ts`: `findFiles`, `mapConcurrent(files, 16, …)` (`:157`).
- `utils/slug.ts`: `cwdFromSlug`. `utils/tool-extraction.ts`: `extractAnthropicToolData`, `extractThinkingHighlights`. `utils/markdown.ts`: `generateHandoffMarkdown`. `logger`.

---

## Cursor (`src/parsers/cursor.ts`, 555 lines)

### 1. Storage
- Root: `~/.cursor/projects` (`:26`). No env override.
- Walk: readdir of the root (directories only, `withFileTypes`, so symlinked project dirs are skipped, `:240-242`). For each, `findFiles(<proj>/agent-transcripts, {match: name endsWith .jsonl, maxDepth: 2})` (`:243-247`).
- Depth 0 = `agent-transcripts/<uuid>.jsonl` (flat). Depth 1 = `agent-transcripts/<uuid>/transcript.jsonl` or `<uuid>/<uuid>.jsonl` (nested). Depth 2 = `<uuid>/subagents/*.jsonl` and similar.
- Match also requires `fullPath.includes('agent-transcripts')`, which is always true inside that dir (`:245`).
- Per-project metadata: `<projectDir>/repo.json` (`:311`).

### 2. File format
- JSONL, one record per line. Records are validated with `CursorTranscriptLineSchema` (`schemas.ts:599-610`): `role` enum (user|assistant), `message.content` array of blocks, passthrough.
- Fallback when the schema fails (`normalizeCursorLine`, `:102-121`): raw `role` must be user or assistant, `message` must be an object, content must normalize to ≥1 block. String content becomes `[{type:'text', text}]` (`:91`).
- Block normalization (`:76-88`): object with string `type`. `text` kept only if it is a string.
- Fields read on line (raw): `timestamp`, `createdAt`, `message.timestamp`, `message.createdAt` (`:182-186`). `model` or `message.model` (assistant only, `:197-201`). `usage` or `message.usage` (assistant only, `:203-207`). Usage keys: `input_tokens`, `output_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens` (`:500-505`).
- `repo.json` keys in precedence `workspace > rootPath > path` (`:322`).
- Timestamp tag: `<timestamp>BODY</timestamp>` (`:29`). Body regex (`:40-41`): optional weekday, `Mon D, YYYY, H:MM AM|PM`, optional `(UTC±H[:MM])`.

### 3. Session discovery
- `parseCursorSessions(options)` uses only `options.lightweight` (`:406-459`). No `cwd` or `limit`.
- `parseSessionInfo` (`:341-401`):
  - Lightweight: `lines = 0`, bytes from `statSync` (`:358`). Full: `getFileStats` (`:358`).
  - `scanJsonlHead(filePath, 100, …)` always returns `continue` (`:369-392`). Head window is 100 records (see the open question in section 5).
  - Within head: first non-null `extractLineTimestamp`; `model ??=` first assistant model; `firstUserMessage` = first user text that passes `cleanCursorUserText` and is not noise.
- Per file (`:411-442`):
  - `fileStats = statSync`. `slug` = segment after `projects` in path (`:260-267`). `cwd` = `resolveProjectCwd` (`:301-336`): reads `repo.json` once per project dir (cached, `''` sentinel for missing or no-key), else `cwdFromSlug(slug)`.
  - `summary` = `cleanSummary(firstUserMessage)` (`:422`). `repo` = `extractRepoFromCwd(cwd)` (`:429`, no git check).
  - `id` = `getSessionId` (`:278-285`): stem; if stem is `transcript`, use parent dir name unless it is `agent-transcripts` or `subagents`.
  - `createdAt` = `firstTimestamp ?? birthtime`. `updatedAt` = `mtime` (`:432-433`).
  - `lines`, `bytes`, `model` from parseSessionInfo. `originalPath` = file path.
- Dedupe by id (`:448-454`): keep candidate if existing is strictly older.
- Filter: `bytes > 0 && (lightweight || lines > 0)` (`:457`). Sort by `updatedAt` descending.

### 4. Context extraction
- Read full transcript: `readJsonlFile<unknown>` then `normalizeCursorLine` on each (`:209-221`). Malformed lines are logged and skipped.
- Tool data: `extractAnthropicToolData(lines.map(...), resolvedConfig)` (`:475`). Mapping in `tool-extraction.ts` (not read), same as Droid.
- Notes (`:478-510`):
  - `reasoning` = `extractThinkingHighlights(anthropicMsgs)` with no config, so limit 5.
  - `fidelityWarnings` always = `['Cursor transcript completeness warning: local agent-transcripts are partial exports and may omit tool outputs, images, reasoning, compaction markers, or other hidden SQLite/session state.']` (`:27-28`, `:481`).
  - `model`: first assistant line model.
  - `tokenUsage` created on the first assistant line that has a usage record (`:499`), then summed over all assistant usage records. `input` += `input_tokens`, `output` += `output_tokens`.
  - `cacheTokens` created only when a line has non-zero cache values. Summed `creation` and `read`.
- Pending tasks: `const pendingTasks: string[] = []` (`:512`), never populated. Always `[]`.
- Messages (`:514-532`): for each line, text blocks only.
  - User: `cleanCursorUserText` = strip `<timestamp>` tags, then `cleanUserQueryText` (`:127-129`).
  - Assistant: strip `<timestamp>` tags only (`:518`).
  - Dropped when `isCursorNoiseText` (`:131-139`): empty after cleaning, or `isSystemContent(raw|cleaned)`, or raw or cleaned starts with `<system_reminder>` (underscore form), or user role and not `isRealUserMessage(cleaned)`.
  - Joined with `\n`, trimmed. Skip if empty. Role: user or assistant.
  - `timestamp` = `extractLineTimestamp` (`:180-195`): line or message `timestamp`/`createdAt` via `new Date(str)` if valid. Else first `<timestamp>` tag in any text block, parsed as: month from first 3 letters, AM/PM adjust, `Date.UTC(y, m, d, h, min) - signedOffsetMinutes*60000` (`:141-172`). No offset means UTC.
  - No `toolCalls`, no `sourceId`.
- Window: `slice(-10)` (`:534`). No timeline is returned (`:546-554`).

### 5. Quirks and edge cases
- Dedupe keeps the first-seen candidate on an exact `updatedAt` tie, and the tie order depends on `mapConcurrent` ordering (not read).
- `<timestamp>` tag parsing ignores named time zones. Those fall back to file mtime for discovery (`:38-39`). Context timestamps become undefined in that case.
- Token usage is summed per assistant line with no dedupe. If the same usage appears on repeated lines, totals double count (inference from code, not confirmed against real data).
- Discovery head scan only looks at the first 100 records. A user message beyond that leaves `summary` empty but the session is still listed (`:363-367`).
- Context returns no `timeline`, unlike OpenCode and Amp.
- `repo` is derived from the cwd without a git check.

### 6. External dependencies
- `node:fs` (`existsSync`, `readdirSync` with `withFileTypes`, `promises.readFile` for repo.json, `statSync`), `node:path`.
- `utils/jsonl.ts`: `readJsonlFile`, `scanJsonlHead`, `getFileStats`. `utils/content.ts`: `cleanUserQueryText`, `isRealUserMessage`, `isSystemContent`. `utils/fs-helpers.ts`: `findFiles`, `mapConcurrent`. `utils/slug.ts`: `cwdFromSlug`. `utils/tool-extraction.ts`. `utils/markdown.ts`.

---

## Amp (`src/parsers/amp.ts`, 379 lines)

### 1. Storage
- Base: `$XDG_DATA_HOME/amp/threads` if the env var is set, else `~/.local/share/amp/threads` (`:71-73`). Evaluated once at module load.
- Walk: `findFiles(base, {match: name endsWith .json, recursive: false})` (`:86-90`). Only top-level `*.json` files. No filename or UUID check. Missing base dir returns `[]` (`fs-helpers.ts:24`).

### 2. File format
- One JSON document per thread file (not JSONL). Parsed with `JSON.parse` on the full file (`:97-110`).
- Validation: `id` string, `created` number, `messages` array. Otherwise null (`:101`).
- Thread shape (`AmpThread`, `:48-69`):
  - `id`, `title?`, `created` (ms epoch).
  - `messages[]`: `role` (user|assistant), `messageId` (number), `content[]` blocks `{type, text?, provider?}`, `meta?.sentAt` (ms).
  - `usageLedger.events[]` (`:39-46`): `model?`, `credits?`, `tokens{input, output}`, `operationType?`, `fromMessageId?`, `toMessageId?`.
  - `env.initial.tags[]` (strings, `model:<id>` form).
  - `env.initial.trees[]`: `uri` (must start with `file://`), `repository{url, ref, sha}`.
- Text extraction: `extractTextFromBlocks` keeps only `type === 'text'` blocks with truthy text, joined with `\n`, then trimmed (`:116-118`).

### 3. Session discovery
- `parseAmpSessions()` takes no options (`:212`). No `lightweight`, `cwd`, or `limit`.
- Per file (`:216-245`):
  - `readThreadFile` (full parse). Skip if no `thread.id`.
  - `firstUserMessage` = first user message with non-empty extracted text (`:123-131`).
  - `summary` = `cleanSummary(thread.title || firstUserMessage)` (`:223`), so title wins if non-empty.
  - `metadata` = `extractAmpMetadata` (`:148-161`):
    - `cwd` = `fileURLToPath(trees[0].uri)` if uri starts with `file://`, else `''`. Conversion failure returns `''`.
    - `repo` = `extractRepo({gitUrl: repository.url, cwd})`.
    - `branch` = `ref` with `refs/heads/` stripped; other refs (tags, sha) pass through unchanged (`:152-153`).
    - `gitSha` = `repository.sha`.
  - `id` = `thread.id`. `cwd` = `metadata.cwd || ''`. `repo`, `branch`, `gitSha` as above.
  - `lines` = `raw.split('\n').length` (line count of the pretty-printed JSON, `:234`). `bytes` = size.
  - `createdAt` = `new Date(thread.created)`. `updatedAt` = `new Date(fileStats.mtimeMs)` (`:236-237`).
  - `model` = `extractModel(thread)`, which is the env tag only (`:136-146`). No ledger fallback at discovery.
- Filter: `summary` non-empty (`:248`). Sort by `updatedAt` descending (`:249`). No dedupe.

### 4. Context extraction
- Re-reads the file (`:257`). If it fails, returns an empty context (see below).
- `sessionNotes` (`:166-207`):
  - `model` from tag, else first non-title-generation ledger event `model`.
  - `sourceMetadata` is always set (possibly `{}`) with `cwd, repo, branch, gitSha` when non-empty (`:174-179`).
  - `tokenUsage` summed from ledger `tokens.input` and `tokens.output`, skipping `operationType === 'title-generation'` (`:188-199`). Set only if input or output > 0 (`:201-203`).
- `enrichedSession` (`:268-275`): `cwd: session.cwd || metadata.cwd || ''`, `repo: session.repo || metadata.repo`, `branch`, `gitSha` likewise, `model: session.model || sessionNotes.model`.
- Messages (`:281-301`): `thread.messages.slice(-recentMessages * 2)` (the ×2 window is applied to raw messages before filtering). For each message with non-empty text and role user or assistant: `timestamp = new Date(meta.sentAt ?? thread.created)`, `sourceId = String(messageId)`. Timeline entries are built here too.
- Window: `trimmed = recentMessages.slice(-10)` (`:332`). Timeline is not trimmed, so it can hold up to 20 message events.
- Pending tasks (`:304-331`): scan the last 3 assistant messages (`slice(-3)`), stop at 5. A message qualifies if its lowercased text includes `todo`, `next step`, `remaining`, or `need to`. Then split the original text on `/[.!\n]/`, keep sentences containing any of those keywords, push `truncate(sentence.trim(), 120)`.
- Tool summaries: none. `filesModified`: none. No `toolCalls` on messages. Amp threads carry no tool data in this parser.
- Return (`:346-355`): includes `timeline`.
- Fallback when the thread fails to re-read (`:358-378`): empty `recentMessages`, no `sessionNotes`, markdown from `session`, and no `timeline` key.

### 5. Quirks and edge cases
- `slice(-recentMessages * 2)` at `:281` and `slice(-recentMessages)` at `:332` are the only window operations. With recentMessages 0, `slice(-0)` returns the whole array (see cross-cutting note).
- `sourceMetadata` is always an object, even if empty (`:174`).
- `repo` for a git URL uses the URL regex; `repo` falls back to cwd only if URL yields nothing (`parser-helpers.ts:30-36`).
- `branch` is not stripped for non-`refs/heads/` refs.
- Discovery does not check `messages` content beyond the first user text. A thread with no non-empty user text is dropped from the list (`:248`).
- `updatedAt` is file mtime, not any in-thread time.
- If the same thread id appears in two files, both are listed (no dedupe).

### 6. External dependencies
- `node:fs` (`readFileSync`, `statSync`), `node:path`, `node:url` `fileURLToPath` (`:3`, `:77`).
- `utils/content.ts`: `extractTextFromBlocks`. `utils/fs-helpers.ts`: `findFiles`. `utils/tool-summarizer.ts`: `truncate`. `utils/markdown.ts`. `utils/parser-helpers.ts`: `cleanSummary`, `extractRepo`, `homeDir`.

---

## Cross-cutting port notes
- **`slice(-0)` returns the whole array** (JS). Used by `trimMessages` (`parser-helpers.ts:52`), Cursor (`:534`), Droid (`:381`), OpenCode (`:1316`), Amp (`:281`, `:332`). `recentMessages` min is 0 (`verbosity.ts:124`). The Rust port must special-case 0 to reproduce output.
- **Timestamps.** SQLite and JSON numeric times are ms and passed directly. Droid and Cursor use ISO-like strings through `new Date(str)` (no validation). Cursor also has the custom `<timestamp>` format.
- **Discovery has no `cwd` filter** in any of the four parsers. A `cwd` fast path would be new behaviour.
- **Timeline** exists only in OpenCode (`:1317`) and Amp (`:292`, `:348`). Droid returns an untrimmed timeline (`:370-378`). Cursor returns none.

## Not read or unverified (gaps for the spec)
- `src/utils/tool-extraction.ts`: tool-name sets (`SHELL_TOOLS`, `READ_TOOLS`, etc.), `SKIP_TOOLS`, per-category char limits, `isThinkingTool`, MCP handling. Needed for exact Droid and Cursor tool summaries.
- `src/utils/tool-summarizer.ts`: `SummaryCollector` internals (sample caps, `getSummaries`, `getFilesModified`), `shellSummary`, `fileSummary`, `extractExitCode`.
- `src/utils/diff.ts`: `countDiffStats`, `extractStdoutTail`.
- `src/utils/jsonl.ts`: `scanJsonlHead` counts (raw lines vs parsed records is unverified, which matters for Cursor's 100-record head), `getFileStats` line-count algorithm (`:278-`), `scanJsonlLines` (`:23`, `:45`).
- `src/utils/fs-helpers.ts`: `mapConcurrent` output order (affects Droid and Cursor dedupe tie-breaks).
- `src/utils/slug.ts`: `cwdFromSlug` (used by Droid and Cursor fallbacks).
- `src/config/verbosity.ts`: only the standard-preset values above were read. Handoff sub-config location of `timelineWindow` was inferred from the `handoff.timelineWindow` access and the schema default at `:97`.
- `src/types/schemas.ts` `ContentBlockSchema` (used inside Droid and Cursor message schemas) was not read.
- Node 22+ requirement for `node:sqlite` comes from CLAUDE.md, not from code.
