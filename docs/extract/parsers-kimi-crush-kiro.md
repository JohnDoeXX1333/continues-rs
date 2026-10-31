## Summary

All three parsers are read-only and share one shape: discover files or rows, derive session metadata with fallbacks, then build a `SessionContext` from the full conversation. Kimi reads JSONL, Crush reads SQLite via `node:sqlite`, and Kiro reads JSON and JSONL in two surfaces (IDE workspace JSON and ACP JSON/JSONL). Nothing was edited or executed. Several helpers these files call (`classifyToolName`, `truncate`, `SummaryCollector`, `mcpSummary`, `readJsonlFile`, `scanJsonlHead`, `matchesCwd`, `listSubdirectories`, `findFiles`, `mapConcurrent`, `getPreset`, `generateHandoffMarkdown`) are outside the requested scope and were not read. Their behavior is described only by call site.

---

## Kimi (`src/parsers/kimi.ts`)

### 1. Storage

- Share dir: `KIMI_SHARE_DIR` (trimmed, `path.resolve`) if set, else `~/.kimi` (`kimi.ts:23-25`). It is read once at module load (`kimi.ts:28`), so later env changes are ignored.
- Derived paths: `sessions/` (`kimi.ts:29`) and `kimi.json` (`kimi.ts:30`).
- Layout: `sessions/{workdir_md5}/{session_id}/` containing `context.jsonl`, `state.json`, `metadata.json` (legacy), and `wire.jsonl`. Also flat `sessions/{workdir_md5}/{id}.jsonl` (legacy).
- Walk depth is fixed at two levels under `sessions/`. Direct children of `sessions/` are the workdir dirs (`kimi.ts:207`). Each workdir's direct children are checked (`kimi.ts:210-238`). A child directory counts only if it contains `context.jsonl` (`kimi.ts:228-230`). A direct `*.jsonl` file counts (`kimi.ts:235-236`).
- Symlinks are followed once with `stat`. Broken symlinks are skipped (`kimi.ts:218-225`).
- Workdir list: `kimi.json` `work_dirs` (`kimi.ts:96`). Each entry is a string or `{path, kaos?}`. Entries with an empty or non-string `path` are dropped (`kimi.ts:98-109`).

### 2. File format

- `context.jsonl`: newline-delimited JSON. Each record must be an object with a string `role` (`kimi.ts:356-365`). Lines are split on `\n`, with a trailing `\r` stripped (`kimi.ts:347`). UTF-8 is decoded with `StringDecoder` across chunk boundaries (`kimi.ts:337, 371-384`).
- Roles consumed: `user`, `assistant`, and `_usage`.
  - `assistant.content`: a string, or an array of blocks `{type, text?, think?}` (`kimi.ts:446-461`).
  - `assistant.tool_calls[].function.{name, arguments}` (`kimi.ts:562-575`). `arguments` is a JSON string.
  - `_usage.token_count` (`kimi.ts:714-718`).
- `state.json` and `metadata.json` (both optional): `session_id`, `custom_title`, `title`, `archived` (boolean), `wire_mtime` (number, seconds) (`kimi.ts:250-262`).
- `wire.jsonl`: only the first 25 records are scanned (`kimi.ts:419`). A `type: "metadata"` record supplies `protocol_version` or `protocolVersion`. Record types come from `message.type`, or the top-level `type` when it is not `metadata` (`kimi.ts:422-432`).

### 3. Session discovery (`parseKimiSessions`, `kimi.ts:735-787`)

- Takes no options. `options.cwd` and `options.limit` are not supported.
- `id`: `state.json` `session_id`, then `metadata.json` `session_id`, then basename of the path (`.jsonl` extension stripped for flat files) (`kimi.ts:147-152, 282, 745`).
- `cwd`: `md5(work_dir path)` hex is the key. For non-`local` `kaos`, `"{kaos}_{md5}"` is also a key (`kimi.ts:116-133`). Lookup uses `basename(dirname(sessionPath))`, which works for both directory and flat layouts (`kimi.ts:138-141`). Missing hash gives `cwd = ""` (`kimi.ts:140`).
- `repo`: `extractRepoFromCwd(cwd)` (`kimi.ts:758`).
- `title` fallback chain: `state.json` title, then `metadata.json` title. The literal `"Untitled"` is dropped (`kimi.ts:257, 283`).
- `summary`: `cleanSummary(first user message)` (50 chars), else `metadata.title` (`kimi.ts:754-755, 778`).
- `lines`: `rawLineCount`, which counts every newline-terminated line including blank and malformed ones (`kimi.ts:341-342`).
- `bytes`: `stat.size` of `context.jsonl` (`kimi.ts:397`).
- `createdAt`: birthtime of `state.json`, else `metadata.json` (`kimi.ts:289-300`). If there is no metadata dir (flat file), it is the `context.jsonl` birthtime (`kimi.ts:775`).
- `updatedAt`: `wire_mtime * 1000` when `> 0`, else `context.jsonl` mtime (`kimi.ts:760-766`).
- `originalPath`: session dir, or the flat `.jsonl` path (`kimi.ts:777`).
- Skipped: `archived === true` (`kimi.ts:744`), zero parsed messages (`kimi.ts:749`), and any exception (`kimi.ts:780-783`).
- Sort: `updatedAt` descending (`kimi.ts:786`).
- No lightweight mode. Each session reads the full `context.jsonl`.

### 4. Context extraction (`extractKimiContext`, `kimi.ts:792-927`)

- Messages: all records from `context.jsonl` (`kimi.ts:795`).
- Tool activity (`extractToolData`, `kimi.ts:580-678`). Only `assistant` messages are scanned, across the whole file. Each tool name goes through `classifyToolName`. Missing category means skip (`kimi.ts:592-593`). The first non-empty of `file_path` / `path` is `fp`.

  | Category | Summary text | Arguments and flags |
  |---|---|---|
  | write | `fileSummary('write', fp)` | `isWrite: true` |
  | read | `fileSummary('read', fp)` | none |
  | shell | `shellSummary(cmd)`; `cmd` = `command` or `cmd` | none |
  | edit | `fileSummary('edit', fp)` | `isWrite: true` |
  | grep | `grep "<pattern truncated 40>"`; `pattern` = `pattern` or `query` | `targetPath` if `fp` set |
  | glob | `glob <pattern truncated 50>`; `pattern` or `fp` | none |
  | search | `search "<query truncated 50>"` | none |
  | fetch | `fetch <url truncated 60>` | none |
  | task | `task "<desc truncated 60>"` plus ` (subagent_type)` | `description` = `description` or `prompt` |
  | ask | `ask: "<question truncated 80>"`; `question` or `prompt` | none |
  | default (mcp) | `mcpSummary(name, argsStr)`; `argsStr` = `JSON.stringify(args).slice(0,100)` | `params` |

  Files modified come from `SummaryCollector.getFilesModified()` (`kimi.ts:677`).
- Notes (`extractSessionNotes`, `kimi.ts:692-730`):
  - `reasoning`: `think` blocks from assistant messages. Kept if `length > 10`, at most 5 entries, deduplicated by normalized key, each truncated to 200 (`kimi.ts:705-707`).
  - `_usage.token_count` is read but not stored. `tokenUsage` is never set (`kimi.ts:722-727`).
- Pending tasks (`kimi.ts:884-903`): only from assistant `think` blocks inside the recent window. A task is kept if the normalized text contains `need to`, `next step`, `todo`, or `remaining`. Maximum 5 (`kimi.ts:912`).
- Recent messages (`kimi.ts:859-904`): walk backwards and stop when `messageCount >= recentMessages * 2`. Only `user` and `assistant` with non-empty text are kept. Then `trimMessages(recent, recentMessages)` (`kimi.ts:906`).
- `sessionNotes.sourceMetadata` (`kimi.ts:806-834`): `shareDir`, `contextPath`, `contextLines`, `contextBytes`, `contextDroppedRecords` (when > 0), `statePath`, `legacyMetadataPath`, `wirePath`, `wireProtocolVersion`, `wireRecordTypes`, `wireBytes`.
- `rawAccess` (`kimi.ts:835-839`): `kind` = `directory` or `file`, `path`, `redacted: true`.
- Fidelity warnings (`kimi.ts:841-856`): no cwd resolved; no metadata dir; no `wire.jsonl`; N malformed or unsupported records skipped.
- Markdown: `generateHandoffMarkdown(session, trimmed, filesModified, pendingTasks[:5], summaries, notes, config)` (`kimi.ts:908-916`).

### 5. Quirks and edge cases

- Malformed JSON, non-object records, and records without a string `role` are counted in `droppedRecordCount` and skipped (`kimi.ts:349-365`). A blank line is counted as a line and as dropped (`kimi.ts:343-346`). A non-empty final line without `\n` is still processed (`kimi.ts:385-387`).
- An empty `context.jsonl` (size 0) returns no messages. The session is then dropped (`kimi.ts:329-331, 749`).
- Tool-argument repair: strict `JSON.parse` first. On failure, raw control characters (`0x00-0x1F`) inside strings are escaped and parsing is retried (`kimi.ts:481-555`). Otherwise `{}`.
- `wire_mtime` is treated as seconds, with no unit check (`kimi.ts:762`). Crush and Kiro use different thresholds (see below).
- `archived` is read from `state.json` first, then `metadata.json` (`kimi.ts:284`).
- `_usage` cumulative totals are deliberately not split into input and output (`kimi.ts:723-724`).
- Pending tasks are limited to the recent window, while reasoning comes from the whole file. A port must keep both scopes.
- Kimi has no `options.cwd` filter, so every workdir is scanned and filtered later by the caller.

### 6. External dependencies

- `node:crypto` `createHash('md5')`: the workdir key (`kimi.ts:77-78`). This must be hex MD5 of the exact `work_dirs[].path` string, UTF-8.
- `node:string_decoder` `StringDecoder('utf8')`: multi-byte characters split across stream chunks (`kimi.ts:337, 371, 383`).
- `fs.createReadStream` with `for await`: streaming read of `context.jsonl` (`kimi.ts:338, 370`).
- `fs.promises.stat`, `readdir({withFileTypes: true})`, `access`: directory walk and symlink resolution (`kimi.ts:156-225`).
- `scanJsonlHead`: bounded head scan of `wire.jsonl` (`kimi.ts:419`).

---

## Crush (`src/parsers/crush.ts`)

### 1. Storage

- Constants: DB file `crush.db`, data dir `.crush`, generic titles `''`, `new session`, `untitled`, `untitled session` (`crush.ts:34-37`).
- Candidate DB paths, in order (`crush.ts:260-282`):
  1. `CRUSH_DB`, else `CRUSH_DB_PATH`. If set, this is the only candidate and the function returns immediately (`crush.ts:263-268`).
  2. `CRUSH_DATA_DIR/crush.db` (`crush.ts:270-272`).
  3. Each `projects[]` entry in `projects.json` in `dirname(crushGlobalDataPath())`. The entry gives `data_dir/crush.db` and `path` as cwd (`crush.ts:237-258`).
  4. Walk up from `options.cwd`, then from `process.cwd()` if different. At each ancestor, `<dir>/.crush/crush.db` is added. The walk stops at the first existing DB (`crush.ts:206-223, 275-278`).
  5. `~/.crush/crush.db` (`crush.ts:279`).
- Global data path (`crush.ts:225-235`): `CRUSH_GLOBAL_DATA/crush.json`, else `XDG_DATA_HOME/crush/crush.json`, else `~/.local/share/crush/crush.json`. Only its directory is used, for `projects.json`. The file is not read. No platform-specific path (for example macOS) is checked.
- Paths are `expandHome`d (`~` and `~/`) and `path.resolve`d. Duplicates are removed by resolved path (`crush.ts:191-204`).
- cwd inferred from a DB path: the parent of a `.crush` directory, else `""` (`crush.ts:183-189`).

### 2. File format

- SQLite, opened read-only through `node:sqlite` `DatabaseSync(path, {readOnly: true})` (`crush.ts:132-165`).
- Schema probe: `PRAGMA table_info(sessions)` and `PRAGMA table_info(messages)`. Required: `sessions.id` and `messages.session_id` (`crush.ts:355-377`). Every other column is optional, with a SQL fallback.
- `sessions` columns read: `id`, `title`, `prompt_tokens`, `completion_tokens`, `cost`, `created_at`, `updated_at`, `parent_session_id` (filter only), `todos` (`crush.ts:630-652, 763-769`). Fallbacks are `''`, `0`, `0`, `0`, `NULL`, `NULL`, `NULL`.
- `messages` columns read: `id` (fallback `CAST(rowid AS TEXT)`), `session_id`, `role`, `parts` (JSON string, fallback `'[]'`), `created_at`, `model`, `provider`, `is_summary_message` (fallback `0`) (`crush.ts:732-758`).
- Parts JSON is an array of `{type, data?, ...}` (`crush.ts:460-537`). Each field is read from `part.data.<k>` first, then `part.<k>`:
  - `text`: `data.text`, then `part.text`. Joined with `\n` and trimmed.
  - `reasoning`: `data.thinking`, then `data.text`, then `part.text`.
  - `tool_call`: name from `data.name`, `part.name`, `part.tool`. `id` from `data.id`, `part.id`, `data.tool_call_id`. `input` from `data.input` or `part.input` (JSON-stringified if not a string). Also `provider_executed`, `finished`.
  - `tool_result`: `tool_call_id` / `toolCallId`, `name`, `content` (`data.content`, `data.output`, `data.result`, `part.content`), `data.data`, `data.mime_type`, `data.metadata`, `data.is_error`.
- `role` values kept: `user`, `assistant`, `system`, `tool` (`crush.ts:539-550`).

### 3. Session discovery (`parseCrushSessions`, `crush.ts:1240-1257`)

- Takes `SessionParseOptions`. Each candidate DB is opened and listed. `options.limit` is applied after the sort (`crush.ts:1256`).
- Listing query (`listSessionsFromDb`, `crush.ts:630-652`): `FROM sessions s LEFT JOIN messages m ON m.session_id = s.id AND COALESCE(m.is_summary_message,0)=0`, with `WHERE s.parent_session_id IS NULL` if that column exists (`crush.ts:620`). `GROUP BY s.id`, `ORDER BY COALESCE(MAX(m.created_at), s.updated_at, s.created_at, 0) DESC`.
- Latest model and provider come from a correlated subquery: latest non-summary `assistant` message with non-empty `model` (`crush.ts:581-607`).
- `id`: `s.id`. Rows with `messageCount <= 0` are skipped (`crush.ts:658`).
- `summary` (`crush.ts:660-668`):
  - If the title is non-empty and not generic, use the title.
  - If the title is empty or generic, use the first non-summary user message (`parts` text, via `getFirstUserMessage`, ordered by `created_at ASC, id ASC`, `crush.ts:552-573`), falling back to the title.
  - `cleanSummary` (50 chars). Empty summary means the session is skipped (`crush.ts:668`).
- `cwd`: `candidate.cwd` (the DB's project directory). Empty allowed (`crush.ts:680`).
- `repo`: `extractRepoFromCwd(cwd)` only when cwd is non-empty (`crush.ts:688`).
- `createdAt` (`crush.ts:670-674`): `MIN(m.created_at)`, then `sessions.created_at`, then `sessions.updated_at`, then `new Date(0)`.
- `updatedAt` (`crush.ts:675-679`): `MAX(m.created_at)`, then `sessions.updated_at`, then `sessions.created_at`, then `createdAt`.
- `lines`: `messageCount` (non-summary message rows). `bytes`: `0` (`crush.ts:689-690`).
- `originalPath`: the DB path (`crush.ts:693`). `model`: latest assistant model when present (`crush.ts:695`).
- cwd filter (`crush.ts:682`): only when both `options.cwd` and the candidate cwd are set. Match is `matchesCwd` in either direction.
- Sort: `updatedAt` descending (`crush.ts:1255`).

### 4. Context extraction (`extractCrushContext`, `crush.ts:1262-1332`)

- DB resolution (`findDbForSession`, `crush.ts:710-730`): if `originalPath` basename is `crush.db` and exists, use it. Otherwise scan candidates (cwd-scoped) and pick the first DB where `SELECT id FROM sessions WHERE id = ? LIMIT 1` matches.
- Missing DB or schema gives `emptyContext` with `fidelityWarnings` (`crush.ts:1265-1288`).
- Message rows (`listMessageRows`, `crush.ts:732-758`): `ORDER BY created_at ASC, id ASC`.
- `buildParsedMessages` (`crush.ts:1076-1111`):
  - Rows with `is_summary_message` are skipped first.
  - Malformed parts JSON (not an array, or not parseable) counts as `malformedParts` and is skipped.
  - Unknown roles count as `unsupportedRoles` and are skipped.
  - `tool_result` parts are indexed by `tool_call_id` across all messages. A later result overwrites an earlier one.
- Conversation (`buildConversationAndTools`, `crush.ts:1113-1171`):
  - `model` = first non-empty `row.model` in ASC order. `provider` = first non-empty `row.provider`.
  - `reasoning`: at most 5 entries, each truncated to 240 (`crush.ts:1136-1138`).
  - Every `tool_call` goes to `addToolSummary`, including those on `tool`-role rows (`crush.ts:1140-1143`).
  - `tool`-role rows produce no `ConversationMessage` (`crush.ts:1145`).
  - Content = `parts.text` plus `[tool_call:NAME]` lines joined with `\n`, trimmed. A message with no content and no tool calls is dropped (`crush.ts:1147-1152`). `role` can be `system`.
  - `timestamp` from `created_at` if normalizable. `sourceId` = row `id`.
- Tool summary mapping (`classifyCrushToolName`, `crush.ts:922-946`; `addToolSummary`, `crush.ts:973-1074`):

  | Crush tool name | Category | Summary and arguments |
  |---|---|---|
  | `bash`, `shell` | shell | `shellSummary(command, resultText)`; `command` from `command`, `cmd`, `input`; `errored` if `is_error` |
  | `view`, `read` | read | `fileSummary('read', path)`; path from `file_path`, `filePath`, `path`, `filename` |
  | `write` | write | `isWrite` = path set and result not error |
  | `edit`, `multiedit` | edit | same `isWrite` rule |
  | `ls` | glob | `globSummary`; pattern from `pattern`, `path`, `input` |
  | `fetch`, `agentic_fetch`, `download` | fetch | `fetchSummary`; `url` from `url`, `input` |
  | `sourcegraph` | search | `searchSummary`; `query` from `query`, `input` |
  | grep (via `classifyToolName`) | grep | `grepSummary(pattern, path)`; `pattern` from `pattern`, `query`, `input` |
  | task | task | `task "<desc truncated 60>"`; `description`, `prompt`, `input` |
  | ask | ask | `ask: "<question truncated 80>"` |
  | default | mcp | `mcpSummary(name, argsPreview, resultText)`; `argsPreview` = JSON truncated 120 |

  All calls set `isError` from the matched result. Unknown names go through `classifyToolName` (`crush.ts:944`).
- `ToolCall` (`crushToolCallToUnified`, `crush.ts:956-971`): `name`, `id`, `arguments` (from `parseToolInput`, which wraps non-object JSON as `{input: value}`), `result` (`toolResultPreview`), `success = !is_error`, `metadata` with `providerExecuted` and `finished`.
- `toolResultPreview` (`crush.ts:948-954`): `content` truncated 500; else `[<mime> data]` or `[binary data]` for `data`; else `metadata` truncated 500.
- Pending tasks (`crush.ts:1294`): from `sessions.todos`, limited to `resolvedConfig.pendingTasks.maxTasks`. Parsing rules:
  - Arrays and objects are walked recursively, with `todos` keys followed. Maximum depth 32 (`crush.ts:837-891`).
  - Each item's content from `content`, `text`, `title`, or `task`. Status from `status` or `state`. Priority from `priority`. Output is `[priority] content`.
  - Statuses `completed`, `complete`, `done`, and `cancelled` (case-insensitive) are skipped (`crush.ts:787-791`).
  - Duplicates removed (`crush.ts:808`).
  - String todos: lines matching `^(?:[-*]\s*)?(?:\d+\.\s*)?\[([^\]]*)\]\s+(.+)$` (status from the bracket, default `pending`) or `^(?:todo|pending|in_progress|open)\s*:\s*(.+)$` (case-insensitive) (`crush.ts:819, 826`).
- `sessionNotes` (`buildSessionNotes`, `crush.ts:1173-1209`):
  - `model`: `extracted.model ?? session.model`.
  - `tokenUsage` `{input: prompt_tokens, output: completion_tokens}` only when either is > 0.
  - `reasoning`, `sourceMetadata.provider`, `sourceMetadata.cost`.
  - `rawAccess` `{kind: 'sqlite', path}`.
  - Fidelity warnings for skipped malformed and unsupported-role rows, with singular and plural wording.
- Recent messages: `extracted.messages.slice(-resolvedConfig.recentMessages)` (`crush.ts:1303`). This is not `trimMessages`.
- Enriched session: `cwd = session.cwd || candidate.cwd`, `model = extracted.model ?? session.model` (`crush.ts:1304-1308`).
- `filesModified` and summaries come from `SummaryCollector` (`crush.ts:1165-1166`).

### 5. Quirks and edge cases

- Timestamps: values `< 10_000_000_000` are seconds (`* 1000`), otherwise milliseconds. Non-finite or `<= 0` gives undefined (`crush.ts:408-416`).
- Model mismatch: listing uses the latest assistant model (`crush.ts:581-607`). Context extraction uses the earliest message model (`crush.ts:1133`). A port must keep both.
- `recentMessages = 0` gives `slice(-0)`, which returns every message (`crush.ts:1303`). Whether any preset can set 0 was not checked (`src/config/index.ts` not read).
- Missing `title` column makes every title empty, so the first user message becomes the summary (`crush.ts:663-666`).
- Missing `messages.created_at` drops `firstMessageAt`, `lastMessageAt`, and the ordering, falling back to `rowid` (`crush.ts:393-398`).
- Missing `is_summary_message` removes the summary filter (`crush.ts:555, 589, 617`).
- Parts that are not JSON or not arrays are skipped with a count. `getFirstUserMessage` returns `''` for malformed parts (`crush.ts:571-572`).
- Crush `bytes` is always `0`.
- `CRUSH_DB` short-circuits all other discovery (`crush.ts:265-267`).
- Crush keeps `system` role messages in the transcript (`crush.ts:543, 1154`). Kimi drops them.

### 6. External dependencies

- `node:sqlite` `DatabaseSync` in read-only mode. It is loaded with `createRequire(import.meta.url)`, so a missing module degrades to "not available" (`crush.ts:2, 32, 132-140`). The project requires Node 22+ (CLAUDE.md).
- `PRAGMA table_info` for schema detection (`crush.ts:356`).
- `node:fs/promises` `access`, `readFile` for path checks and `projects.json` (`crush.ts:1, 142-153, 237-258`).
- `node:path` for all candidate resolution and `~` expansion.

---

## Kiro (`src/parsers/kiro.ts`)

### 1. Storage

- IDE workspace roots (`getKiroWorkspaceSessionDirs`, `kiro.ts:65-77`). Each is `<root>/User/globalStorage/kiro.kiroagent/workspace-sessions`, for these roots:
  - `~/Library/Application Support/Kiro`
  - `~/.config/Kiro`
  - `~/AppData/Roaming/Kiro`
  - Legacy fallback `~/Library/Application Support/Kiro/workspace-sessions` (`kiro.ts:74`)
  - Only directories that exist are returned (`kiro.ts:76`).
- Workspace subdirectories: one level (`kiro.ts:212`). Each subdirectory name is a base64-like encoded path (`decodeWorkspaceFolderName`, `kiro.ts:170-189`).
- Per workspace dir: `sessions.json` index, and loose `*.json` files that are not `sessions.json`, non-recursive (`kiro.ts:215-241`).
- ACP CLI dir: `~/.kiro/sessions/cli` (`kiro.ts:79-81`). `*.json` metadata and `*.jsonl` event files, non-recursive (`kiro.ts:245-277`). A `.json`/`.jsonl` pair with the same stem is merged (`kiro.ts:253-269`).
- SQLite CLI stores under `~/.kiro/` and `~/Library/Application Support/kiro-cli/data.sqlite3` are not read. This is stated in `KIRO_FIDELITY_WARNING` (`kiro.ts:26-31`).

### 2. File format

- JSON for IDE sessions and index. JSONL for ACP events (`readJsonlFile`, `kiro.ts:349-352`).
- Index (`sessions.json`): an array, or an object with `sessions`, `entries`, or `items` as the first array key (`kiro.ts:191-201`). Entry id from `sessionId`, `id`, or `conversationId` (`kiro.ts:218`).
- IDE session JSON:
  - Messages from `history[]` if an array, else `messages[]` (`kiro.ts:282-287`).
  - Each entry: `message` (if an object) or the entry itself. Role from `message.role ?? entry.role` (`user`, `human`, `assistant`, `ai`) (`kiro.ts:289-293, 325-329`).
  - Content from `message.content ?? message.text ?? entry.content` (`kiro.ts:331`).
  - Block text: only `type` or `kind` equal to `text` (or none) is kept. Text from `text` or `data` (`kiro.ts:295-306`).
  - Recursive fallback keys: `content`, `text`, `data`, `message`, `delta`, `chunk` (`kiro.ts:315`).
  - Timestamps: `timestamp`, `createdAt`, `dateCreated` on `message`, then the entry (`kiro.ts:337-338`).
  - Metadata: `sessionId`/`id`/`conversationId`, `title`/`customTitle`/`name`, `workspacePath`/`workspace`/`cwd`/`directory`, `selectedModel`/`model`, `messageCount`/`bubbleCount` (`kiro.ts:884-922`), `dateCreated`/`createdAt`/`creationDate`, `dateUpdated`/`updatedAt`/`lastUpdatedAt`/`lastMessageDate` (`kiro.ts:1033-1040`).
- ACP JSON metadata: `workspacePath`/`workspace`/`cwd`/`workingDirectory`/`directory`, `selectedModel`/`model`/`modelId`, `models.currentModelId`/`modelId`, timestamps as above, with an optional `metadata` sub-object (`kiro.ts:610-648, 991-998`).
- ACP JSONL events. Each record can be:
  - Wrapped as `params.update` (`getAcpUpdate`, `kiro.ts:354-363`).
  - Carried as `update` or `event`.
  - A bare record with a type key from `sessionUpdate`, `type`, `kind`, `updateType`, `eventType` (`kiro.ts:37`).
  - JSON-RPC `method` (`session/prompt`, `session/new`) with `params` and `id`/`result`.
  - Persisted envelopes `AssistantMessage`, `UserMessage`, `ToolResults` (and camelCase forms), unwrapped at `kiro.ts:396-417`.
  - Update type strings in `kiro.ts:38-48`. Agent message chunks: `agent_message_chunk`, `AgentMessageChunk`. Thought chunks: `agent_thought_chunk`, `AgentThoughtChunk`. User chunks: `user_message_chunk`, `UserMessageChunk`. Tool: `tool_call`, `ToolCall`, `tool_call_chunk`; `tool_call_update`, `ToolCallUpdate`. Whole messages: `agent_message`, `AgentMessage`, `user_message`, `UserMessage`. End of turn: `turn_end`, `TurnEnd`.
  - Tool fields: id from `toolCallId`, `callId`, `id`, `toolUseId`, `invocationId` (`kiro.ts:712-714`). Name from `name`, `toolName`, `title` (`kiro.ts:751`). Status from `status` or `state`. Params from `rawInput`, `parameters`, `params`, `arguments`, `input` (`kiro.ts:653`). Output from `output`, `rawOutput`, `result`, then `content[]` (`kiro.ts:667-702`).

### 3. Session discovery (`parseKiroSessions`, `kiro.ts:1063-1085`)

- Refs are parsed with `mapConcurrent(refs, 16, ...)` (`kiro.ts:1065`). Errors are logged and skipped.
- IDE (`parseSessionRef`, `kiro.ts:1015-1058`):
  - Sessions with an invalid JSON file and no index entry are dropped (`kiro.ts:1020`).
  - `id`: index entry id, then session data id, then basename of `sessionPath` without extension (`kiro.ts:884-889`).
  - `cwd`: session `workspacePath`/`workspace`/`cwd`/`directory`, then index entry, then the decoded folder name (`kiro.ts:899-906`).
  - `repo`: `extractRepoFromCwd(cwd) || undefined`.
  - `createdAt`: index `dateCreated`/`createdAt`/`creationDate`, then session data, then `birthtime`. The index is preferred for creation (`kiro.ts:1033-1036`).
  - `updatedAt`: session data `dateUpdated`/`updatedAt`/`lastUpdatedAt`/`lastMessageDate`, then index, then `mtime` (`kiro.ts:1037-1040`).
  - `lines`: `getMessageCount` = index `messageCount`/`bubbleCount`, then session data, then `messages.length` (`kiro.ts:912-922`). This is a declared count, not a line count.
  - `bytes`: size of the session file, or of the index file when only the index exists (`kiro.ts:961-966`).
  - `originalPath`: whichever file was stat'd (may be `sessions.json`).
  - `model`: `selectedModel`/`model` from session, then index (`kiro.ts:908-910`).
  - `summary` (`buildSummary`, `kiro.ts:924-939`): first user message, else title, else basename of cwd, else id. `cleanSummary` (50 chars) each step.
- ACP (`parseAcpSessionRef`, `kiro.ts:973-1013`):
  - `.json` metadata that fails to parse drops the session. JSONL-only refs have no metadata (`kiro.ts:974-975`).
  - Messages: event-derived messages if any, else JSON `history`/`messages` (`kiro.ts:985-987`).
  - `cwd`: metadata, then `session/new` `params.cwd`/`workspacePath`/`workingDirectory`/`directory` (`kiro.ts:610-623`).
  - `createdAt`: metadata keys, then metadata sub-object, then `birthtime` of the stat'd files (minimum across files). `updatedAt`: metadata keys, then `mtime` (maximum) (`kiro.ts:991-998, 941-958`).
  - `bytes`: sum of `.json` and `.jsonl` sizes, de-duplicated by resolved path (`kiro.ts:948-958`).
  - `id`: metadata id, else basename without extension (`kiro.ts:884-889`).
  - `model`: `extractAcpModel` (`kiro.ts:625-648`).
- Dedupe by `id`: keep the entry with the greatest `updatedAt` (`kiro.ts:1074-1081`).
- Sort `updatedAt` descending (`kiro.ts:1083`). `options.limit` is applied after the sort (`kiro.ts:1084`).
- `options.cwd` filter with `matchesCwd` when both cwd values are set, for both surfaces (`kiro.ts:989, 1030`).
- No lightweight mode.

### 4. Context extraction (`extractKiroContext`, `kiro.ts:1159-1263`)

- Surface detected by `isKiroAcpSessionPath`: parent `cli`, grandparent `sessions`, great-grandparent `.kiro` (`kiro.ts:83-90`).
- ACP path (`kiro.ts:1161-1205`):
  - Messages: `extractAcpMessages(events)`, or JSON fallback. Then `trimMessages(..., cfg.recentMessages)`.
  - `cwd` from metadata or events, falling back to `session.cwd`.
  - `model` from `extractAcpModel`, falling back to `session.model`.
  - Tool summaries from `extractAcpToolSummaries(events, cfg)`.
  - `filesModified` and `pendingTasks` are always `[]`.
  - `timeline` is built by `buildKiroTimeline` (`kiro.ts:1115-1134`): one `message` event per message with `sequence`, `role`, `content`, `timestamp`, `sourceId`, `sourceParentId`, `isMeta`, plus one `warning` event with `KIRO_FIDELITY_WARNING`.
  - Markdown mode is `'inline'`.
- IDE path (`kiro.ts:1207-1263`):
  - `sessionPath` = `${id}.json` if `originalPath` is `sessions.json`, else `originalPath` (`kiro.ts:1097-1102`).
  - Messages: `trimMessages(extractMessages(record), cfg.recentMessages)`.
  - `filesModified`, `pendingTasks`, `toolSummaries` are always empty. The source comment says the public IDE format has no stable tool-call schema (`kiro.ts:1233-1234`).
  - `cwd` = workspace path from the file, index, or folder name, falling back to `session.cwd`.
- `sessionNotes` (`buildSessionNotes`, `kiro.ts:1104-1113`): `model`, `sourceMetadata` `{supportedSurfaces: ['ide-workspace-json', 'acp-json-jsonl'], skippedSurfaces: ['cli-sqlite']}`, `fidelityWarnings: [KIRO_FIDELITY_WARNING]`. There is no `rawAccess`.
- ACP message rules (`extractAcpMessages`, `kiro.ts:419-608`):
  - Persisted `user` envelope: flush pending assistant and user, then emit user text.
  - Persisted `assistant` envelope: flush, then emit assistant text.
  - Persisted `ToolResults` envelope: skipped here, used for tool summaries.
  - `session/prompt` request: flush, record its id, emit prompt text (`params`) as user.
  - Response to a tracked prompt id (no `method`): flush the assistant accumulator.
  - Agent message chunks are concatenated. Starting one flushes the pending user text.
  - User chunks are concatenated. Starting one flushes the assistant text.
  - Thought chunks are dropped (`kiro.ts:545-549`).
  - Whole-message types emit one message each. Turn end flushes both accumulators.
  - Anything else goes through `normalizeHistoryEntry`.
  - Pending content is trimmed. Empty content is not emitted.
- Tool summaries (`extractAcpToolSummaries`, `kiro.ts:744-878`):
  - Invocations are keyed by call id. A later update merges into the same invocation.
  - Name `__acp_pending__` is dropped at the end if no name ever arrived (`kiro.ts:855-857`).
  - Persisted `assistant` envelopes: `toolUse` or `tool_use` arrays are upserted.
  - `ToolResults` envelopes: `results`, `toolResults`, or the event's `toolResults`. Each item may wrap `toolResult`. Missing status defaults to `completed`. An unknown call id creates a synthetic invocation named `tool`.
  - Every invocation is added with `category: 'mcp'` through `mcpSummary(name, params, result)`, plus ` [status]` when a status is set. `isError` is set for `error` or `failed` (`kiro.ts:716-718, 862-874`).
  - All ACP tools therefore land in the `mcp` category. No shell, read, or write mapping is applied.
- Tool result text (`extractAcpToolResult`, `kiro.ts:667-702`): `output` string, then `rawOutput` string, then `extractContent(output ?? rawOutput ?? result)`, then `content[]`. Items of type `content` use the inner `content`. Items of type `diff` render as `diff <path> (<oldLen> -> <newLen> chars)`.
- Params (`formatToolParams`, `kiro.ts:650-661`): `JSON.stringify` of the first present object among `rawInput`, `parameters`, `params`, `arguments`, `input`.

### 5. Quirks and edge cases

- Timestamp thresholds (`parseDateValue`, `kiro.ts:140-159`): numbers `> 0` and `< 1_000_000_000_000` are seconds (`* 1000`). Larger numbers are milliseconds. Numeric strings are parsed the same way. Other strings go through `new Date(str)`.
- Workspace folder decoding (`kiro.ts:170-189`): `-` becomes `+`, `_` becomes `/`, pad to a multiple of 4 with `=`, decode base64 as UTF-8. Accepted only if the result starts with `/`, `~`, `file:`, or a drive letter (`C:\` or `C:/`). Otherwise `undefined`.
- Index file shapes: array, or object with `sessions`, `entries`, or `items` (`kiro.ts:191-201`).
- Loose `*.json` files are included only if not already listed by the index (`kiro.ts:238-240`).
- ACP `tool_call_update` with no prior `tool_call` and no id is dropped (`kiro.ts:843-850`).
- Tool identity mismatch on update is ignored (`kiro.ts:726-728`).
- Persisted envelope keys are case-variant (`AssistantMessage`/`assistantMessage`) and matched via `toLowerCase()` (`kiro.ts:411-414`).
- ACP model lookup order: metadata `selectedModel`/`model`/`modelId`, then `models.currentModelId`, then events `params.model`, then `result.models` (`kiro.ts:627-644`).
- A `session/prompt` id that is a number is stored as a string (`kiro.ts:500, 449-453`).
- Kiro context uses `trimMessages` (keep the last N, guarantee one user message) (`kiro.ts:1168, 1225`). Crush uses a plain tail slice.
- IDE `originalPath` may point to `sessions.json` when the session file is missing (`kiro.ts:964-965`), so context extraction must map it back to `${id}.json` (`kiro.ts:1097-1102`).
- `lines` for both surfaces is declared count, not parsed lines.

### 6. External dependencies

- `node:fs` `existsSync` throughout (`kiro.ts:76, 204, 246, 350, 961`). `fs.promises` `readFile` and `stat` (`kiro.ts:102, 941-966`). Stat fields used: `size`, `birthtime`, `mtime`.
- `Buffer.from(padded, 'base64').toString('utf8')` for workspace folder names (`kiro.ts:174`).
- `readJsonlFile` for ACP events (`kiro.ts:351`). `listSubdirectories`, `findFiles`, `mapConcurrent` from `utils/fs-helpers.js` (`kiro.ts:16, 212, 233, 247, 1065`), not read.
- `matchesCwd` from `utils/slug.js` (`kiro.ts:20`), not read.
- No crypto, sqlite, or child process use.

Related test file found while searching: `src/__tests__/kiro-parser.test.ts`, which calls `parseKiroSessions` and `extractKiroContext` (lines 99, 140, 224). Not read.
