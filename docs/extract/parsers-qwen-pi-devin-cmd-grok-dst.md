## 1. qwen-code (`/home/coder/cli-continues/src/parsers/qwen-code.ts`)

#### 1. Storage
- Runtime base, first match wins (`qwen-code.ts:89-99`):
  1. `QWEN_RUNTIME_DIR`. `~` and `~/` expand, relative paths resolve (`resolveConfiguredDir`, `:80-87`).
  2. `QWEN_HOME`. If its basename is `.qwen` it is used as-is, otherwise `.qwen` is joined (`:93-96`).
  3. `~/.qwen` (`:98`).
- Projects dir is `<base>/projects` (`:101-103`).
- Walk is one level only: `projects/<dir>/chats/*.jsonl`. `listSubdirectories` (`:437`), then `readdirSync` on `chats`, keeping `isFile() && name.endsWith('.jsonl')` (`:443-445`). No filter for checkpoint files.

#### 2. File format
- JSONL with one `ChatRecord` per line. The reader is tolerant: `splitJsonObjects` (`:198-263`) recovers top-level `{...}` objects from a line, tracking string and escape state. Garbage and truncated objects are skipped and scanning resumes after the failed brace.
- Line cap: `MAX_QWEN_JSONL_RECORD_CHARS = 16 * 1024 * 1024` (`:38`). Oversized lines are skipped by `scanJsonlLines`.
- Zod validation via `QwenChatRecordSchema` (`types/schemas.ts:688-707`):
  - Required: `uuid` (string), `parentUuid` (string or null, key must exist), `sessionId`, `timestamp`, `type` (enum `user|assistant|tool_result|system`), `cwd`.
  - Optional: `subtype`, `version`, `gitBranch`, `message` (QwenContent), `usageMetadata`, `model`, `toolCallResult`, `systemPayload`.
  - Passthrough, so `isSidechain` survives.
- `QwenPartSchema` (`schemas.ts:614-641`): `text`, `thought` (bool), `functionCall{name, args}`, `functionResponse{name, response{output, status}}`, with passthrough.
- `QwenToolCallResultSchema` (`:670-676`): `displayName`, `status`, `resultDisplay` (string, file diff, or record).
- `QwenUsageMetadataSchema` (`:678-686`): `promptTokenCount`, `candidatesTokenCount`, `totalTokenCount`, `cachedContentTokenCount`, `thoughtsTokenCount`.
- `QwenFileDiffSchema` (`:652-666`): `fileName`, `fileDiff`, `originalContent` (string or null), `diffStat{model_added_lines, model_removed_lines}`, `type`.
- Call ids (`getCallId`, `:157-164`) are read from `id`, `callId`, `call_id`, or `toolCallId`.
- Record types used: `user`, `assistant`, `tool_result` (with `toolCallResult`), `system` (with `subtype === 'custom_title'` and `systemPayload.customTitle`, `:301-304`).

#### 3. Session discovery
- `parseQwenCodeSessions()` takes no options (`:1005`). No `lightweight`, `limit` or `cwd` support. Every file is fully scanned.
- `extractSessionMeta` (`:458-532`) reads all lines. For each valid record:
  - `sessionId`, `cwd`, `gitBranch`, and `model` take the first non-empty value (`:498-501`).
  - `firstTimestamp` is the first, `lastTimestamp` the last (`:503-504`).
  - `firstUserMessage` is `extractContentText` of the first `type === 'user'` record (`:506-508`).
  - `customTitle` is the last custom_title (`:510-511`).
  - `lineCount = lastLineIndex + 1`, counting blank lines (`:482`).
- Returns null if no `sessionId` (`:518`).
- Session fields (`:1016-1029`):
  - `id` = record `sessionId`, not the filename.
  - `summary` = `cleanSummary(customTitle ?? firstUserMessage) || undefined` (50-char limit).
  - `cwd` = first record cwd, or `''`.
  - `repo` = `extractRepoFromCwd(cwd)`.
  - `branch` = gitBranch.
  - `lines` = lineCount. `bytes` = `stat.size`.
  - `createdAt` = first timestamp or mtime. `updatedAt` = last timestamp or mtime (`parseTimestamp`, `:140-144`).
  - `originalPath` = file path. `model`.
- Discovery drops sessions with an empty summary (`:1036`) and sorts by `updatedAt` descending (`:1037`).

#### 4. Context extraction
- All records are read with `readJsonlRecords` (`:291-299`).
- Tool data is computed from raw records, not the aggregated main path (`extractToolData`, `:713`).
  - Only `assistant` `functionCall` parts are considered. Unknown names return `mcp`. `SKIP_TOOLS` names return undefined and are skipped (`:730-731`).
  - write/edit calls are skipped when a non-error file diff is confirmed for the same call (`hasConfirmedDiffForCall`, `:697-711`, `:735-740`).
  - Result matching: inline `functionResponse` by callId, else by name if the name is unique in that record. External `tool_result` records are matched by `parentUuid` and name, or by callId (`:649-690`).
  - `output` is `response.output`, else `stringifyValue(response.result)`, else `response.content` (`:306-313`).
  - `status` not in `ok|success|completed` (case-insensitive) is an error (`:170-172`).
- Tool category mapping and summary text (`:750-847`):
  - `shell`: `command` or `cmd`. `shellSummary(cmd, resultStr)`. `stdoutTail = resultStr.slice(-500)`.
  - `write`: `fileSummary('write', fp)`, isWrite. `read`: `fileSummary('read', fp)`. `edit`: `fileSummary('edit', fp)`, isWrite.
  - `grep`: `grep "<pattern truncated 40>"`, pattern from `pattern` or `query`.
  - `glob`: `glob <pattern truncated 50>`, pattern or `fp`.
  - `search`: `search "<query truncated 50>"`.
  - `fetch`: `fetch <url truncated 60>`, `resultPreview = resultStr.slice(0,100)`.
  - `task`: `task "<description truncated 60>"` plus ` (<subagent_type>)` if present.
  - `ask`: `ask: "<question truncated 80>"` from `question` or `prompt`.
  - default (mcp): `mcpSummary(name, JSON.stringify(args).slice(0,100), resultStr)`, `result = resultStr.slice(0,100)`.
- File-diff path (`:852-866`, `addFileDiffSummary` `:592-631`): fires on `tool_result` whose `resultDisplay` is a file diff.
  - `displayName` = `toolCallResult.displayName`, else parent call name, else response name.
  - Operation is `write` if `originalContent === null` or `type` is `create|new|new_file`, or category is write. Otherwise `edit`.
  - Diff stat from `diffStat.model_*_lines`, else counted from `fileDiff` lines (`+`/`-`, excluding `+++`/`---`).
- Session notes (`extractSessionNotes`, `:874-908`), over raw records:
  - `model`: first assistant record model.
  - `reasoning`: up to 5 thought texts with length > 10, truncated to 200. The loop stops once 5 are collected.
  - `tokenUsage.input` += `promptTokenCount`, `output` += `candidatesTokenCount`.
  - `cacheTokens = {creation: 0, read: Σ cachedContentTokenCount}`. No cache-write field.
  - `thinkingTokens` = Σ `thoughtsTokenCount`.
- Main path (`:973-1003`):
  - `aggregateRecordsByUuid` (`:932-945`) merges duplicate-uuid records. Parts are concatenated, `usageMetadata` is last-wins, `toolCallResult` is first-wins, `timestamp` is the string max.
  - Start at the last non-sidechain record (`getLastMainRecordUuid`, `:947-952`), then walk `parentUuid`.
  - If a parent is missing or a cycle appears, the full aggregated list in append order is used.
- Messages (`:1052-1081`):
  - From the main path, keep `user` and `assistant`. Iterate `slice(-recentMessages * 2)` (`:1055`), i.e. 20 for the standard preset.
  - `pendingTasks` (up to 5): thought parts of assistant records whose lowercased text contains `todo`, `next`, `remaining`, `need to`, or `next step`. Truncated to 200 (`:1057-1071`).
  - Text = non-thought text parts joined with `\n` (`extractTextFromParts`, `:410-416`). Empty text is skipped. Role is `user` or `assistant`, timestamp `new Date(record.timestamp)`.
  - `trimmed = slice(-recentMessages)` (`:1083`). No `isSystemContent` filter and no balanced-tail rule.
- `session.model` is replaced by `sessionNotes.model` when present (`:1096`). No `timeline` is returned.

#### 5. Quirks and edge cases
- Any record failing zod validation is silently skipped (debug log only, `:146-151`). Its `sessionId` or `cwd` cannot be learned from it.
- The same `sessionId` in two files yields two sessions. There is no dedupe.
- Failed file diffs are still recorded as modified files. `addFileDiffSummary` passes `isError` but still sets `isWrite: true` (`:614-616`, `:628-630`).
- `firstUserMessage` (discovery) and recent messages are not filtered with `isSystemContent`. A `<system-reminder>` user record can become the session summary.
- `parseTimestamp` falls back to mtime in discovery. The extract path uses `new Date(record.timestamp)` unchecked, so an invalid date is possible.
- `lineCount` counts blank physical lines.
- Broken-chain fallback includes abandoned branches (documented at `:961-969`).
- Pending-task scanning covers only the last `2 * recentMessages` records.

#### 6. External dependencies
- Node built-ins: `node:fs` (`readdirSync`, `existsSync`, `promises.stat`) and `node:path`. No sqlite, zlib or child_process.
- Project helpers: `scanJsonlLines` (`utils/jsonl.ts`), `listSubdirectories` (`utils/fs-helpers.ts:67`), `classifyToolName` (`types/tool-names.ts:159`), `SummaryCollector`, `truncate`, `fileSummary`, `shellSummary`, `mcpSummary` (`utils/tool-summarizer.ts`), `cleanSummary` and `extractRepoFromCwd` (`utils/parser-helpers.ts:9`, `:17`).

---

## 2. pi and omp (`/home/coder/cli-continues/src/parsers/pi-family.ts`)

One factory, `createPiFamilyParser`, serves both sources (`:146`). Only the storage root differs.

#### 1. Storage
- `pi` (`:76-82`):
  1. `PI_CODING_AGENT_SESSION_DIR`, used verbatim (`:78`).
  2. `$PI_CODING_AGENT_DIR/sessions` (`:79`).
  3. Default `~/.pi/agent/sessions` (`:331`).
- `omp`: `~/.omp/agent/sessions` only. No env override (`:81`, `:331`).
- Walk: `findFiles(maxDepth: 1)`, match `.jsonl` (`:84-88`). This includes files in the root and in each immediate subdirectory.

#### 2. File format
- JSONL, read with `readJsonlFile` (invalid lines skipped, `jsonl.ts:134`). No zod.
- Entry types (`PiEntry`, `:56-69`):
  - `session`: `id`, `cwd`, `version`, `timestamp`.
  - `session_info`: `name`.
  - `model_change`: `modelId`, `model`, `provider`.
  - `compaction`: `summary`.
  - `message`: `id`, `parentId` (string or null), `timestamp`, `message`.
- `PiMessage` (`:41-54`): `role` (`user`, `assistant`, `toolResult`), `content` (string or blocks), `model`, `usage{input, output, cacheRead, cacheWrite}`, `toolCallId`, `toolName`, `isError`.
- Content blocks (`:32-39`): `text` (`text`), `thinking` (`thinking`), `toolCall` (`id`, `name`, `arguments`).

#### 3. Session discovery
- Lightweight: `scanJsonlHead(file, 100, ...)` (`:137-141`). Stops once both header and first user message are seen.
- Full: `scanJsonlFile` (`:142`).
- Visitor (`scanMetadata`, `:101-144`):
  - `header` = first `type === 'session'` with `id` and `cwd` (`:121`).
  - `firstTimestamp` = first entry timestamp of any type. `lastTimestamp` = last (`:122-125`).
  - `sessionName` = last `session_info.name` (`:126`).
  - `model`: `model_change` gives `modelId || model`. Each `message.model` overrides it (`:127-129`).
  - `firstUserMessage` = `textFromContent` of the first `message` with role `user` (`:130-132`). `textFromContent` (`:91-99`) keeps `text` blocks only, joined with `\n`, trimmed.
- Discovery (`:150-199`):
  - Missing header returns null (`:159`). `options.cwd` compares `path.resolve` before stat (`:160`).
  - `id` = `header.id`. `cwd` = `header.cwd` (raw, not decoded). `repo` = `extractRepoFromCwd`.
  - `summary` = `sessionName || cleanSummary(firstUserMessage) || undefined` (`:175`). `sessionName` is not truncated.
  - `lines`: lightweight with size > 8192 bytes gives `lines: 0`. Otherwise `getFileStats` (`:166-169`).
  - `bytes` = `stat.size`. `createdAt` = `firstTimestamp` or `stat.birthtime` (`:178`).
  - `updatedAt`: lightweight uses `stat.mtime`. Full uses `lastTimestamp` or mtime (`:181-185`).
  - `model` = metadata model. `originalPath` = file.
  - Filter keeps `lines === 0 || lines > 1` (`:198`). Sort by `updatedAt` descending (`:199`). Concurrency 16 (`:153`). No `limit`.

#### 4. Context extraction
- `readJsonlFile` reads all entries (`:204`). Then `activeBranch` (`:256-270`):
  - Tree entries are non-`session` entries with an `id`.
  - If no tree entry has a `parentId` key (`!== undefined`), all tree entries are returned in file order.
  - Otherwise walk `parentId` from the last tree entry in the file (the file tip, not a leaf search) back to root, with a cycle guard, then reverse.
- `toAnthropicMessages` (`:272-299`):
  - `role === 'toolResult'` becomes a user `tool_result` with `tool_use_id = toolCallId`, `content = textFromContent`, `is_error = isError`.
  - Otherwise `toolCall` blocks become `tool_use {id, name, input: arguments}`. Other blocks pass through unchanged. String content passes through. Missing role defaults to `user`.
- Tool data: `extractAnthropicToolData(messages, resolvedConfig)` (`:207`, `utils/tool-extraction.ts:91`). Category mapping (summarised):
  - Shell set (`bash`, `terminal`, `run_terminal_command`, and so on) gives category shell, command from `command` or `cmd`, summary name `Bash`.
  - Read set (`Read`, `read_file`) uses `file_path` or `path`. Write and edit sets are classified by name. Grep, glob, fetch, search, task and ask sets follow the same pattern.
  - Names containing `mcp__`, `___` or `-` take the MCP or thinking-tool branch.
  - `SKIP_TOOLS` is skipped. Results match by `tool_use_id`.
- Notes (`extractNotes`, `:301-326`):
  - `rawAccess = {kind:'file', path}`.
  - `model_change` sets model. `compaction.summary` gives `compactSummary = truncate(summary, 500)`.
  - `message.model` overrides model. Usage sums are kept per entry.
  - `tokenUsage = {input, output}` if either is non-zero. `cacheTokens = {read: cacheRead, creation: cacheWrite}` if either is non-zero.
  - `reasoning = extractThinkingHighlights(toAnthropicMessages(entries))`. This uses the standard preset default. Schema default `maxHighlights` is 5 (`config/verbosity.ts:82`).
- Recent messages (`:213-229`):
  - `type === 'message'` with role `user` or `assistant`. Text is `text` blocks only, so thinking and tool calls are dropped.
  - Skip empty text and `isSystemContent`.
  - Keep `timestamp`, `sourceId = entry.id`, `sourceParentId = parentId`.
  - `trimmed = slice(-recentMessages)` (standard preset 10, `config/verbosity.ts:231`). No balanced tail.
  - `timeline` holds every kept message with `sequence`.
- `pendingTasks = []` (`:245`). Markdown via `generateHandoffMarkdown(..., 'inline', timeline)` (`:230-240`).
- `session.model` = `notes.model` when present (`:242`).

#### 5. Quirks and edge cases
- `pi` and `omp` share all logic. Only the root differs.
- Summary uses an untruncated `sessionName` but a 50-char `firstUserMessage`.
- Lightweight `updatedAt` is file mtime, full is last entry timestamp. Ordering therefore differs by mode.
- Lightweight large files report `lines: 0`, which passes the filter. Full mode drops single-line files.
- In the flat path (no `parentId` key anywhere), non-message entries are kept, but tool and message extraction only sees `message` entries.
- `toAnthropicMessages` runs twice (extract and notes). This is not a semantic issue.
- `pendingTasks` is always empty.

#### 6. External dependencies
- `node:fs` and `node:path`. No sqlite, zlib or child_process.
- `scanJsonlHead`, `scanJsonlFile`, `readJsonlFile`, `getFileStats` (`utils/jsonl.ts`). `findFiles`, `mapConcurrent` (`utils/fs-helpers.ts`). `extractAnthropicToolData`, `extractThinkingHighlights` (`utils/tool-extraction.ts`). `truncate` (`utils/tool-summarizer.ts:14`). `isSystemContent` (`utils/content.ts:26`).

---

## 3. devin (`/home/coder/cli-continues/src/parsers/devin.ts`)

#### 1. Storage
- `DEVIN_CLI_HOME` set (non-empty): only `${DEVIN_CLI_HOME}/sessions.db` (`:96-99`). No existence check there. Open failure is silent.
- Otherwise base = `(XDG_DATA_HOME || ~/.local/share)/devin`. Candidates are `cli/sessions.db` then `cli-next/sessions.db`, filtered by `existsSync` (`:100-102`, constant `:63`).
- No directory walk. Both channels are queried and results are merged and sorted (`:290-300`).

#### 2. File format
- SQLite via `node:sqlite` `DatabaseSync(path, {readOnly: true})` (`:83`, `:109`). Loaded through `createRequire(import.meta.url)` (`:58`).
- Tables and columns:
  - `sessions`: `id`, `working_directory`, `model`, `created_at`, `last_activity_at`, `title`, `main_chain_id`, `hidden`.
  - `message_nodes`: `row_id`, `session_id`, `node_id`, `parent_node_id`, `chat_message` (JSON text), `created_at`.
- Queries, exact:
  - Session list (`:172-183`): `SELECT s.id AS id, s.working_directory AS working_directory, s.model AS model, s.created_at AS created_at, s.last_activity_at AS last_activity_at, s.title AS title, COUNT(m.row_id) AS message_count FROM sessions s LEFT JOIN message_nodes m ON m.session_id = s.id WHERE COALESCE(s.hidden, 0) = 0 GROUP BY s.id ORDER BY s.last_activity_at DESC`.
  - Main chain (`:541`): `SELECT main_chain_id FROM sessions WHERE id = ?`.
  - First user prompts (`:216-219`): `SELECT chat_message FROM message_nodes WHERE session_id = ? ORDER BY node_id LIMIT 25`.
  - Tip fallback (`:313`): `SELECT MAX(node_id) AS tip FROM message_nodes WHERE session_id = ?`.
  - Node walk (`:323-325`): `SELECT node_id, parent_node_id, chat_message, created_at FROM message_nodes WHERE session_id = ? AND node_id = ?`.
- Zod row schemas (`types/schemas.ts:733-753`):
  - `DevinSessionRowSchema`: `id` (string, required). `working_directory`, `model`, `title` (string, optional). `created_at`, `last_activity_at`, `main_chain_id`, `hidden` (number, optional). Passthrough.
  - `DevinMessageNodeRowSchema`: `node_id` (number, required). `parent_node_id` (number or null, optional). `chat_message` (string or null, optional). `created_at` (number or null, optional).
- `DevinChatMessageSchema` (`:723-731`): `message_id` (optional), `role` (enum `user|assistant|tool|system`, required), `content` (string, optional), `tool_calls` (array of `{id?, name (required), arguments? (record), index?, kind?}`), `metadata`.
- Timestamps (`normalizeTimestamp`, `:125-130`): seconds, or milliseconds if the value is at least 10^10. Values `<= 0` become undefined.

#### 3. Session discovery
- Session list query (above), then per row (`:248-282`):
  - Skip if `message_count <= 0` (`:253`).
  - Generic title (`isGenericDevinTitle`, `:241-246`): trimmed and lowercased in `{'', 'new session', 'untitled', 'untitled session'}`, or matches `/^functions\.\w+:/i`.
  - If generic, `firstUserMessage` is used. It is the first `user` node whose text is non-empty, not `isSystemContent`, does not start with `<` or `/`, and does not contain `Session Handoff` (`:235-237`).
  - `summary = cleanSummary(generic ? firstUser : (title || firstUser))`. Empty summary skips the session (`:257-258`).
  - `cwd = working_directory ?? ''`. Filter applies only if cwd is non-empty (`:260-261`).
  - `createdAt = created ?? epoch 0`. `updatedAt = last_activity ?? createdAt` (`:263-264`).
  - `id = sessions.id`. `lines = message_count` (all `message_nodes` rows, including tool results). `bytes = 0`. `originalPath = dbPath`. `model` if non-empty. No branch or gitSha.
- `lightweight` is ignored. `limit` is applied after sorting by `updatedAt` descending (`:300-301`).

#### 4. Context extraction
- If `originalPath` is missing or absent on disk, returns empty context with a warning (`:528-531`, `:502-521`).
- Tip = `main_chain_id` from the query above. Fallback is `MAX(node_id)` for the session (`:308-321`). The walk follows `parent_node_id` to root, capped at `MAX_CHAIN_DEPTH = 20000` (`:65`), stopping on schema failure or cycle. Chain is reversed to chronological order (`:328-349`).
- `buildConversation` (`:358-423`), per node:
  - `chat_message` parse failure skips the node. `system` is skipped.
  - `user`: trimmed text, skip empty or `isSystemContent`. Push message, reset pending calls.
  - `tool`: trimmed text, if non-empty, attach to the first pending call in FIFO order (`pendingCalls.shift()`), with `result = truncate(text, 500)` (`:366-369`). No message emitted.
  - `assistant`: `tool_calls` mapped to `{name, id?, arguments?}`. If any, push a message (content may be empty), set `pendingCalls` (replacing any previous list), and record summaries. Otherwise push if text is non-empty.
- Tool summaries (`recordToolSummaries`, `:425-500`). `classifyDevinToolName` (`:144-155`) maps `exec` to shell, `find_file_by_name` to glob, `run_subagent` to task, and otherwise calls `classifyToolName`:
  - `shell`: `command` or `cmd`, `shellSummary`, `data.command`.
  - `read`: `file_path` or `path`, else `(unknown file)`. `fileSummary('read')`.
  - `write`: same path, `fileSummary('write', p, undefined, true)`, `isWrite`, `data.isNewFile = true`.
  - `edit`: same path, `fileSummary('edit')`, `isWrite`.
  - `grep`: `pattern` or `query`. `glob`: `pattern` or `glob`. `search`: `query` or `search`. `fetch`: `url`.
  - `task`: `task`, `description`, or `prompt`, via `subagentSummary`.
  - `default` (covers `ask` and `mcp`): `mcpSummary(name, truncate(JSON.stringify(args), 80))`.
  - Tool results never reach `SummaryCollector`, only the per-message `toolCall.result`.
- Recent messages (`:556-561`): `tail = slice(-N)`. If no user in the tail and total messages exceed N, the result is `[lastUser, ...tail]`, so up to N+1 messages. This is not `trimMessages`.
- `sessionNotes = {model: session.model, rawAccess: {kind:'sqlite', path}}`. No tokens, no reasoning. `session` is returned unchanged. `pendingTasks = []`. Markdown inline with timeline.

#### 5. Quirks and edge cases
- Zod `.optional()` rejects SQL NULL. A session row with NULL `title`, `working_directory`, `model`, `created_at` or `last_activity_at` fails `DevinSessionRowSchema` and is silently skipped (`:193-194`). Inferred, not run.
- A node with `content: null` fails `DevinChatMessageSchema`, so its `tool_calls` are dropped too.
- Tool results pair FIFO by order, not by id. Unpaired calls keep no result.
- `lines` counts DB rows, not messages.
- Sessions with empty `working_directory` pass any cwd filter.
- `DEVIN_CLI_HOME` bypasses both channels. The XDG override uses `||`, so an empty value is ignored.
- Without `main_chain_id`, `MAX(node_id)` can land on an abandoned branch.
- Seconds-versus-milliseconds is a heuristic at 10^10.

#### 6. External dependencies
- `node:sqlite` (`DatabaseSync`, read-only), loaded through `createRequire`. If unavailable, `getDatabaseSyncConstructor` returns undefined and no sessions are listed, with only a debug log (`:81-89`).
- `node:fs` (`existsSync`) and `node:path`. Zod schemas from `types/schemas.ts`. `classifyToolName` from `types/tool-names.ts`.

---

## 4. commandcode, tool name `cmd` (`/home/coder/cli-continues/src/parsers/commandcode.ts`)

#### 1. Storage
- Root: `COMMANDCODE_HOME` read at call time (`:72`), else module constant `~/.commandcode` computed at import (`:67`). Then `/projects`.
- Walk: `findFiles(maxDepth: 1)`, match `.jsonl` and not `.checkpoints.jsonl` (`:75-80`). Effective layout is `projects/<slug>/*.jsonl`.
- Sidecar: same stem with `.meta.json` (`:102-110`).

#### 2. File format
- JSONL, read with `readJsonlFile` (`:211`). No zod. Records are untyped (`CommandCodeRecord`, `:49-65`).
- Record fields: `type` (`session`, `message`, `session_info`, `model_change`, `compaction`), `id`, `sessionId`, `parentId`, `timestamp`, `cwd`, `role`, `content`, `message{role, content, model, usage{input, output, cacheRead, cacheWrite}, toolCallId, isError}`, `model`, `modelId`, `summary`, `name`, `gitBranch`.
- Block types (`:27-38`): `text`, `thinking`, `tool-call` (`toolCallId`, `toolName`, `input`), `tool-result` (`toolCallId`, `output`), `reasoning` (`text`), `toolCall` (`id`, `name`, `arguments`).
- `recordMessage` (`:82-86`): `type === 'message'` gives `record.message`. Otherwise a top-level `role` gives `{role, content}`.
- Sidecar `model` string (`readSidecarModel`, `:102-110`).

#### 3. Session discovery
- Lightweight: head 100 lines, stop when `firstUserMessage && id` (`:154-158`). Full: `scanJsonlFile`.
- Visitor (`scanMetadata`, `:134-152`):
  - `type === 'session'`: `id ||=` `record.id`, `cwd ||=` `record.cwd`.
  - `id ||= record.sessionId` (any record).
  - First and last `timestamp`.
  - `session_info.name` gives `sessionName` (last wins).
  - `model_change` gives `modelId || model`. `message.model` overrides.
  - `branch = gitBranch` unless empty or `-` (last non-sentinel wins, `:147`).
  - First user message via `textFromContent` (text blocks, `\n`-joined, trimmed).
- Discovery (`:163-204`):
  - `id = metadata.id || basename(file, '.jsonl')`.
  - `cwd = header cwd || cwdFromSlug(basename(parentDir))` (`:98-99`, `:169`). `cwdFromSlug` is in `utils/slug.ts`.
  - `options.cwd` compares `path.resolve` before stat.
  - `summary = sessionName || cleanSummary(firstUserMessage) || undefined`.
  - `branch` set. `model` from sidecar then records.
  - `lines`, `bytes`, `createdAt`, `updatedAt` follow the pi rules (8192-byte lightweight cutoff, mtime in lightweight, birthtime fallback). Filter `lines === 0 || lines > 1`. Sort descending. No `limit`.

#### 4. Context extraction
- `activeBranch` (`:260-273`): tree is non-`session` records with `id`. If no tree record has `parentId !== undefined`, the result is `records.filter(r => r.role)` (`:262`). Only records with a top-level `role` survive. Otherwise walk from the last tree record back to root.
- `toAnthropicMessages` (`:288-345`):
  - Top-level `role === 'tool'`: user `tool_result` per `tool-result` block, `tool_use_id = toolCallId`, `content = stringifyToolOutput(output)`.
  - `stringifyToolOutput` (`:275-286`): string as-is. `{value: string}` gives `value`. Otherwise `JSON.stringify`, `undefined` gives `''`.
  - `message.role === 'toolResult'`: `tool_result` with `is_error`.
  - Assistant and user content: `tool-call` becomes `tool_use {id: toolCallId, name: toolName, input}`. `toolCall` becomes `tool_use {id, name, input: arguments}`. `reasoning` becomes `thinking {thinking: text}`. Others pass through.
- Tool data: `extractAnthropicToolData` (same as pi).
- Notes (`extractNotes`, `:347-369`): `model` starts from `session.model`, then `model_change`, then each `message.model || notes.model`. `compactSummary = truncate(summary, 500)`. Usage sums. `tokenUsage`, `cacheTokens {read, creation}`. `reasoning` via `extractThinkingHighlights`.
- Recent messages (`:220-236`): `recordMessage` with role `user` or `assistant`. Text is `text` blocks only, so reasoning and tool blocks are dropped. Skip empty or `isSystemContent`. Keep `sourceId = record.id`, `sourceParentId = parentId`. `trimmed = slice(-recentMessages)`. No balanced tail.
- `session.model` = `notes.model` when present. `pendingTasks = []`. Markdown inline with timeline.

#### 5. Quirks and edge cases
- Flat-path asymmetry: when no record has `parentId`, only records with top-level `role` are kept (`:262`). Records shaped only as `{type:'message', message:{...}}` with no `parentId` produce an empty conversation. Conditional on the on-disk shape, not verified against a real file.
- Session id falls back to the filename stem when no record carries `id` or `sessionId`.
- `COMMANDCODE_HOME` is read in two ways: module constant at import, env at call time.
- `cwdFromSlug` depends on live filesystem `existsSync` checks, so cwd can vary by machine.
- Reasoning blocks become `thinking` for analysis but never appear in recent messages.

#### 6. External dependencies
- `node:fs` and `node:path`. No sqlite or zlib.
- `cwdFromSlug` (`utils/slug.ts`), `scanJsonlHead`, `scanJsonlFile`, `readJsonlFile`, `getFileStats` (`utils/jsonl.ts`), `extractAnthropicToolData`, `extractThinkingHighlights` (`utils/tool-extraction.ts`), `truncate` (`utils/tool-summarizer.ts`), `isSystemContent`.

---

## 5. grok (`/home/coder/cli-continues/src/parsers/grok.ts`)

#### 1. Storage
- Root: `GROK_HOME` (trimmed, `path.resolve`, `:87-88`) else `~/.grok`. Then `/sessions` (`:91-92`).
- Walk: `findFiles(maxDepth: 3)`, match `name === 'summary.json'` (`:275-279`). Layout is `sessions/<group>/<id>/summary.json`. Depth 3 also reaches one level deeper.
- Group dir may hold `.cwd` (`readCwdFile`, `:99-106`), used for slug+hash groups over 255 bytes (header `:5-6`).

#### 2. File format
- `summary.json` is a single JSON object (`GrokSummary`, `:54-68`): `info{id, cwd}`, `session_summary`, `generated_title`, `created_at`, `updated_at`, `last_active_at`, `num_messages`, `num_chat_messages`, `current_model_id`, `git_root_dir`, `git_remotes[]`, `head_commit`, `head_branch`.
- `chat_history.jsonl` records (`GrokChatRecord`, `:76-84`): `type` (`system`, `reasoning`, `tool_result`, `user`, `assistant`), `content` (string or blocks), `tool_calls[]{id, name, arguments}`, `tool_call_id`, `synthetic_reason`, `model_id`, `summary[{type, text}]`.
- No zod. `readJsonlFile` skips invalid lines.

#### 3. Session discovery
- Per `summary.json` (`:293-348`):
  - `cwd = info.cwd || decodeGroupCwd(groupDir, basename(groupDir))` (`:302`). `decodeGroupCwd` (`:108-116`) uses the `.cwd` file, else `decodeURIComponent(groupName)`, else the raw name.
  - Filter when `cwd` is non-empty.
  - `id = info.id || basename(sessionDir)`.
  - Stat uses `chat_history.jsonl` if present, else `summary.json` (`:306-312`). Missing stat returns null.
  - `lines`: lightweight with size > 8192 gives `num_chat_messages ?? 0`. Otherwise `getFileStats` if history exists, else `num_chat_messages ?? 0` (`:315-320`).
  - `lines` final = `stats.lines || num_chat_messages || 0` (`:337`). No 0-or-1 filter.
  - `createdAt = parseDate(created_at) ?? stat.birthtime`.
  - `updatedAt = last_active_at ?? updated_at ?? (lightweight ? stat.mtime : createdAt)` (`:322-324`). Note the asymmetric fallback.
  - `title = generated_title || session_summary`. `summary = cleanSummary(title) || undefined`.
  - `repo`: first `git_remotes` entry through `extractRepoFromGitUrl` (`owner/repo`), else `extractRepoFromCwd(cwd)` (`:124-130`).
  - `branch = head_branch`, `gitSha = head_commit`, `model = current_model_id`. `originalPath` = session directory.
- Sort descending. `limit` applied (`:350-354`).

#### 4. Context extraction
- Missing history gives empty context with `Grok chat_history.jsonl was not found.`. Empty gives `...was empty or unreadable.` (`:380-387`).
- Loop (`:397-454`):
  - `system`: skip.
  - `reasoning`: `summary[].text` joined with `\n`, trimmed. Up to 10 entries kept, each `truncate(240)` (`:400-407`).
  - `tool_result`: `grokText(content)`, matched to a pending call by `tool_call_id`. `result = truncate(500)` (`:410-415`).
  - `user`: `grokUserText` (`:149-165`). Skip if `synthetic_reason`. If `<user_query>` tags are present, return the inner text (`cleanUserQueryText`). Otherwise skip if `isSystemContent`, if it starts with `<user_info>`, `<git_status>`, `<system-reminder>`, or with `<` or `/`.
  - `assistant`: `model_id` updates model. `tool_calls` filtered to non-empty names, each `{name, id?, arguments}` where `arguments` is an object or a JSON string parsed to an object. Skip if no text and no calls. Push. Record summaries. Index pending by `id`.
- Tool mapping (`classifyGrokToolName`, `:176-191`): `run_terminal_command` to shell, `read_file` to read, `search_replace` to edit, `list_dir` to glob, `spawn_subagent` to task. Otherwise `classifyToolName`.
  - `shell`: `command` or `cmd`.
  - `read`: `target_file`, `file_path` or `path`, else `(unknown file)`. `filePath` set. No isWrite.
  - `write`: `file_path`, `target_file`, `path`. `fileSummary('write', ..., true)`, isWrite, `isNewFile: true`.
  - `edit`: same keys, `fileSummary('edit')`, isWrite.
  - `grep`: `pattern` or `query`. `glob`: `glob_pattern`, `pattern`, `target_directory`. `search`: `query` or `search`. `fetch`: `url`. `task`: `description`, `prompt`, `task`, via `subagentSummary`.
  - `default`: `mcpSummary(name, truncate(JSON.stringify(args ?? {}), 80))`.
- Notes: `model` = last `model_id` else `session.model`. `reasoning` if non-empty. `rawAccess = {kind:'directory', path: sessionDir}`.
- Recent messages = `trimMessages(messages, N)` (`utils/parser-helpers.ts:51-68`). Balanced tail: last N, and if no user is present, slice from the last user message forward, capped at N.
- `session` returned unchanged. `pendingTasks = []`. Markdown inline with timeline.

#### 5. Quirks and edge cases
- `read_file` sets `filePath` but not `isWrite`.
- Empty sessions are not filtered. Only `lines` falls back to `num_chat_messages`.
- Slash-prefixed and `<`-prefixed user content is dropped, including slash commands.
- Tool results are matched only when the call has an `id`.
- `.cwd` file content is trimmed. Otherwise the group name is URI-decoded, with no slug decoding.

#### 6. External dependencies
- `node:fs` and `node:path` only.
- `extractTextFromBlocks`, `cleanUserQueryText`, `extractRepoFromGitUrl`, `isSystemContent` (`utils/content.ts`). `getFileStats`, `readJsonlFile` (`utils/jsonl.ts`). `findFiles`, `mapConcurrent`. `trimMessages`, `cleanSummary`, `extractRepoFromCwd` (`utils/parser-helpers.ts`). `truncate`, `SummaryCollector` (`utils/tool-summarizer.ts`).

---

## 6. dst (`/home/coder/cli-continues/src/parsers/dst.ts`)

#### 1. Storage
- Root: `DSH_HOME ?? ~/.dsh` (`:84-86`). The `??` means an empty string counts as set. Then `/sessions`.
- Walk: `existsSync` guard, then `findFiles(maxDepth: 2)` matching a file whose name fits `SESSION_FILE_RE = /^session.*\.jsonl(?:\.zstd)?$/iu` (`:45`, `:88-95`).
- Layout (header `:4`): `sessions/--<cwd-slug>--/<session-id>/session.v<N>.jsonl[.zstd]`.
- The regex is looser than v3/v4. Any name starting with `session` (case-insensitive) ending in `.jsonl` or `.jsonl.zstd` matches, including uncompressed files.

#### 2. File format
- `readDstSessionText` (`:110-126`): `.zstd` files read into a buffer, then `zlib.zstdDecompress(raw, {})` if the function exists (feature-detected, `:114`). Otherwise `execFile('zstd', ['-dc', path], {maxBuffer: 256 MiB})` (`:118-120`, `:46`). Other files use `readFile` utf8. Any failure returns null (debug log).
- Recordings are JSONL after decompression. Line parse: split on `\n`, trim, `JSON.parse`, skip failures and non-objects (`iterRecords`, `:128-140`).
- Record vocabulary (header `:8-16`):
  - `session`: `id`, `cwd`, `createdAt` (code treats it as ms).
  - `session/title`: `data.title`.
  - `request/header`: `data.header.config.model`.
  - `agent/inbox/spliced`: `data.inserted[]` of `{role, content}`.
  - `assistant/message` and `system/message`: `data.message{role, content}`.
  - `tool/call`: `data{callId, name, arguments}`, with `arguments` a JSON string.
  - `tool/result`: ignored.
  - Every event record has `seq` and `time` (ms epoch).
- `textFromContent` (`:156-168`): string, or array blocks with `type` `text` or absent, non-empty `text`, joined with `\n\n`. Not trimmed. Note the difference from `\n` in pi and cmd.
- No zod.

#### 3. Session discovery
- Discovery reads and decompresses the whole file (`:264`) and scans every record (`:266`). Lightweight mode does not change this.
- `scanRecords` (`:226-259`) reads these fields from the full pass:
  - `session`: `id`, `cwd`, `createdAt` (first non-empty via `||=`).
  - `session/title`: `title` (last wins).
  - `request/header`: `model` (last wins).
  - `time` on every record: `lastMs` (last numeric value).
  - First user message: from `inserted` items and `message` payloads with role `user` and non-system text (`:252-256`).
- The lightweight flag only affects `:250`, which skips message extraction after the first user message. `:251` already does the same, so the flag has no effect.
- Discovery (`:261-288`):
  - Unreadable or empty file gives null.
  - `id = scan.id ?? basename(parentDir)`.
  - `cwd = scan.cwd ?? cwdFromDirName(grandparent name) ?? ''` (`cwdFromDirName`, `:98-101`, strips leading and trailing dashes, then `cwdFromSlug`).
  - Filter uses `path.resolve`. An empty cwd resolves to process cwd.
  - `summary = cleanSummary(title ?? firstUserMessage ?? '')`. Can be `''`, not undefined.
  - `model = request/header model`.
  - `createdAt = createdAtMs ?? stat.mtimeMs`. `updatedAt = lastMs ?? stat.mtimeMs`.
  - `lines = recordCount`, the count of all valid JSON-object lines. `bytes = stat.size`, which is the compressed on-disk size.
  - No 0-or-1 filter, no branch, no limit. Sort descending. Concurrency 8 (`:263`).

#### 4. Context extraction
- Whole file read via `readDstSessionText` (`:293`). Loop (`:298-330`):
  - `session/title`: last title.
  - `request/header`: last model.
  - `tool/call`: `recordToolCall` (`:170-213`). `tool/result` and `session` are skipped.
  - Other records: `messagesFromRecord`. Role `user` or `assistant` kept, `system` dropped. Text via `textFromContent`. Skip empty or `isSystemContent`. Push `{role, content, timestamp (from time), sourceId: message.id}`.
- `recordToolCall`: `name` required. Args parsed (object or JSON string). `file` is the first of `file_path`, `path`, `target_file`, `filePath`, `filename`, `relative_path`. Switch on `classifyToolName(name)` (exact-case set membership):
  - `shell`: `command` or `cmd`, else `name`. `shellSummary`.
  - `read`: `fileSummary('read', file ?? name)`.
  - `write`: `fileSummary('write', file ?? name, undefined, true)`, `isWrite: true`, `filePath: file` (may be undefined, so not tracked).
  - `edit`: `fileSummary('edit', ...)`, `isWrite: true`.
  - `grep`: `pattern`, `query`, `regex`. `glob`: `pattern`, `glob`, `path`. `search`: `query`, `q`. `fetch`: `url`, `uri`. Each falls back to `name`.
  - `task` and `ask`: `truncate(question | description | prompt ?? name, 120)`.
  - `mcp`: summary is `name`. Undefined (skipped tools) is ignored.
  - No structured `data` is passed.
- `ctxSession`: `summary = cleanSummary(title)` if a title exists, else discovery summary. `model = last request/header model ?? session.model`.
- `recentMessages = messages.slice(-4)` (`:337`). Hardcoded 4, ignores `config.recentMessages`. No balanced tail.
- `markdown = generateHandoffMarkdown(ctxSession, recentMessages, filesModified, [], toolSummaries)` (`:340`). No config, notes or timeline. The collector is built with config (`:292`), but the markdown is not.
- Returns no `timeline` and no `sessionNotes`. `pendingTasks = []`.

#### 5. Quirks and edge cases
- Discovery cost is O(file) per session, even in lightweight mode. The lightweight flag is effectively a no-op.
- The plain-filename rule accepts any `session*.jsonl` at depth 2, not only versioned names.
- `DSH_HOME=""` gives a relative `sessions` path.
- `bytes` is the compressed size.
- Summary can be an empty string.
- A session with no resolvable cwd matches only when the `--cwd` filter equals process cwd.
- `tool/result` is ignored, so tool output is never captured.
- Text join uses `\n\n` here and `\n` in pi and cmd.
- `readDstSessionText` is exported and used by `src/commands/grep.ts:38` and `src/commands/inspect.ts:661`. Any Rust port must match its byte output.
- If both `zlib.zstdDecompress` and the `zstd` binary are missing or fail, the session is silently dropped.

#### 6. External dependencies
- `node:zlib` `zstdDecompress`, feature-detected at runtime. Availability depends on the Node version, which this read did not check.
- `node:child_process` `execFile` with `promisify`, calling the `zstd -dc` binary with a 256 MiB `maxBuffer`. Returns stdout as a string.
- `node:fs` (`readFile`, `promises.readFile`, `existsSync`, `statSync`), `node:util` `promisify`, `node:path`.
- `findFiles`, `mapConcurrent`, `cwdFromSlug`, `classifyToolName`, `isSystemContent`, `generateHandoffMarkdown`, `SummaryCollector`, `truncate`, `fileSummary`, `globSummary`, `grepSummary`, `searchSummary`, `fetchSummary`, `shellSummary`.

---

## Scope and limits

- Read: the six parser files, `types/schemas.ts` (Qwen and Devin sections), `types/tool-names.ts`, `utils/parser-helpers.ts`, `utils/content.ts`, `utils/slug.ts`, `utils/jsonl.ts` (signatures and constants), `utils/fs-helpers.ts`, `utils/tool-summarizer.ts` (`truncate`, `SummaryCollector.add`, `fileSummary`), `utils/tool-extraction.ts` (pi and cmd tool mapping, summarised), `config/verbosity.ts` (preset `recentMessages` values).
- Not read in depth: `SummaryCollector` per-category sample limits, `utils/markdown.ts`, the internals of `shellSummary`, `grepSummary`, `subagentSummary`, `globSummary`, `searchSummary`, `fetchSummary`, and `extractThinkingHighlights` beyond its signature and the 200-char rule.
- Inferred, not run: the Devin NULL-rejection behaviour, the commandcode flat-path drop, the zstd multi-frame handling, and any Node-version-dependent `zstdDecompress` availability. No tests were run and no files were edited.
- One `rg` call was blocked by the destructive-guard hook (it matched the word "TRUNCATE" in a read-only search). I reran the search without that term and did not override the guard.
