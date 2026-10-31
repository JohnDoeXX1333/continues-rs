## Answer

Cline, roo-code and kilo-code share one JSON task parser (`cline.ts`). Roo-code differs only in its token-usage fallback and text-role rule. Kilo-code also reads a read-only SQLite store (`kilo.db`) that is the primary source when present. Antigravity is a separate parser (`antigravity.ts`) that reads a hand-decoded protobuf state summary from `state.vscdb`, an optional live language-server RPC, brain markdown artifacts, and legacy JSON/JSONL files. Its `conversations/*.pb` transcripts are encrypted and are never decoded, only listed by filename.

Config limits below come from the `standard` preset (`src/config/verbosity.ts:229-288`), which all parsers use by default (`getPreset('standard')`).

---

## cline

Shared JSON logic is described once under cline. roo-code and kilo-code reference it.

### 1. Storage

- Extension ids and override keys (`src/parsers/cline.ts:36-61`):
  - `saoudrizwan.claude-dev`, setting `cline.customStoragePath`, env `CLINE_STORAGE_PATH`, `CONTINUES_CLINE_STORAGE_PATH`.
- Global storage bases (`cline.ts:240-277`):
  - darwin: `~/Library/Application Support/{Code,Code - Insiders,Cursor,Windsurf}/User/globalStorage`
  - linux: `~/.config/{...}/User/globalStorage`
  - win32: `%APPDATA%` (fallback `~/AppData/Roaming`) plus the same four product dirs
  - all platforms: `~/.vscode-server/data/User/globalStorage`, `~/.vscode-server-insiders/...`, `~/.cursor-server/...`, `~/.cursor-server-insiders/...`
- JetBrains (`cline.ts:279-292`, `446-452`): darwin `~/Library/Application Support/JetBrains`, win32 `%APPDATA%/JetBrains`, else `~/.config/JetBrains`. Any directory named `globalStorage` within depth 3 is a base (`findDirsNamed`, `cline.ts:417-444`).
- CLI (`cline.ts:454-460`, source `cline` only): `$CLINE_DIR/data` if set, then `~/.cline/data`.
- Per base, storage root is `<base>/<ext.id>`; tasks are at `<storageRoot>/tasks/<taskId>/` (`cline.ts:462-486`).
- Custom roots (`cline.ts:394-415`): every env key in list order is added without an existence check, then each base's sibling `settings.json` (`path.dirname(base)/settings.json`, `cline.ts:318-320`) is read as JSONC (`stripJsonComments`, `cline.ts:331-382`, which also strips trailing commas). Only absolute paths survive after `~` expansion (`expandHomePath`, `cline.ts:322-329`). Nothing is exclusive; all candidates are added. Dedup key is `source:resolvedTasksRoot` (`cline.ts:499-505`).
- Walk pattern: no recursion. `readdir(tasksRoot)` and take direct subdirectories; the directory name is the task id. A task is kept only if at least one of `ui_messages.json`, `api_conversation_history.json`, `task_metadata.json`, `history_item.json` exists (`TASK_SIGNAL_FILES`, `cline.ts:72-77`; `cline.ts:508-541`).
- Task history index candidates per storage root, in order (`cline.ts:934-941`): `state/taskHistory.json`, `taskHistory.json`, `tasks/_index.json`, `_index.json`.

### 2. File format

All JSON, read whole with `fs.readFile` then `JSON.parse` (`readJson`, `cline.ts:837-845`). No JSONL, no SQLite.

- `ui_messages.json`: array. Entry fields (`normalizeRawMessage`, `cline.ts:722-740`): `type` (required string), `ts` (number), `say`, `ask`, `text`, `reasoning`, `images[]`, `files[]`, `partial` (bool), `modelInfo` (`modelId`|`model_id`, `providerId`|`model_provider_id`, `mode`; `cline.ts:713-720`). Entries without string `type` are dropped.
- `api_conversation_history.json`: array (`normalizeApiMessage`, `cline.ts:760-786`). Keeps only `role` user or assistant. `content` is a string or an array of blocks. Block fields (`cline.ts:742-758`): `type`, `text`, `thinking`, `id`, `name`, `input`, `tool_use_id`, `content`, `is_error`. Message fields: `id`, `ts`, `modelInfo`, `metrics` (record).
- `task_metadata.json` (`cline.ts:788-803`): `model_usage[]`, `files_in_context[]`, `environment_history[]`; each only kept if a non-empty array of records.
- `taskHistory.json` (`taskHistoryArray`, `cline.ts:884-891`): a bare array, or an object whose `taskHistory`, `history`, `items` or `entries` key is an array. Item fields (`normalizeTaskHistoryItem`, `cline.ts:805-825`): `id` (required), `ts`, `task`, `tokensIn`, `tokensOut`, `cacheWrites`, `cacheReads`, `cwdOnTaskInitialization` (falls back to `workspace`), `workspace`, `modelId`, `mode`, `status`, `apiConfigName`.
- `history_item.json`: single object; kept only if `id` equals the task id (`cline.ts:911-924`).
- `ui_messages` record kinds used: `say` = task, user_feedback, user_feedback_diff, text, completion_result, reasoning, api_req_started, api_req_finished, deleted_api_reqs, subagent_usage. `ask` = followup, plan_mode_respond, act_mode_respond, completion_result, resume_task, resume_completed_task, mistake_limit_reached, api_req_failed, new_task, condense, summarize_task, report_bug, tool.
- API tool blocks: `tool_use` (`name`, `id`, `input`) and `tool_result` (`tool_use_id`, `content` string or `[{type:"text",text}]`, `is_error`).

### 3. Session discovery

Entry point `parseSessionsForSource` (`cline.ts:2384-2447`). No lightweight mode: every task's four companion files are fully read and parsed. A per-call cache holds the `taskHistory` read per storage root (`cline.ts:2389-2398`).

- Skipped when there are no ui messages, no api messages and no history item (`cline.ts:2402`).
- `summary`: first user message from `extractFirstUserMessage(ui)` (`cline.ts:1544-1556`), else `extractFirstApiUserMessage(api)` with `<environment_details>` stripped (`cline.ts:1925-1936`), else `taskHistory.task`. Then `cleanSummary` (collapse whitespace, 50 chars max, `parser-helpers.ts:9-11`). Empty summary means the task is skipped (`cline.ts:2410`).
- Skipped if no companion file exists (`cline.ts:2412-2413`).
- `id` = task directory name (`taskId`).
- `createdAt` / `updatedAt`: min / max of all `ts` values from ui messages, api messages and history item (`messageTimestamps`, `cline.ts:2366-2376`). Read as raw milliseconds with no unit check. Fallback is min birthtime / max mtime over existing companion files (`cline.ts:2417-2424`).
- `cwd` (`resolveCwd`, `cline.ts:2126-2133`): `taskHistory.cwdOnTaskInitialization` (which already falls back to `workspace`, `cline.ts:818`), else `findCwdInValue` over `api_req_started`/`api_req_finished` JSON in ui messages (`cline.ts:2077-2089`), else `extractCwdFromText` over api history text (`cline.ts:2109-2115`). Backslashes become `/` (`cline.ts:2122-2124`).
- `repo` = last two path components of cwd (`extractRepoFromCwd`, `parser-helpers.ts:17-24`), set only when cwd is non-empty (`cline.ts:2432`).
- `branch` and `gitSha` are never set (no reference in `cline.ts`).
- `model`: `resolveModel` precedence (`cline.ts:1980-1987`): last `task_metadata.model_usage[].model_id|modelId`, then `taskHistory.modelId`, then last api `modelInfo.modelId`, then last ui `modelInfo.modelId`.
- `lines` = `ui.length || api.length` (`cline.ts:2434`). `bytes` = sum of sizes of existing companion files (`cline.ts:2435`). `originalPath` = first existing companion in order ui, api, metadata, history_item (`cline.ts:2350-2362`, `2438`).
- Sort: `updatedAt` descending (`cline.ts:2446`). Per-task errors are swallowed (`cline.ts:2441-2443`).
- No cwd-filter fast path.

### 4. Context extraction

`extractContextShared` (`cline.ts:2549-2622`). Reloads the task from `originalPath` (`loadTaskDataFromOriginalPath`, `cline.ts:1002-1005`; taskDir is `dirname` when the path ends in `.json`, `cline.ts:955-957`).

- Messages: `uiConversation = buildConversation(ui)`; falls back to `buildApiConversation(api)` only when the ui conversation is empty (`cline.ts:2554-2556`).
- `classifyRole` (`cline.ts:1491-1535`):
  - ask in the assistant list (see section 2) gives assistant. Other asks (for example `tool`, `command`) are dropped.
  - say `task`, `user_feedback`, `user_feedback_diff` gives user.
  - say `text` gives assistant if an api_req event was already seen or `partial` is defined; otherwise user.
  - say `completion_result`, `reasoning` gives assistant.
  - Everything else (api_req_*, tool, deleted_api_reqs, subagent_usage) is dropped.
- Text: `messageText` (`cline.ts:1007-1009`) uses `reasoning ?? text` for say reasoning, else `text`. Trimmed; empty dropped. `timestamp = new Date(ts)`.
- Streaming merge (`cline.ts:1580-1600`): when the new message has the same role and `type:say|ask` kind as the last kept assistant message and `partial` is true or false, it replaces that message in place. A `partial:true` marks it open; `partial:false` closes it.
- `buildApiConversation` (`cline.ts:1054-1093`): user text has `<environment_details>` stripped (case-insensitive). Assistant text is `text` plus `thinking` blocks joined with `\n` (`cline.ts:1015-1023`). Each `tool_use` becomes a `toolCall` with `arguments = input`, `result = truncate(text, 100)` (`mcp.resultChars`), `success = !is_error`. Empty text becomes `[Used tools: a, b]`. Messages with only tool_result blocks are dropped.
- `recentMessages = allConversation.slice(-10)` (`cline.ts:2557`). This is a plain tail slice, not `trimMessages`, so it may hold no user turn.
- Tool summaries (`extractToolData`, `cline.ts:2325-2348`), one collector, in this order:
  1. Each api `tool_use` block in order, dispatched by name (`addClineToolSummary`, `cline.ts:2165-2254`). Category key is the raw tool name:
     - `execute_command`: `shellSummary(command, result)`; data `{category:"shell", command, stdoutTail: truncate(result, 2000)}` plus `errored`/`errorMessage` on error.
     - `read_file`: `fileSummary("read", path)`; data `{category:"read", filePath}`; `filePath` set, `isWrite` false.
     - `write_to_file`: `fileSummary("write", path, undefined, true)`; data `{category:"write", filePath, isNewFile:true}`; `isWrite` true.
     - `replace_in_file`, `apply_diff`: `fileSummary("edit", path)`; data `{category:"edit", filePath}`; `isWrite` true.
     - `search_files`: `grepSummary(regex|pattern|query, path)`; data `{category:"grep", pattern, targetPath?}`; no file.
     - `list_files`, `list_code_definition_names`: target = path or `'.'`; `globSummary`; data `{category:"glob", pattern}`.
     - default: `mcpSummary(name, args, result[:80])`; `args = JSON.stringify(input)` truncated to 100; data `{category:"mcp", toolName, params, result[:100]}`.
     - Path = `path` | `file_path` | `filePath` (`cline.ts:2149-2151`). Results appended via `withResult`, which cuts the result to 80 chars.
  2. UI-only tool records (`addUiToolSummaries`, `cline.ts:2283-2306`): ask or say `tool` with text. JSON gives `tool`|`toolName`|`tool_name`|`name` and `path`|`file_path`|`filePath`; otherwise XML tags `<tool_name>`, `<path>`, `<file_path>`, else the first `<tag>`. Category `ui:<tool>` (or `ui:tool`), summary `requested <tool> <path>`, `isWrite` only when a path exists and the name matches write|edit|replace|apply|diff|patch.
  3. Metadata (`addMetadataFiles`, `cline.ts:2308-2323`): `files_in_context` entries whose `record_source` is `cline_edited` or `user_edited`, or which have numeric `cline_edit_date` / `user_edit_date`, go to `trackFile` (no summary entry).
- `filesModified` = collector files: tool writes with a path, plus UI write tools, plus metadata edits.
- `pendingTasks` (`cline.ts:2578-2587`), max 10 (`pendingTasks.maxTasks`, `verbosity.ts:288`):
  1. `extractPendingTasks(ui, max)` (`cline.ts:1871-1901`): walks ui messages backwards over say `completion_result`/`text` or ask `completion_result` with text, scans lines, takes the first message that yields tasks.
  2. Else the last assistant conversation message (`pendingLinesFromText`, `cline.ts:1903-1914`).
  3. Else the same over the api conversation.
  - Line predicate: trimmed lowercase starts with `- [ ]` or `todo:`, or includes `next step`, and length > 5. Each line truncated to 200.
- Reasoning (`cline.ts:2565-2568`): ui say reasoning with text of 10+ characters, truncated to 200, max 5. Else api `thinking` blocks of assistant messages, same rules.
- Token usage (`chooseUsageNotes`, `cline.ts:1826-1834`), first source with any value wins:
  1. `taskHistory` `tokensIn`/`tokensOut` (input/output) and `cacheWrites`/`cacheReads` (creation/read). `cline.ts:1751-1768`.
  2. Api history `metrics.tokens.prompt|completion|cached`, else `metrics.tokensIn|tokensOut|cacheReads`. Creation is always 0. `cline.ts:1770-1802`.
  3. Cline: `extractTokenUsage` (`cline.ts:1628-1677`) sums `tokensIn`, `tokensOut`, `cacheWrites`, `cacheReads` over say `api_req_started`, `deleted_api_reqs`, `subagent_usage`. `api_req_finished` is excluded on purpose (comment at `cline.ts:1617-1619`).
  4. Roo: `extractRooTokenUsage` (see roo-code).
- Notes: `model`, `sourceMetadata` (`apiConversationMessages` count; `taskMetadata.filesInContext` and `modelUsage` counts; `historyItem.status|mode|apiConfigName`, `cline.ts:1989-2008`), `fidelityWarnings` (see section 5).
- Markdown via `generateHandoffMarkdown(...)` (`cline.ts:2603-2611`). Returned `cwd` is `resolveCwd(data) || session.cwd`.

### 5. Quirks and edge cases

- Timestamps: Cline `ts` is used as raw milliseconds (`cline.ts:1086`, `1578`, `2366-2376`). Kilo DB uses a seconds heuristic (`timestampFromValue`, `cline.ts:1131-1136`: values under 1e10 are multiplied by 1000). Port the two rules separately.
- `Math.min(...timestamps)` and `Math.min(...stats)` spread arrays (`cline.ts:2419-2424`). Very large arrays can overflow the call stack.
- Invalid JSON in a companion file gives a warning and an empty array, not a skip. Warning strings (`cline.ts:843`, `853`, `869`, `921`, `2345`):
  - `ui_messages.json could not be parsed (invalid JSON)` (and the same pattern for other files)
  - `ui_messages.json had unexpected shape (expected JSON array)`
  - `history_item.json had unexpected shape (expected JSON object)`
  - `UI-only tool records are approval/status records; tool results may be incomplete.`
- Non-array `ui_messages.json` gives an empty ui list, with a warning. Non-object `task_metadata.json` gives `undefined` with no warning (`cline.ts:878-882`).
- Roo and Kilo task history share one `taskHistory` read per storage root per discovery pass, so warnings are de-duplicated (`cline.ts:986-990`).
- Discovery only needs one signal file, but summary/companion requirements can still drop the task (see section 3).
- Context-time `findCwdInValue` depth limit is 4 (`cline.ts:2042`). Path-like strings are accepted only under known keys or after an explicit marker (`cline.ts:2018-2026`, `2091-2107`). The three marker regexes are:
  - `/Current Working Directory\s*\(([^)]+)\)/iu`
  - `/Current Working Directory\s*:\s*([^\n\r]+)/iu`
  - `/\bcwd\s*[:=]\s*(\S+)/iu`
- `stringifyArgs` JSON-stringifies with `truncate` (adds `...` past the limit, `tool-summarizer.ts:14-17`).
- `SummaryCollector.add` in code is `add(category, summary, opts?)` with an options object (`tool-summarizer.ts:152`). CLAUDE.md describes a positional form; the code wins.

### 6. External dependencies

- `node:fs` (`readdir` with `withFileTypes`, `access`, `stat` for `birthtime`/`mtime`, `readFile`).
- `node:path` (resolve, join, dirname, basename, extname).
- `os.homedir` via `homeDir()` (`parser-helpers.ts:42-44`).
- `process.platform` and `process.env` (`APPDATA`, `CLINE_DIR`, custom storage keys).
- No `zlib`, `crypto`, `child_process` or `https` in this file.
- `logger` for debug/warn only.

---

## roo-code

### 1. Storage

Two extension ids map to source `roo-code` (`cline.ts:43-54`):
- `rooveterinaryinc.roo-cline`: setting `roo-cline.customStoragePath`; env `ROO_CODE_STORAGE_PATH`, `ROO_CLINE_STORAGE_PATH`, `CONTINUES_ROO_CODE_STORAGE_PATH`.
- `roo-code.roo-cline`: no override keys.
All base dirs, JetBrains, custom roots and the walk pattern are as in cline section 1. Roo is not added to the CLI `~/.cline/data` roots (`cline.ts:465-473`).

### 2. File format

Identical to cline (section 2 above).

### 3. Session discovery

Same as cline (`parseRooCodeSessions` → `parseSessionsForSource('roo-code')`, `cline.ts:2736-2738`). `source` is `roo-code`.

### 4. Context extraction

Same as cline with two differences:
- Text role: identical rule (`classifyRole`); roo's own comment describes the first `text` as the initial user task (`cline.ts:1521-1525`).
- Token fallback (step 3 of `chooseUsageNotes`, `cline.ts:1833`) uses `extractRooTokenUsage` (`cline.ts:1679-1749`). It reads say `api_req_started` and `api_req_finished` only:
  - Cumulative fields `totalTokensIn`, `totalTokensOut`, `totalCacheWrites`, `totalCacheReads` take the max (`trackMax`).
  - If any cumulative field exists, `tokenUsage` = cumulative in/out (default 0) and cache = cumulative writes/reads.
  - Else incremental sums of `tokensIn`, `tokensOut`, `cacheWrites`, `cacheReads` are used.
  - `deleted_api_reqs` and `subagent_usage` are not read for roo.

### 5. Quirks and edge cases

- The `partial !== undefined` test (`cline.ts:1525`) decides user versus assistant for `text` before any api request is seen.
- Roo's cumulative max is per field and is not reset between requests.

### 6. External dependencies

As cline section 6.

---

## kilo-code

### 1. Storage

Two stores. The JSON task path uses the same VS Code layout as cline with the id `kilocode.kilo-code` (`cline.ts:55-60`; settings `kilo-code.customStoragePath`; env `KILO_CODE_STORAGE_PATH`, `CONTINUES_KILO_CODE_STORAGE_PATH`). The SQLite path:

- Data roots (`getKiloDataRoots`, `cline.ts:561-581`), in order:
  1. `$XDG_DATA_HOME/kilo` if `XDG_DATA_HOME` is set (trimmed).
  2. `~/.local/share/kilo` (always).
  3. darwin: `~/Library/Application Support/kilo`.
  4. win32: `%LOCALAPPDATA%/kilo`, then `%APPDATA%/kilo`.
  Deduplicated via `uniquePaths`.
- DB file candidates (`getKiloDbCandidatePaths`, `cline.ts:583-592`):
  - `KILO_DB` set to `:memory:` gives none.
  - `KILO_DB` absolute gives that file only.
  - `KILO_DB` relative is joined to each data root.
  - Unset: `kilo.db` in each data root.
  - Existing files only (`discoverKiloDbPaths`, `cline.ts:594-600`). All existing DBs are read; results are merged by id.
- The JSON `kilo-code` task path is also discovered and merged (`parseKiloSessionsAll`, `cline.ts:2529-2541`).

### 2. File format

SQLite via `node:sqlite`, opened `{open:true, readOnly:true}` (`openKiloDb`, `cline.ts:609-620`). Tables read:
- `session`: `id`, `project_id`, `slug`, `directory`, `title`, `version`, `time_created`, `time_updated`.
- `message`: `id`, `session_id`, `time_created`, `data` (JSON text).
- `part`: `id`, `message_id`, `time_created`, `data` (JSON text).
- `project`: `id`, `worktree`.

Schema probe is `PRAGMA table_info(<table>)` (`cline.ts:622-634`). Required (`cline.ts:650-654`): `session.id`; `message.id`, `session_id`, `data`; `part.message_id`, `data`. Failing schemas are skipped with `logger.warn` (`cline.ts:675-677`). The warning text is `Kilo SQLite schema unsupported: "<table>" table is missing column(s): ...`.

Queries (all `?`-bound):
- Discovery sessions: `SELECT <cols> FROM session ORDER BY time_updated DESC` (falls back to `id DESC`, `cline.ts:2465-2476`). Cols are whichever of the 8 session columns exist.
- Discovery messages: `SELECT id, time_created, data FROM message WHERE session_id = ? ORDER BY time_created ASC, id ASC` (`orderBy` fallbacks, `cline.ts:1278-1283`, `1307-1314`).
- Discovery first-user parts: `SELECT id, message_id, time_created, data FROM part WHERE message_id = ? ORDER BY time_created ASC, id ASC` (`cline.ts:1366-1374`).
- Project worktree: `SELECT worktree FROM project WHERE id = ?` (`cline.ts:1465`).
- Context session row: `SELECT id, project_id, slug, directory, title, version FROM session WHERE id = ?` (`cline.ts:2656-2658`).
- Context messages: `SELECT id, session_id, time_created, data FROM message WHERE session_id = ? ORDER BY ...` (`cline.ts:1399-1403`). Then one part query per message (N+1, `cline.ts:1433-1437`).

Message `data` JSON fields:
- `role`: user, assistant or system; other values dropped (`cline.ts:1138-1142`).
- Model: `modelID`|`modelId`|`model`|`providerID`|`providerId` (`cline.ts:1347`, `1429`).
- Tokens (`addKiloTokenUsage`, `cline.ts:1222-1265`): `tokens.input|inputTokens`, `tokens.output|outputTokens`, `tokens.reasoning`, `tokens.cache.read`, `tokens.cache.write|creation`, `tokens.cacheRead`, `tokens.cacheWrite`; or `usage.input_tokens`, `usage.output_tokens`, `usage.reasoning_tokens`, `usage.cache_read_input_tokens`, `usage.cache_creation_input_tokens`.

Part `data` JSON, by `type` (`extractKiloPartContent`, `cline.ts:1166-1220`):
- `text`: `text`|`content`|`message`.
- `reasoning`: `[reasoning] <text|summary|content>`.
- `tool`: `[tool:<tool|name, default "tool">]` (or `[tool:<name>:<status>]` when `state.status` is not `completed`), then input preview (`state.input` or `input`, 90 chars), then output preview (`state.output|state.error`, or `output|error`, 120 chars). Joined with spaces.
- `file`: `[file] <filename|name|url|mime|attachment> (mime)`.
- `subtask`: `[subtask:<agent>] <description|prompt|command>`.
- `retry`: `[retry:<attempt>] <error.message|name|code or error string>`.
- `patch`, `snapshot`, `agent`, `compaction`: `[type] <text|summary|content|diff|message|preview>`.
- `step-start`, `step-finish`, and any other type: empty (dropped).

### 3. Session discovery

`parseKiloDbSessions` (`cline.ts:2449-2527`), then merge in `parseKiloSessionsAll` (`cline.ts:2529-2541`).

Per DB session row:
- `id` = `session.id`; rows without id skipped.
- Lightweight summary (`readKiloDbDiscoverySummary`, `cline.ts:1302-1363`): one message query, first user id, first assistant id and model, first/last message timestamps, plus at most one part query for the first user message. `rowCount` = count of all message rows for the session. Rows where `data.role` is missing are still counted.
- `summary`: `title` unless it is empty or matches `/^new session\b/i` (`isUnhelpfulDbTitle`, `cline.ts:1483-1485`). Then first user message text, then `slug`. Then `cleanSummary` (50 chars). Empty means skipped (`cline.ts:2489-2493`).
- `cwd` = `session.directory`, else `project.worktree` via `project_id` (`cline.ts:2495-2496`). `repo` = last two components of cwd.
- `createdAt` = `timestampFromValue(time_created)`, else first message timestamp, else db `birthtime`. `updatedAt` = `time_updated`, else last message timestamp, else db `mtime` (`cline.ts:2497-2498`).
- `lines` = message row count. `bytes` = db file size (shared by all sessions in that DB). `originalPath` = db path. `model` = first assistant message model.
- Rows with zero messages skipped (`cline.ts:2487`).
- Dedup by id: later rows replace an earlier one only if strictly newer (`cline.ts:2514-2517`). The JSON task path replaces DB only if strictly newer (`cline.ts:2535-2537`). Ties keep the DB session, and the first DB root wins ties between DBs.
- Whole-DB errors are logged and the DB is skipped (`cline.ts:2519-2523`).
- Sort: `updatedAt` descending.

### 4. Context extraction

`extractKiloCodeContext` (`cline.ts:2756-2761`). If `source === 'kilo-code'` and the `originalPath` is not a companion path (`isTaskCompanionPath`: grandparent of file named `tasks`, `cline.ts:2624-2630`), use the DB path. Otherwise use the JSON path (`extractContextShared`, identical to cline).

DB path (`extractKiloDbContext`, `cline.ts:2666-2719`):
- Opens DB; re-checks schema; on failure returns an empty context with warning `Kilo SQLite database could not be opened: <path>`, or the schema warnings (`cline.ts:2632-2649`).
- `readKiloDbMessagesFromHandle` (`cline.ts:1391-1460`): all messages in order; `role` from `data.role`; content = its parts' `extractKiloPartContent` joined with `\n` and trimmed; empty content dropped; `timestamp` from `time_created`.
- Notes: `model` = first assistant model; token usage and cache summed over all messages; `thinkingTokens` from reasoning; reasoning highlights from reasoning parts of 10+ chars, truncated to 200, max 5; `activeTimeMs` = last minus first message timestamp (`cline.ts:1454-1457`).
- `sessionNotes.rawAccess = {kind:"sqlite", path}`. `sourceMetadata` = `{storage:"sqlite", dbPath, slug?, version?, projectId?}` (`cline.ts:1473-1481`).
- Warnings: zero message rows gives `Kilo SQLite session "<id>" has no readable message rows.`; an extraction exception gives `Kilo SQLite session "<id>" could not be extracted without losing fidelity.`
- `recentMessages = messages.slice(-10)` (`cline.ts:2698`). Not `trimMessages`.
- `toolSummaries = []`, `filesModified = []`, `pendingTasks = []`. Tool activity survives only as `[tool:...]` text lines (design note at `cline.ts:1148-1157`).

### 5. Quirks and edge cases

- Kilo DB path produces no tool summaries, no files modified and no pending tasks. The JSON path does.
- DB discovery and context both use per-message part queries (N+1 on full extraction).
- Unreadable or unsupported DBs are dropped silently from discovery (warning only).
- `node:sqlite` requires Node 22+; the module is loaded via `require` (`cline.ts:611`).
- The DB file is shared; `bytes` is not per-session.

### 6. External dependencies

- `node:sqlite` `DatabaseSync` with `readOnly: true`, used for all DB reads.
- `node:fs` `stat` on the DB (size, birthtime, mtime).
- `createRequire(import.meta.url)` to load `node:sqlite` (`cline.ts:28`).
- `os.homedir`, `process.platform`, `XDG_DATA_HOME`, `LOCALAPPDATA`, `APPDATA`, `KILO_DB`.

---

## antigravity

### 1. Storage

Root (`getAntigravityRoot`, `antigravity.ts:125-132`):
- `ANTIGRAVITY_HOME` (trimmed; `~` and `~`+sep expanded, `antigravity.ts:119-123`) if set.
- Else base = `GEMINI_CLI_HOME` or the home directory. If basename of base is `antigravity`, root = base. Else root = `<base>/.gemini/antigravity`.

Subdirectories (`antigravity.ts:134-144`):
- `conversations/` (`*.pb` files; encrypted, filename only).
- `brain/` (directories named as UUID, or any directory that has an artifact).
- `code_tracker/` (recursive `.json` and `.jsonl` files, legacy sessions).

State DB (`getStateDbPaths`, `antigravity.ts:146-163`):
- `ANTIGRAVITY_STATE_DB` (expanded) if set, single path.
- darwin: `~/Library/Application Support/Antigravity/User/globalStorage/state.vscdb`.
- win32: `%APPDATA%/Antigravity/User/globalStorage/state.vscdb`.
- linux: `(XDG_CONFIG_HOME or ~/.config)/Antigravity/User/globalStorage/state.vscdb`.

Brain artifacts (`BRAIN_ARTIFACT_BASE_FILES`, `antigravity.ts:25`): `task.md`, `implementation_plan.md`, `walkthrough.md`. Lookup (`findBrainArtifactPath`, `antigravity.ts:286-302`): exact name first, else the newest by `mtimeMs` among files starting with `<base>.resolved`.

Live RPC env: `ANTIGRAVITY_DISABLE_RPC=1` disables RPC entirely (`antigravity.ts:934`, `1644`). `CONTINUES_LAUNCH_ANTIGRAVITY` controls auto-launch (see section 4). `CONTINUES_LAUNCH_TIMEOUT_MS` (default 25000) and `CONTINUES_LAUNCH_POLL_INTERVAL_MS` (default 500) via `envOverrideMs` (`antigravity.ts:31-44`).

### 2. File format

- `.pb` conversation files: not read; only `basename` used as the session id (`discoverConversationRecords`, `antigravity.ts:277-284`). Their byte size and mtime contribute to stats.
- State: SQLite `ItemTable(key, value)`, read-only, one open per key (`readStateValue`, `antigravity.ts:419-436`). Query: `SELECT value FROM ItemTable WHERE key = ?`. Keys tried in order (`antigravity.ts:24`): `antigravityUnifiedStateSync.trajectorySummaries`, then `unifiedStateSync.trajectorySummaries`. `value` may be string, Uint8Array (decoded UTF-8) or other (`String(value)`).
- The state value is base64 protobuf, hand-decoded (no schema library):
  - Outer message: repeated field 1 entries. Each entry: field 1 = session id (UTF-8 string); field 2 = value message whose field 1 is a base64 string of the summary bytes (`parseStateSummaryMap`, `antigravity.ts:660-742`).
  - Summary message (`extractStateSummaryFromProto`, `antigravity.ts:599-658`):
    - field 1 (len-delim): title (first non-empty only, trimmed).
    - field 2 (varint): `primaryCount`; field 16 (varint): `secondaryCount`. `stepCount = max(primary, secondary)` if > 0.
    - fields 3, 7, 10 (len-delim): timestamp message (`parseTimestampMessage`: field 1 seconds varint, field 2 nanos varint; valid if seconds in 946684800..4102444800; result `round(seconds*1000 + nanos/1e6)`), fallback `findTimestampInProto` depth 1.
    - field 15: `findTimestampInProto` depth 2.
    - `createdAt` = min unique timestamp; `updatedAt` = max.
    - `cwd` = `extractFolderFromSummaryProto` (`antigravity.ts:587-597`): walks all nested UTF-8 strings to depth 6, regex `/#?file:\/\/[^\s"]+/u`, strip leading `#`, cut at first control char, decode.
- Varint (`readVarint`, `antigravity.ts:455-470`): accumulated with float arithmetic (`* 2 ** shift`), max shift 53; no BigInt. Wire types 0, 1, 2, 5 handled; others abort the parse.
- Live RPC: JSON over HTTPS to `127.0.0.1:<port>/exa.language_server_pb.LanguageServerService/<Method>` (`callRpc`, `antigravity.ts:949-1007`). Header `x-codeium-csrf-token`. Methods used: `GetAllCascadeTrajectories` (payload `{}`), `GetCascadeTrajectorySteps` and `GetCascadeTrajectory` (payload `{cascadeId}`).
- Brain artifacts: plain markdown.
- Legacy JSON/JSONL under `code_tracker/`: read line by line (`readline`, `crlfDelay: Infinity`). Each line is cut at its first `{` (`stripBinaryPrefix`, `antigravity.ts:321-325`), then JSON.parse. Record kept if `type` is a non-empty string and `content` is a string; `timestamp` is a string or `''` (`antigravity.ts:327-346`). Multi-line JSON documents will not parse.

### 3. Session discovery

`parseAntigravitySessions` (`antigravity.ts:1173-1183`). Records merged by id from five sources, in order (`discoverRecords`, `antigravity.ts:1163-1171`): conversation `.pb` names, brain dirs, state summaries, live RPC summaries, legacy files. Later sources patch earlier ones (`addRecord`, `antigravity.ts:271-275`).

- Brain dir inclusion: UUID-shaped name, or any dir with at least one artifact (`antigravity.ts:311-319`).
- Live summary (`parseLiveSummaryResponse`, `antigravity.ts:795-819`): array under `trajectorySummaries`, `cascadeTrajectories` or `trajectories`, or a map keyed by id. Id = `cascadeId|composerId|id|trajectoryId`. Fields (`parseLiveSummary`, `antigravity.ts:768-793`): cwd from `workspaces[0].workspaceFolderAbsoluteUri|workspaceFolderUri|uri|path`, else top-level `cwd|folder|workspaceFolderAbsoluteUri|workspaceFolderUri`; `createdAt` from `createdTime|createdAt|creationTime`; `updatedAt` from `lastModifiedTime|updatedAt|lastUpdatedAt` (both via `new Date(string)`); title from `summary|title|name`; `stepCount` from `stepCount|bubbleCount|messageCount`; model from `lastGeneratorModelUid|model|modelUid` via `normalizeModelName` (strip `MODEL_` prefix, `_` to `-`, lowercase, `antigravity.ts:1018-1023`).
- Legacy id: `legacy:` + path relative to `code_tracker` with separators replaced by `:` and extension removed (`antigravity.ts:396-401`). Files with no user or assistant entry are skipped.

`buildSessionFromRecord` (`antigravity.ts:1103-1134`):
- Skipped if neither `conversationPath` nor `brainDir`.
- `title` = live title, then state title, then `titleFromBrain` (first markdown heading of the artifacts in order, else `cleanSummary(text, 80)`; `antigravity.ts:1047-1057`).
- `cwd` = live cwd, then state cwd, then `inferCwdFromBrain` (first `file://` URI in artifacts, decoded; `antigravity.ts:1059-1071`), else `''`.
- `createdAt` = live, then state, then min of `birthtimeMs||ctimeMs||mtimeMs` over `.pb` and artifacts, then max mtime, else epoch 0.
- `updatedAt` = live, then state, then max mtime, else `createdAt`.
- `summary` = `cleanSummary(title ?? "Antigravity conversation <id[0:8]>", 80)`.
- `lines` = live stepCount, then state stepCount, then artifact count. `bytes` = sum of `.pb` and artifact sizes.
- `originalPath` = conversation path, else brain dir, else the root.
- `model` = live model only (`antigravity.ts:1132`). `repo` = last two components of cwd.

Legacy session (`buildLegacySession`, `antigravity.ts:1136-1161`): `cwd: ''`, `repo: 'antigravity'`. `lines` = count of user and assistant entries. `createdAt` = first relevant timestamp (string parse, fallback file mtime), `updatedAt` = last relevant timestamp. `summary` = `cleanSummary(first user content, 80)`, else `Antigravity legacy session <id>`.

Sort: `updatedAt` descending.

### 4. Context extraction

`extractAntigravityContext` (`antigravity.ts:1757-1796`), in order:

1. Legacy (`id` starts with `legacy:`): `readLegacyMessages` keeps all user and assistant entries (content untruncated), timestamp fallback to session `updatedAt`. `trimMessages(10)`. No notes.
2. Live: `extractLiveContext(session, config)` (`antigravity.ts:1572-1603`). Finds an RPC connection, calls `GetCascadeTrajectorySteps`. Steps from `response.steps` or `response.trajectory.steps`. If empty, calls `GetCascadeTrajectory` and uses its steps. If steps exist, also calls `GetCascadeTrajectory` for the trajectory tail. Used if `liveHasContent` (any message, tool summary, file, pending task, or notes; `antigravity.ts:1605-1613`).
3. Auto-launch (`tryAutoLaunchAndConnect`, `antigravity.ts:1693-1734`): only if `shouldAutoLaunchAntigravity` (`antigravity.ts:1642-1650`): `ANTIGRAVITY_DISABLE_RPC=1` disables; `CONTINUES_LAUNCH_ANTIGRAVITY` `0|false|no` disables, `1|true|yes` enables; default is `process.stdout.isTTY`. Only spawns if RPC is currently down. Spawn (`antigravity.ts:1652-1675`): darwin `open -a Antigravity`, win32 `cmd /c start "" antigravity`, else `antigravity`; detached, stdio ignored, `unref`. Polls every 500 ms until 25 s. Then a second live extraction.
4. Offline (`extractOfflineContext`, `antigravity.ts:1736-1755`): brain dir = `<brain>/<id>` if it exists, else `dirname(originalPath)` if its basename is the id and it has artifacts (`antigravity.ts:1205-1212`). Messages from artifacts (`readOfflineArtifacts`, `antigravity.ts:1229-1277`):
   - `task.md`: user message, content = first heading or `cleanSummary(text,100)`; pending tasks from it.
   - `implementation_plan.md`: assistant `Implementation plan:\n\n<text>`.
   - `walkthrough.md`: assistant `Walkthrough:\n\n<text>`.
   - Pending from `pendingTasksFromMarkdown` (`antigravity.ts:1220-1227`): `^\s*[-*]\s+\[( |todo|pending|in_progress)\]\s+(.+)$` (case-insensitive). Deduped, sliced to 10.
   - `recentMessages = trimMessages(messages, 10)`. `sessionNotes = {compactSummary}`. No tool data, no files.
   - With no brain dir, a fixed compact-summary string is used (`antigravity.ts:1237-1240`).

Live step mapping (`extractFromSteps`, `antigravity.ts:1519-1562`; `stepDataForType`, `antigravity.ts:1500-1513`):
- `CORTEX_STEP_TYPE_USER_INPUT` or `ASK_USER_QUESTION`: user message from `userInput` (or `askUserQuestion` if `userInput` empty). Text = `userResponse|question|text|content|prompt`, else items' `text|content|prompt` joined `\n` (`antigravity.ts:1491-1498`).
- `CORTEX_STEP_TYPE_PLANNER_RESPONSE` (`extractPlannerMessage`, `antigravity.ts:1451-1489`): from `plannerResponse`.
  - `thinking|thought|reasoning` goes to `sessionNotes.reasoning` (max 10, truncated to 500).
  - Content = `modifiedResponse|response|textContent|content|text`.
  - Tool calls from `plannerResponse.toolCalls[]`: `name|toolName` (required), `id|callId`, args from `argumentsJson|arguments|args` (`parseToolArguments`: record, or JSON-parsed record, or `{value: raw}`).
  - No content and no tool calls gives no message; content fallback `[tool calls: a, b]`.
  - Pending tasks: markdown checkbox pattern on the content, sliced to 10.
- `CORTEX_STEP_TYPE_RUN_COMMAND` (`runCommand` record): `run_command` category, `shellSummary`; command from `command|commandLine|cmd`; `stdoutTail = output.slice(-500)` (the last 500 characters, unlike cline's head-based cap). No file, no isWrite.
- `CORTEX_STEP_TYPE_VIEW_FILE` (`viewFile` record): `view_file` category, `fileSummary("read", path)`; data `{category:"read", filePath}`. Not tracked as modified.
- Everything else, including `COMMAND_STATUS` (its name becomes `command_status`) and `TOOL_EXECUTION`, goes to `summarizeToolStep` generic path (`antigravity.ts:1416-1438`):
  - `toolName` = `toolName|name|displayName`, else step type minus `CORTEX_STEP_TYPE_` lowercased.
  - input = `input|args|arguments`; result = `output|result|error`.
  - `filePath` = `extractFilePath` (`filePath|file_path|path|absolutePath|workspacePath`, recursing into nested records; `antigravity.ts:1362-1374`).
  - `patch` = `patch|diff|textDiff`.
  - If a path exists and the name matches `/write|edit|patch|replace|create/iu`: category `edit` if patch else `write`; `fileSummary` with `countDiffStats(patch)`; data adds `diff: patch.slice(0,2000)` and `diffStats`; `filePath`, `isWrite:true`, `isError` = `error` is a non-empty string.
  - Else `mcpSummary(toolName, params[100], result[100])`; data `{category:"mcp", toolName, params, result}`.
- Step timestamp (`parseStepTimestamp`, `antigravity.ts:1441-1449`): `createdTime|timestamp|startTime` on the step, then on `metadata`, then `createdAt|timeCreated` as epoch (seconds if < 1e10), else session `updatedAt`.
- Trajectory tail (`getTailMessagesFromTrajectory`, `antigravity.ts:1300-1335`): last `generatorMetadata[i].chatModel.messagePrompts` array. Find the last user step message longer than 20 chars; needle = its first 50 characters; find the last prompt whose role is user and includes the needle; append prompts after it. Role from `source|role`: `CHAT_MESSAGE_SOURCE_USER` or `user` gives user; `CHAT_MESSAGE_SOURCE_SYSTEM` or `system` gives system; else assistant. Prompt text from `prompt|content|text`.
- Live result: `recentMessages = trimMessages(messages, 10)`. Pending tasks sliced to 10. `filesModified` from the collector. No token usage (no `tokenUsage` reference in `antigravity.ts`).

### 5. Quirks and edge cases

- `.pb` transcripts are encrypted; only the live language server can read them. Offline output is artifacts only.
- Process discovery (`getProcessRecords`, `antigravity.ts:873-907`): `ps -axo pid=,command=` on POSIX, 2000 ms timeout, 10 MB buffer; win32 uses PowerShell `Get-CimInstance Win32_Process | Select-Object -ExpandProperty CommandLine` (no pid).
- Candidate predicate (`isAntigravityLanguageServer`, `antigravity.ts:836-838`): command includes `language_server_` and `--app_data_dir antigravity` (substring, so `antigravity-foo` also matches).
- Port (`antigravity.ts:821-850`): `lsof -i TCP -P -n -a -p <pid>` (2000 ms, 2 MB), listening ports from `(127.0.0.1|localhost|*):<port> (LISTEN)`, sorted ascending. Port choice: `--server_port` if listening, else first listening port, else fallback flags `--server_port`, `--api_server_port`, `--extension_server_port`. CSRF from `--csrf_token <token>`. Port and token both required.
- RPC: `rejectUnauthorized: false` (self-signed local server), timeout 1500 ms (`RPC_TIMEOUT_MS`), response cap 32 MiB; over the cap the call resolves null. Any error resolves null, so RPC never throws.
- `findRpcConnection` runs `lsof` only for candidates, to avoid one call per process (`antigravity.ts:936-940`).
- Protobuf decoding is best effort: a bad varint or unknown wire type stops that message, not the process. `iterUtf8StringsInProto` treats any length-delimited field as possible text if it decodes as strict UTF-8 (`fatal: true`), so cwd and title extraction can pick up non-text.
- Timestamp heuristics: protobuf timestamps must be in 2000-01-01..2100-01-01 range; `dateFromEpoch` uses seconds under 1e10; `parseTimestamp` uses `new Date(string)`.
- `validDate` and `parseTimestamp` silently fall back. Invalid dates become undefined.
- Windows `file://` paths: `decodeFileUri` strips the leading `/` before a drive letter only on win32 (`antigravity.ts:246-256`). Antigravity `normalizeCwd` does not convert backslashes (cline does).
- `readLegacyMessages` returns untruncated content; the handoff markdown does its own truncation.
- Offline path has no tool summaries and no reasoning.

### 6. External dependencies

- `node:sqlite` `DatabaseSync` readOnly for `state.vscdb` (`antigravity.ts:405-417`, via `createRequire`, line 407).
- `node:child_process` `execFile` (`runExecFile`, `antigravity.ts:852-871`) for `ps`, `powershell`, `lsof`; `spawn` with `detached: true`, `stdio: 'ignore'` and `unref()` for launching the IDE (`antigravity.ts:1652-1675`).
- `node:https` `request` to `127.0.0.1` with `rejectUnauthorized: false` for RPC (`antigravity.ts:953-1005`).
- `TextDecoder('utf-8', {fatal: true})` for protobuf strings (`antigravity.ts:447-453`).
- `Buffer` base64 for state values (`antigravity.ts:438-445`).
- `node:fs` `existsSync` (state DB), `createReadStream` plus `node:readline` for legacy JSONL, `fsp` for stat/readdir/readFile.
- `URL` and `decodeURIComponent` for `file://` URIs (`antigravity.ts:246-256`).
- `process.stdout.isTTY` gate for auto-launch.
- No `zlib` or `crypto` use.

---

## Ports to note

- Cline, roo and kilo JSON paths share one code path; port once, parameterized by source and extension id.
- Kilo's DB path is a separate code path with its own discovery (lightweight) and context (full) functions. Tool data is text-only there.
- Antigravity's offline path is a degraded fallback that must not be confused with live extraction.
- Timestamp units differ by parser. Keep Cline raw ms, Kilo's seconds heuristic, and Antigravity's protobuf and seconds rules separate.
