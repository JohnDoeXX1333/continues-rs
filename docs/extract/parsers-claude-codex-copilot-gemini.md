## Answer

All four parsers read local session storage read-only and produce `UnifiedSession[]` for discovery and `SessionContext` for extraction. Claude and Codex honor `options.cwd`. Copilot and Gemini ignore options entirely. Every numeric cap that comes from `cfg.*` (for example `recentMessages`, `task.maxSamples`, `pendingTasks.maxTasks`) is a preset value in `config/index.ts`, which I did not read, so those values are not in this report. Helpers that decide the behavior of the storage layer (`jsonl.ts`, `fs-helpers.ts`, `content.ts`, `tool-summarizer.ts`, `tool-extraction.ts`, `tool-names.ts`, `types/schemas.ts`) were also outside the read scope and are listed under Gaps.

Paths are under `/home/coder/cli-continues/src/parsers/`.

---

## Claude (`claude.ts`)

### 1. Storage
- Root: `CLAUDE_CONFIG_DIR/projects` if the env var is set, else `~/.claude/projects` (`/home/coder/cli-continues/src/parsers/claude.ts:30-32`). No other env var.
- Cwd fast path: `claudeProjectSlugFromCwd` replaces `\` with `/`, removes `:`, then replaces `/` and `.` with `-` (`claude.ts:34-36`). Leading `/` becomes a leading `-`. Used only when `options.cwd` is set (`claude.ts:42-44`).
- Walk: `findFiles(root, {match})` (`claude.ts:46-53`). Recursion default is set in `fs-helpers.ts` (not read).
- Filter: name ends `.jsonl`, does not include `debug`, and matches `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\.jsonl$` case-insensitively (`claude.ts:47-51`). Subagent files (`subagents/agent-*.jsonl`) fail this regex.

### 2. File format
- JSONL, streamed through `scanJsonlHead` or `scanJsonlFile` in discovery and `readJsonlFile` in extraction (`claude.ts:110-114`, `:851`).
- Top-level fields read: `type`, `sessionId`, `cwd`, `gitBranch`, `timestamp`, `snapshot.timestamp`, `uuid`, `parentUuid`, `isMeta`, `isCompactSummary`, `permissionMode`, `version`, `entrypoint`, `userType`, `model` (on the record), `messageId`, `isSnapshotUpdate`, `toolUseResult` (`agentId`, `description`, `prompt`, `outputFile`, `content`, `status`), `operation`, `content` (queue-operation string).
- `message.role`, `message.content` (string or block array), `message.model`, `message.usage.{input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens}` (`claude.ts:806-818`).
- Block types read: `text` (`.text`), `tool_use` (`.id`, `.name`, `.input.{next_action, step_number, estimated_total, purpose, thought, outcome, description}`), `tool_result` (`.tool_use_id`, `.content` as string or `[{text}]`) (`claude.ts:341-376`, `:402-426`).
- Record types handled: `user`, `assistant`, `permission-mode`, `file-history-snapshot` (`snapshot.{messageId, timestamp, cwd, trackedFileBackups}`), `queue-operation` (`claude.ts:749-773`, `:478-530`).
- Schema type `ClaudeMessage` is in `types/schemas.ts` (not read).

### 3. Session discovery (`parseClaudeSessions`, `claude.ts:126-162`)
- Concurrency 16 via `mapConcurrent` (`claude.ts:128`).
- `parseSessionInfo` (`claude.ts:59-121`) walks records and sets, in first-seen order:
  - `sessionId` from first record with `msg.sessionId`; fallback `path.basename(filePath, '.jsonl')` (`claude.ts:82`, `:116-118`).
  - `cwd` from first `msg.cwd` (`claude.ts:83`).
  - `gitBranch` from first `msg.gitBranch`. Default is `''`, not `undefined`, so `branch` can be `''` (`claude.ts:72`, `:84`, `:144`).
  - `firstTimestamp` and `lastTimestamp` by min and max `Date.parse` value, skipping NaN. Timestamp is `msg.timestamp`, else `snapshot.timestamp` (`claude.ts:192-199`).
  - `firstUserMessage`: first `type === 'user'` record whose `message.content` yields text, after `stripClaudeLocalCommandMarkup`, that passes `isRealUserMessage` (`claude.ts:100-105`).
- Lightweight: `scanJsonlHead(filePath, 50, ...)`; stops early once all four of sessionId, cwd, firstUserMessage are set (`claude.ts:106`, `:111`). Non-lightweight: full `scanJsonlFile` (`claude.ts:113`).
- Per-session output (`claude.ts:139-151`):
  - `id` = sessionId; `source` = `'claude'`; `cwd`; `repo` = `extractRepoFromCwd(cwd)` (last two path components joined by `/`, `parser-helpers.ts:17-24`); `branch` = gitBranch.
  - `lines`: lightweight `0`, else `getFileStats` (`claude.ts:134`). `bytes`: `fs.statSync(...).size` in lightweight, else `getFileStats().bytes`.
  - `createdAt`: non-lightweight and `firstTimestamp` present gives that timestamp; otherwise `fileStats.birthtime` (`claude.ts:147`).
  - `updatedAt`: non-lightweight and `lastTimestamp` present gives that timestamp; otherwise `fileStats.mtime` (`claude.ts:148`).
  - `summary` = `cleanSummary(firstUserMessage)` (max 50 chars, `parser-helpers.ts:9-11`) or undefined. No `model` or `gitSha`.
- Skips: parse exceptions (`claude.ts:152-156`); when `options.cwd` is set and `info.cwd` exists but does not match (`claude.ts:131`). No subagent exclusion beyond the filename regex.
- Post-filter: `bytes > 200` (`claude.ts:160`), then sort by `updatedAt` desc, then `limit` slice (`claude.ts:161`). No dedupe by id.

### 4. Context extraction (`extractClaudeContext`, `claude.ts:849-1096`)
- `anthropicMsgs` = messages with array `message.content` (`claude.ts:853-858`). Tool activity comes from `extractAnthropicToolData(anthropicMsgs, cfg)` in `tool-extraction.ts` (not read). Result is `toolSummaries` and `filesModified` (`claude.ts:860`).
- Conversational filter (`claude.ts:898-910`): keep only `user` and `assistant`. Drop `isClaudeMetaMessage` (`isMeta === true`, type `permission-mode`, type `file-history-snapshot`; `claude.ts:177-180`). Drop `isCompactSummary`. If `cfg.agents.claude.separateHumanFromToolResults`, drop user records without `hasHumanTextBlocks` (`claude.ts:168-175`).
- `recentMessages` (`claude.ts:912-927`): content = `stripClaudeLocalCommandMarkup(extractTextFromBlocks(content)).trim()`; skip if empty; role `user` or `assistant` only (no `system`, no `toolCalls`); `timestamp` if finite; `sourceId = uuid`, `sourceParentId = parentUuid`.
- Stripped tags (`claude.ts:182-190`): `local-command-caveat`, `command-name`, `command-message`, `command-args`, `local-command-stdout`.
- `finalMessages = trimMessages(recentMessages, cfg.recentMessages)` (`claude.ts:1060`; balanced tail in `parser-helpers.ts:51-65`).
- Timeline: `kind: 'message'` only, with `sequence`, `role`, `content`, `timestamp`, `sourceId`, `sourceParentId` (`claude.ts:1061-1069`). No tool_call events.
- Session notes (`extractSessionNotes`, `claude.ts:723-844`):
  - `model`: first `msg.model` (`:728-733`), then first assistant `message.model` (`:802-804`).
  - `sourceMetadata`: `permissionMode`, `version`, `entrypoint`, `userType`, `messageGraphSeen` (`:737-747`).
  - `fileHistorySnapshots[]`: `timestamp`, `cwd`, `metadata.{uuid, parentUuid, messageId, snapshotMessageId, isSnapshotUpdate, trackedFileBackupsCount}` (`:749-773`).
  - `bootstrap[]`: user records containing `<local-command-stdout>` or `<command-name>`, type `local_command`, content = stdout || commandMessage || commandName || stripped text, metadata `commandName`, `commandMessage`, `commandArgs` (`:775-792`, `:210-225`).
  - `tokenUsage` input/output summed over assistant records (`:806-811`). `cacheTokens.{creation, read}` created only when either is nonzero (`:813-819`).
  - `reasoning` = `extractThinkingHighlights(anthropicMsgs, cfg.thinking.maxHighlights)` (`:830-831`, in `tool-extraction.ts`).
  - `compactSummary`: last `isCompactSummary` record, truncated to `cfg.compactSummary.maxChars` (`:834-841`).
- Reasoning steps (`claude.ts:865-887`): when `cfg.mcp.thinkingTools.extractReasoning`, tool_use blocks where `isThinkingTool(name)`. Fields: `stepNumber` (`input.step_number`, default 0), `totalSteps` (`input.estimated_total`, default 0), `purpose` (raw), `thought`, `outcome`, `nextAction` (`input.next_action`) with `thought`, `outcome`, `nextAction` truncated to `cfg.mcp.thinkingTools.maxReasoningChars`. Stored in `sessionNotes.reasoningSteps`.
- Pending tasks from thinking tools (`claude.ts:890-893`, `:594-631`): walk backwards; tool names `crash-think-tool`, `must-use-think-tool-crash-crash`, `sequential-thinking`, `think`; `input.next_action` with length > 5; truncate 200 (hard-coded); dedupe; cap `cfg.pendingTasks.maxTasks`.
- Subagents (`claude.ts:929-1027`, gated by `cfg.agents.claude.parseSubagents`):
  - `sessionDir` = path without `.jsonl` (`:932`).
  - Queue ops (`:478-530`): `queue-operation` `content` string. Task-notification tags parsed first. Otherwise JSON with `task_id`, `description`, `task_type`, `status`. Malformed JSON falls back to regex on `"task_id"`, `"description"`, `"task_type"`.
  - Terminal set: queue ops with `operation !== 'enqueue'` or terminal status, plus user/TaskOutput notifications (`:942-951`). Completed set uses `isCompletedTaskStatus`.
  - Unique tasks: enqueue ops, first wins per `task_id` (`:955-960`). Skip when `task_type` set and not `local_agent` (`:967`). Loop cap `cfg.task.maxSamples` (`:965`, `:998`).
  - Path: `resolveSubagentPath` tries `outputFile`, then `subagents/agent-{id}.jsonl`, then `subagents/{id}.jsonl`, then a `readdir` match containing the id (`:449-472`).
  - `extractSubagentResult` (`:551-588`): counts assistant `tool_use` blocks. Last text with length > 50 that is not a termination message is the result. Any termination text sets `killed`. Missing file gives `killed`, null.
  - Termination (`:536-544`): lowercased text includes `out of extra usage`, `rate limit`, or `resets `; or length < 50 and includes `usage` or `limit`.
  - Status: `!text && completed` gives `completed`, else extracted (`:972`). Pushed to `subagentResults` with `result` truncated to `cfg.task.subagentResultChars`. Text also pushed to `reasoning` as `Subagent "<desc>": <text>`.
  - Agent tool results (`:997-1026`, `extractAgentToolResults` `:395-435`): `toolUseResult.agentId`; description from `description`, then first line of `prompt`, then the originating `Agent` tool_use `input.description`. Status via `normalizeSubagentStatus` (`:437-447`): `completed`, `error` (`error`, `failed`, `failure`), `killed` (`killed`, `cancelled`, `canceled`, `timeout`, `timed_out`).
  - Incomplete subagent: `Incomplete subagent: <desc>` pushed to pending if flag and under `maxTasks` (`:989-994`, `:1021-1025`).
- Tool-results directory (`claude.ts:1030-1058`): `{sessionDir}/tool-results`, files only. `externalToolResults[]` gets `{name, sizeBytes, preview}` where preview = first 200 chars with `\n` replaced by space. `reasoning` gets `tool-result: <name> (<KB, 1 decimal> KB)`.
- Chain prefix (`claude.ts:682-718`, gated by `cfg.agents.claude.chainCompactedHistory`):
  - Triggered by `hasCompactionCue` (`:633-645`): any `isCompactSummary`, or regex `continued from a previous conversation|ran out of context|summary below covers|conversation compacted` (case-insensitive) on user or assistant text.
  - Predecessors: `resolvePreviousClaudeSessions` calls `parseClaudeSessions()` with no options, so all projects are scanned. Filter `cwd` equal, exclude self, sort desc, cursor by `createdAt`, cap `chainMaxDepth` (`:658-680`).
  - Header lines `# Previous Session Chain Context`, `## Chained Previous Sessions`; per entry `### N. <id> (<updatedAt ISO[0:16] with T→space>)`, `- **Session file**: \`<safePath>\``, `- **Summary**`, `- **Compact summary**` (`:693-715`). Limit `chainSummaryChars`.
  - Joined to base markdown with `\n\n---\n\n` (`:1084`).
- Return fields: `session`, `recentMessages`, `filesModified`, `pendingTasks`, `toolSummaries`, `sessionNotes`, `timeline`, `markdown` (`:1086-1095`). Pending is deduped and capped at `maxTasks` (`:1070`).

### 5. Quirks and edge cases
- `id` is the record `sessionId`, not the filename. Filename is used only when no record has one.
- `branch` is `''` when no `gitBranch` is found (`claude.ts:72`).
- Lightweight `createdAt` uses `birthtime`, which can be unreliable on some filesystems (`claude.ts:147`).
- Resume predecessor search (`:660`) is not cwd-limited at the scan step, only by filter afterward.
- `prev.updatedAt.toISOString()` (`:704`) throws on an Invalid Date.
- Both `parseSubagents` and `parseToolResultsDir` read siblings of the session file, not the file itself.
- Timestamps: ISO strings via `Date.parse`; NaN skipped in discovery; no unit conversion.

### 6. External dependencies
- Node built-ins: `node:fs` (`existsSync`, `statSync`, `readdirSync` with `withFileTypes`, `readFileSync` for tool-results), `node:path`. `os.homedir()` via `parser-helpers.ts:42-44`.
- No `readline`, `zlib`, `child_process`, or `node:sqlite` directly. Streaming is in `utils/jsonl.ts` (not read).
- Internal helpers not read: `jsonl.ts`, `fs-helpers.ts`, `content.ts`, `tool-extraction.ts`, `slug.ts`, `markdown.ts`, `tool-summarizer.ts`, `config/index.ts`.

---

## Codex (`codex.ts`)

### 1. Storage
- `CODEX_HOME` (or `~/.codex` if unset or empty) is the root (`codex.ts:33`). Sessions at `<root>/sessions` (`:34`) and archived at `<root>/archived_sessions` (`:35`).
- Walk: `findFiles(dir, match)` over both dirs (`codex.ts:43-49`). Recursion default not read.
- Filter: name starts `rollout-` and ends `.jsonl` (`codex.ts:46`). Discovery also requires the name regex in step 3.
- Module limits: `MAX_EXACT_LINE_COUNT_BYTES = 1 MiB`, `MAX_METADATA_SCAN_BYTES = 1 MiB` (`codex.ts:37-38`).

### 2. File format
- JSONL. Top-level fields: `type`, `timestamp`, `message`, `payload`.
- `session_meta` (`payload.{id, timestamp, cwd, git.{repository_url, branch, commit_hash, sha}, source, originator, cli_version, model_provider}`) (`codex.ts:449-466`).
- `turn_context` (`payload.model`) (`:471-473`).
- `compacted` (`payload.message`) (`:475-479`).
- `event_msg` with `payload.type` in `user_message` (`payload.message`), `agent_message` or `assistant_message` (`payload.message`), `task_started`, `task_complete`, `turn_aborted`, `turn_completed` (`payload.{message, turn_id, model_context_window, reason, collaboration_mode_kind, started_at, completed_at, duration_ms}`), `agent_reasoning` (`payload.message`), `token_count` (`payload.info.{total_token_usage, last_token_usage}.{input_tokens, output_tokens, cached_input_tokens, reasoning_output_tokens}`) (`codex.ts:485-525`, `:572-582`).
- `response_item` with `payload.type`: `message` (`payload.role` in `user`, `assistant`, `developer`; `payload.content[]` with `type` in `input_text`, `output_text`, `text`, and `.text`); `function_call` (`name`, `namespace`, `arguments` JSON string, `call_id`); `function_call_output` and `custom_tool_call_output` (`call_id`, `output` string or JSON); `custom_tool_call` (`name`, `input`); `web_search_call` (`action.query`, `action.queries[0]`); `reasoning` (skipped) (`codex.ts:278-290`, `:583-612`, `:382-415`).
- Top-level `message` type with `role` and string `content` (`codex.ts:78-80`).
- Schema types `CodexMessage`, `CodexSessionMeta` in `types/schemas.ts` (not read).

### 3. Session discovery (`parseCodexSessions`, `codex.ts:132-197`)
- Concurrency 16 (`codex.ts:134`).
- Filename parse (`codex.ts:119-127`): regex `rollout-(\d{4})-(\d{2})-(\d{2})T(\d{2})-(\d{2})-(\d{2})-(.+)\.jsonl$`. Filename timestamp = `new Date("YYYY-MM-DDTHH:MM:SSZ")`. `id` = group 7. Non-matching names skipped (`codex.ts:137-138`).
- `parseSessionInfo` (`codex.ts:54-113`): `scanJsonlHead(filePath, 150, ..., {maxBytes: 1 MiB})` (`:61-63`, `:109`). Captures:
  - `meta` = first `type === 'session_meta'` (`:67-69`).
  - `firstUserMessage` = first of: `event_msg.payload.type === 'user_message'` → `payload.message`; top-level `message` with role user and string content; `response_item` payload `message` role `user` with `input_text` parts joined `\n`. The last form skips text beginning `<environment_context>`, `<permissions`, `# AGENTS.md` (`:71-102`).
  - Stop when meta and firstUserMessage are both set (`:104-106`).
- Per-file output (`codex.ts:162-178`):
  - `id` = filename-derived id, not the record `payload.id`.
  - `cwd` = `meta.payload.cwd || ''` (`:148`).
  - `repo` = `extractRepo({gitUrl, cwd})` (`:154`). `gitUrl` = `payload.git.repository_url`.
  - `branch` = `payload.git.branch`. `gitSha` = `payload.git.commit_hash || payload.git.sha` (`:152-153`).
  - `lines` and `bytes`: lightweight or size > 1 MiB gives `{lines:0, bytes}`; else `getFileStats` (`:141-145`).
  - `createdAt` = `payload.timestamp` valid, else `meta.timestamp` valid, else filename timestamp (`:171-174`).
  - `updatedAt` = last record `timestamp` valid (non-lightweight and size ≤ 1 MiB), else `mtime` (`:155-158`, `:175`, `:682-694`).
  - `summary` = `cleanSummary(firstUserMessage)` or undefined (`:160`).
- `options.cwd` filter: `if (options.cwd && cwd && !matchesCwd(cwd, options.cwd)) return null` (`:149`). A session with empty cwd is NOT filtered out.
- Dedupe by id (`codex.ts:186-193`): keep the entry with greater `updatedAt`; strict `<` means first wins on tie.
- Sort by `updatedAt` desc, then `limit` (`codex.ts:195-196`). No bytes or empty-session filter.

### 4. Context extraction (`extractCodexContext`, `codex.ts:535-672`)
- `readAllMessages` = full `readJsonlFile` (`codex.ts:202-204`, `:537`).
- Tool activity: `extractToolData` (`codex.ts:268-420`).
  - First pass (`:276-289`): map `call_id` to output for `function_call_output` and `custom_tool_call_output`, string or `JSON.stringify`.
  - `function_call` with truthy `arguments` (`:298`). Parse failure: logged and skipped (`:377-378`). Name = `namespace + rawName` if rawName does not start with namespace (`:301-303`).
  - `exec_command` or `shell_command` (`:306-324`): `cmd = args.cmd || args.command`. Skipped if empty. `category` = first whitespace token if in `COMMON_SHELL_TOOLS`, else `shell`. `exitCode = extractExitCode(output)`, `errored = exitCode != null && exitCode !== 0`, `stdoutTail = extractStdoutTail(output, 5)`. `isError: errored`. Then `trackShellFileWrites(cmd)`.
  - `write_stdin` (`:325-327`): `chars ?? input ?? data`, summary `stdin: "<truncate 60>"`.
  - `edit_file` or `*__edit_file` (`:328-339`): `path ?? file_path`, fallback `(unknown)`; `code_edit` as diff; `withResult(fileSummary('edit', path), output)`; `isWrite: true` and `filePath` only when path non-empty.
  - `read_mcp_resource`, `list_mcp_resources`, `list_mcp_resource_templates` (`:340-347`): category `mcp-resource`; summary `<name>: <truncate uri || server_label || '(all)', 60>`.
  - `request_user_input` (`:348-352`): category `user-input`, question = truncate(`prompt || message`, 80), data `{category:'ask', question}`.
  - `update_plan` (`:353-354`): category `plan`, `plan: "<truncate explanation, 60>"`.
  - `view_image` (`:355-356`): category `view_image`, `image: <truncate path || url, 60>`.
  - Name starts `mcp__` or includes `-` (`:357-366`): category = name; params = `JSON.stringify(args).slice(0,100)`; result = `output.slice(0,100)`.
  - Else (`:367-376`): category = name; summary `withResult(name(args JSON[0:80]), output)`.
  - `custom_tool_call` (`:383-407`): `apply_patch` files from regex `\*\*\* (?:Add|Update|Delete) File: (.+)` (`:387-388`); summary `patch: <truncate first 3 files joined ', ' or '(patch)', 70>`; data `{category:'edit', filePath: files[0] || '(multiple)', diff: input, diffStats}`; `filePath: files[0]`, `isWrite: true`; `trackFile` each. Other custom tools: `${name}: ${truncate(input, 80)}`.
  - `web_search_call` (`:410-415`): category `web_search`, data `{category:'search', query}`.
- `trackShellFileWrites` (`codex.ts:243-263`), first match wins:
  - `sed\s+-i[^'"]*\s+[^'"]*\s+['"]?([^\s'"]+)`.
  - `>` redirect; rejected if captured text starts with `>` (so `>>` appends are not tracked and fall through).
  - `tee`.
  - `^(mv|cp)\s+.*\s+...` last token.
- Session notes (`extractSessionNotes`, `codex.ts:431-530`): see section 2 for field sources.
  - `sourceMetadata` from `session_meta`: `sessionId`, `sessionTimestamp`, `rolloutTimestamp`, `source`, `originator`, `cliVersion`, `modelProvider`, `gitSha` (`:452-466`).
  - `model`: first `turn_context.payload.model` (`:471-473`).
  - `compactSummary` = `truncate(payload.message, 500)`; last one wins (`:475-479`).
  - `lifecycle[]`: `{type, timestamp: msg.timestamp, message, metadata}`, metadata keys from `extractCodexLifecycleMetadata` (`:696-711`).
  - `reasoning`: up to 5 entries (`reasoning.length < 5`), `agent_reasoning` text length > 20, first segment split on `/[.\n]/`, truncate 200 (`:501-507`).
  - `tokenUsage` = `{input, output}` from `total_token_usage ?? last_token_usage ?? payload`; last `token_count` wins (`:510-517`). `cacheTokens = {creation: 0, read: cached}` only if cached > 0. `thinkingTokens` only if reasoning > 0.
- Conversation messages (`codex.ts:550-612`):
  - `event_msg` `user_message`: content = `payload.message || msg.message || ''` (`:572-576`).
  - `event_msg` `agent_message` or `assistant_message` (`:577-582`).
  - `response_item` user message: `input_text` parts joined `\n`, same three prefix skips (`:585-599`). Assistant: `output_text` or `text` parts joined `\n` (`:600-608`).
  - Skipped: `reasoning` payloads and `developer` role (`:610-611`).
- Source choice (`codex.ts:616-618`): `responseItemEntries` if it contains any user or assistant entry; else `eventMsgEntries`.
- Trim (`codex.ts:622-641`): `tail = slice(-recentMessages)`. If the tail has a user, or the list is short, use tail. Else `slice(lastUserIdx, lastUserIdx + recentMessages)`, which is the last user onward, not a tail.
- Timeline (`codex.ts:647`, `:729-763`): built from trimmed messages plus ALL lifecycle events (lifecycle events are not trimmed). Message timestamps dropped if non-finite. Sort by timestamp (missing = 0), then kind order (`message` 0, `lifecycle` 1, `reasoning` 2, `tool_call` 3, `tool_result` 4, `metadata` 5, `warning` 6, else 99), then original index. `sequence` reassigned.
- `pendingTasks` always `[]` (`codex.ts:541`). `session` returned unchanged (no model update).

### 5. Quirks and edge cases
- Discovery `firstUserMessage` (any form, earliest in file, `:71-102`) differs from extraction source selection (`response_item` preferred, `:616-618`). Summary can disagree with first message shown in context.
- Discovery `id` is from the filename, not `payload.id`.
- Lifecycle `timestamp` uses `parseValidDate`, but user and assistant messages use `new Date(msg.timestamp)` (`codex.ts:575`, `:598`), which can be Invalid Date. The timeline builder drops those (`codex.ts:738`).
- Discovery reads only the first 150 lines and first 1 MiB. Files over 1 MiB get `lines: 0` and `updatedAt = mtime` (`:143-145`, `:156-157`).
- A session with empty `cwd` is never excluded by the cwd filter (`:149`).
- Dedupe keeps the newest `updatedAt` per id across rollout and archived copies (`:186-193`).

### 6. External dependencies
- Node built-ins: `node:fs` (`statSync`), `node:path`. No `readline` in this file (streaming is in `utils/jsonl.ts`).
- Env: `CODEX_HOME` only.
- Internal not read: `utils/diff.ts` (`countDiffStats`, `extractStdoutTail`), `utils/tool-summarizer.ts` (`extractExitCode`, `fileSummary`, `mcpSummary`, `SummaryCollector`, `searchSummary`, `shellSummary`, `truncate`, `withResult`), `utils/slug.ts` (`matchesCwd`), `utils/content.ts` (`extractRepoFromGitUrl`, via `extractRepo`).

---

## Copilot (`copilot.ts`)

### 1. Storage
- Root: `COPILOT_HOME` (trimmed) or `~/.copilot` (`copilot.ts:44-47`). Sessions at `<root>/session-state` (`:49-51`).
- Walk: `listSubdirectories(sessionsDir)` filtered to dirs containing `workspace.yaml` (`copilot.ts:56-60`). Only direct children of `session-state`. `listSubdirectories` implementation not read.
- Per session: `workspace.yaml` (required) and `events.jsonl` (optional).

### 2. File format
- `workspace.yaml`: YAML parsed with the `yaml` npm package (`copilot.ts:3`, `:65-73`). Fields read: `id`, `cwd`, `repository`, `branch`, `created_at`, `updated_at`, `summary`. Type `CopilotWorkspace` in `types/schemas.ts` (not read).
- `events.jsonl`: JSONL, each line typed by top-level `type` and `timestamp`, `id`, `parentId`, `data`.
  - `user.message`: `data.content`, `data.transformedContent`.
  - `assistant.message`: `data.content`, `data.toolRequests[]` with `name`, `id`, `args`, `arguments`.
  - `tool.execution_start`: `data.toolCallId`, `data.toolName`, `data.arguments`.
  - `tool.execution_complete`: `data.toolCallId`, `data.success`, `data.result` with `content`, `detailedContent`, `contents[].text`.
  - Model: `data.selectedModel` (preferred), `data.currentModel` (`copilot.ts:84-105`).
- `CopilotEvent` type in `types/schemas.ts` (not read).

### 3. Session discovery (`parseCopilotSessions`, `copilot.ts:110-153`)
- Takes no options: `cwd` filter, `limit`, and `lightweight` are all ignored. Sequential loop, no concurrency.
- Per dir (`copilot.ts:114-150`):
  - `workspace` parse; null skips.
  - `lines`, `bytes`: `getFileStats(events.jsonl)` if present, else `{0, 0}` (`:122-123`).
  - `model` = `extractModel` (`:84-105`). Scan up to 1 MiB. First `selectedModel` returns early; else latest `currentModel` seen.
  - `lastEventTimestamp` = `extractLastEventTimestamp` (`:680-713`). Returns undefined if file > 1 MiB (`:695-697`); else last event with valid `timestamp`.
- Summary (`copilot.ts:127-130`): `workspace.summary || ''`; if it starts with `|`, strip the leading `|` plus optional newline, take first line. Then `summary.slice(0, 60)` (`:143`).
- Per-session output (`copilot.ts:132-145`):
  - `id` = `workspace.id`; `cwd` = `workspace.cwd`; `repo` = `workspace.repository` (raw, not owner/repo derived); `branch` = `workspace.branch`.
  - `createdAt` = `new Date(workspace.created_at)`; `updatedAt` = `lastEventTimestamp ?? new Date(workspace.updated_at)` (`:141`).
  - `originalPath` = session directory, not the events file path (`:142`).
  - `source` = `'copilot'`; `model`; no `gitSha`.
- Post-filter: `bytes > 0`, then sort by `updatedAt` desc (`:152`). No limit.

### 4. Context extraction (`extractCopilotContext`, `copilot.ts:158-373`)
- Events: `readJsonlFile(<dir>/events.jsonl)` (`:163-164`).
- Message pass (`copilot.ts:173-215`):
  - `user.message`: content = `data.content || data.transformedContent || ''`; role user; `timestamp = new Date(event.timestamp)`; `sourceId = event.id`; `sourceParentId = event.parentId ?? undefined`.
  - `assistant.message`: content = `data.content || ''`; toolCalls = `toolRequests.map(t => ({name, arguments: getCopilotToolArguments(t)}))`. Arguments merge `t.args` then `t.arguments` (later wins) (`:644-649`). If content, role assistant with content (string or `JSON.stringify`). Else if toolRequests, content `[Used tools: a, b]`.
- Fallback (`copilot.ts:218-229`): if no messages and `session.summary`, synthesize user (summary, `createdAt`) and assistant `[Session worked on: <summary>]` (`updatedAt`). These have no `sourceId`, so the timeline does not include them.
- Trim: `trimMessages(recentMessages, cfg.recentMessages)` (`:234`; `parser-helpers.ts:51-65`).
- Timeline (`copilot.ts:241-349`): anchored by id. `trimmedIds` = trimmed `sourceId`s.
  - `user.message`: emitted only if id in trimmedIds. `kind: 'message'`, role user.
  - `assistant.message`: emitted only if id in trimmedIds. Content message, or `[Used tools: ...]`. Then one `tool_call` per `toolRequest`: `sourceId = toolRequest.id` or `${event.id}:toolRequest:${index}`, `sourceParentId = event.id`, `toolName`, `arguments` (`:297-308`).
  - `tool.execution_start`: emitted only if `parentId` in trimmedIds and `toolName` set. Maps `event.id` to `toolName` (`:310-328`). Fields: `toolCallId`, `arguments` normalized.
  - `tool.execution_complete`: emitted only if `parentId` was an emitted start. `tool_result` with `toolName` from start, `toolCallId`, `status` = `'success'` or `'error'` from boolean `success`, `result` = `resultText ?? resultDetail` (`:329-347`).
- Tool summaries: `extractCopilotToolSummaries` (`copilot.ts:379-412`). Per invocation from `mergeCopilotToolInvocations`:
  - `category = classifyToolName(name)` (`types/tool-names.ts`, not read). Skip if falsy.
  - `filePath = args.path || args.file_path`.
  - `isWrite = (category === 'write' || category === 'edit') && filePath`.
  - `isError = success === false || (shell && errored)`.
  - `summary` by category (`:566-604`): shell → `shellSummary(command || cmd, resultText)`; read → `fileSummary('read')`; write/edit → `withResult(fileSummary, resultText)`; grep → `grepSummary(pattern || query, filePath)`; glob → `globSummary`; search → `searchSummary(query)`; fetch → `fetchSummary(url)`; task → `task "<truncate 60>"`; ask → `ask "<truncate 80>"`; default → `mcpSummary(name, args JSON[0:100], resultText)`.
- Structured data by category (`buildCopilotSampleData`, `copilot.ts:415-489`):
  - shell: `command` (`command || cmd`), `exitCode` from `extractExitCode(resultDetail || resultText)`, `stdoutTail` = `truncate(resultText, 500)`, `errored`, `errorMessage` = `truncate(output, 200)` when errored.
  - read: `filePath`. write and edit: `filePath`, `errorMessage` when errored.
  - grep: `pattern` (`pattern || query`), `targetPath`. glob: `pattern` (`pattern || fp`).
  - search: `query`, `resultPreview` = `truncate(resultText, 100)`. fetch: `url`, `resultPreview` 100.
  - task: `description`, `resultSummary` 100. ask: `question` `.slice(0,80)`.
  - default: `{category:'mcp', toolName, params: JSON[0:100], result: truncate 100}`.
- `mergeCopilotToolInvocations` (`copilot.ts:491-549`):
  - Planned: each `assistant.message` toolRequest, name `|| 'unknown'`, order counter.
  - `tool.execution_start` needs `toolCallId` and `toolName`; stored by id.
  - `tool.execution_complete` needs `toolCallId` and a stored start; otherwise skipped (`:522-525`).
  - Matching (`:551-564`): planned candidate with `resultText === undefined`, same name, and `stableStringify(args)` equal. Fallback: same name, unmatched. If matched, copy `success`, `resultText`, `resultDetail`, and args if planned args were empty. Else push to executionOnly.
  - Final sort by `order`.
- `extractCopilotResult` (`copilot.ts:606-622`): string gives `resultText`. Object: `content` string gives `resultText`, else joined `contents[].text` gives `resultText`. `detailedContent` gives `resultDetail`, else same joined contents text.
- `stableStringify` (`:662-673`): sorted keys via `localeCompare`.
- Return (`copilot.ts:364-372`): no `sessionNotes` (undefined), `pendingTasks` `[]`, no reasoning, no token usage. `session` unchanged.

### 5. Quirks and edge cases
- `repo` is the raw `workspace.repository` value, not derived from cwd or URL.
- `createdAt` is `new Date(undefined)` (Invalid Date) if `created_at` is missing; no validation.
- Events size cap for timestamp is 1 MiB, and model scan is 1 MiB. Over that cap, `updatedAt` falls back to `workspace.updated_at`.
- Summary synthesized from workspace (`copilot.ts:218-229`) is not in the timeline.
- Matching quirk: a planned invocation counts as matched only when `resultText` is set. If a completion has no text, the planned slot stays open and can match a later same-name completion.
- `mergeCopilotToolInvocations` drops completions whose start was missing (`:524-525`).

### 6. External dependencies
- Node built-ins: `node:fs` (`existsSync`, `readFileSync`, `statSync`), `node:path`.
- npm: `yaml` (`YAML.parse`, `copilot.ts:3`, `:68`). This is the only parser with a non-built-in YAML dependency.
- Env: `COPILOT_HOME`.
- Internal not read: `utils/fs-helpers.ts` (`listSubdirectories`), `utils/jsonl.ts` (`getFileStats`, `readJsonlFile`, `scanJsonlFile`), `types/tool-names.ts` (`classifyToolName`), `utils/tool-summarizer.ts`.

---

## Gemini (`gemini.ts`)

### 1. Storage
- Home: `GEMINI_CLI_HOME` or `os.homedir()` (`gemini.ts:25`). Unlike `CODEX_HOME`, this is the parent of `.gemini`.
- Derived: `<home>/.gemini/tmp` (`GEMINI_BASE_DIR`, `:26`); `<home>/.gemini/sessions` (`GEMINI_LEGACY_DIR`, `:27`); `<home>/.gemini/projects.json` (`GEMINI_PROJECTS_PATH`, `:28`).
- Walk (`gemini.ts:43-73`):
  - Current: each subdir of `tmp` except `bin` (`:50`), then `<project>/chats` with `findFiles(..., {recursive: false})`. Match: name ends `.jsonl`, or starts `session-` and ends `.json` (`:52-58`).
  - Legacy: `<home>/.gemini/sessions` with `recursive: false`, match name ends `.json` (`:63-70`).
- `projects.json` (`gemini.ts:75-85`): `projects` object is `cwd → projectId`, inverted to `projectId → cwd`. Error gives empty map.

### 2. File format
- Two formats:
  - JSONL (`.jsonl`) streamed with `readline` (`gemini.ts:126-181`). Records are one of:
    - `{$set: {...}}`: merge into session state (`:146-149`).
    - `{$rewindTo: "<id>"}`: truncate messages to the last message with that id, removing that message and later ones (`:151-162`, `findRewindIndex` `:117-124`).
    - Message record: validated with `GeminiMessageSchema.safeParse` (`:103-108`). Same `id` replaces in place; otherwise appended.
    - Any other record: `Object.assign(sessionState, record)` (`:180`), so `sessionId`, `projectHash`, `startTime`, `lastUpdated`, `summary`, `directories` come from here.
  - JSON (legacy and `session-*.json`): whole file, `JSON.parse`, then `GeminiSessionSchema.safeParse` (`:222-224`).
- Message fields read: `id`, `type` (`user`, `gemini`, `info`, `warning`, `error`), `timestamp`, `content` (string or `[{text, type}]`), `model`, `tokens.{input, output, cached, thoughts}`, `thoughts[].{subject, description}`, `toolCalls[].{id, name, args, status, result[0].functionResponse.response.{output, error}, resultDisplay (string or {filePath, fileDiff, newContent, originalContent, diffStat.{model_added_lines, model_removed_lines}, isNewFile}), timestamp}`.
- Session fields read: `sessionId`, `projectHash`, `startTime`, `lastUpdated`, `summary`, `directories[]`, `messages[]`.
- Types `GeminiMessage`, `GeminiSession` and schemas in `types/schemas.ts` (not read). Zod stripping behavior for unknown keys is therefore unknown.

### 3. Session discovery (`parseGeminiSessions`, `gemini.ts:519-558`)
- Takes no options. No `cwd` filter, no `limit`, no `lightweight` mode.
- Per file (`gemini.ts:524-552`): `parseSessionFile`; skip if null or no `sessionId`.
  - `firstUserMessage` = first `user` message with truthy content, extracted text (`:283-290`).
  - `summary = cleanSummary(session.summary || firstUserMessage)` (`:530`).
  - `bytes` = `fs.promises.stat(...).size`. `lines` = `countFileLines` (`:87-101`): every line, including empty ones, counted (no trim).
  - `cwd` = `getSessionDirectory` (`:110-115`): first non-empty `directories[]` entry; else `projectDirectories.get(projectHash)`; else `inferGeminiCwdFromToolPaths` (first absolute `resultDisplay.filePath`, `args.file_path` or `args.path`, returns its `dirname`) (`:269-278`); else `''`.
- Per-session output (`gemini.ts:536-547`): `id` = `sessionId`; `source` = `'gemini'`; `repo: ''` (always); `createdAt` = `new Date(startTime)`; `updatedAt` = `new Date(lastUpdated)`; `originalPath` = file path; `summary`. No `branch`, no `model`, no `lines` from events.
- Post-filter: keep only non-empty `summary`, sort by `updatedAt` desc (`:555-557`).
- No dedupe by id.

### 4. Context extraction (`extractGeminiContext`, `gemini.ts:563-712`)
- `parseSessionFile(originalPath)` (`:565`). Null gives empty context (`:574`, `sessionNotes` undefined).
- Tool activity: `extractToolData` (`gemini.ts:295-456`). Only `gemini` messages with `toolCalls`. `category = classifyToolName(name)` (not read); null category skipped (`:307`). `isError` = status exists and lowercased status not in `['ok','success','completed']` (`:311`).
  - `write` (`:314-343`): diffStat from `display.diffStat.model_added_lines` and `model_removed_lines` (default 0), else `+`/`-` line count in `fileDiff`. `isNewFile = display.isNewFile ?? false`. Summary `fileSummary('write', fp, diffStat, isNewFile)`. Data `{category, filePath, isNewFile, diff, diffStats}`. `filePath`, `isWrite: true`, `isError`.
  - `read` (`:344-351`): `fileSummary('read', fp)`; `trackFile(fp)` if non-empty.
  - `shell` (`:352-360`): `cmd = args.command || args.cmd`; output = `resultStr`; `stdoutTail = output.slice(-500)` (tail, not head).
  - `edit` (`:361-388`): same diffStat logic without `isNewFile`. `isWrite: true`.
  - `grep` (`:389-396`): `grep "<truncate 40>"`; data `pattern`, `targetPath`.
  - `glob` (`:397-404`): `glob <truncate 50>`.
  - `search` (`:405-410`): `search "<truncate 50>"`.
  - `fetch` (`:411-420`): `fetch <truncate 60>`; `resultPreview` = `slice(0,100)`.
  - `task` (`:421-429`): desc = `description || prompt`; `agentType = subagent_type`; summary `task "<truncate 60>"` plus ` (<agentType>)`.
  - `ask` (`:430-437`): question = `question || prompt`, truncate 80, summary `ask: "..."`.
  - default/mcp (`:438-450`): `argsStr = JSON.stringify(args).slice(0,100)`; `mcpSummary(name, argsStr, resultStr)`.
  - Result text (`:254-257`): `result[0].functionResponse.response.output` or `.error`, else `resultDisplay` text (`fileDiff || newContent || originalContent`).
- Session notes (`extractSessionNotes`, `gemini.ts:461-514`):
  - `model`: first `gemini` message `model`.
  - `tokenUsage`: sums of `tokens.input` and `tokens.output`.
  - `cacheTokens.read` += `tokens.cached` (creation stays 0).
  - `thinkingTokens` += `tokens.thoughts`.
  - `reasoningSteps[]` (cap 10): from `thoughts`, text = `description || subject`, length > 10, truncate 200. Fields `stepNumber`, `totalSteps` (backfilled to final count), `purpose: 'analysis'`, `thought`, `outcome: ''`, `nextAction: ''`.
- Pending tasks (`gemini.ts:580-599`): from `gemini` thoughts, cap 5. Lowercased subject or description matched against `todo`, `next`, `remaining`, `need to` (subject), `need to`, `next step` (description). Task text = original `subject || description`.
- Messages (`gemini.ts:601-684`):
  - `user`: content via `extractGeminiContent`; pushed even if empty; `sourceId = msg.id`. Timeline `message` user.
  - `gemini`: text non-empty gives assistant message (no `toolCalls` attached). Else with `toolCalls`, `[Used tools: a, b]` with `toolCalls[]` `{id, name, arguments: args, result, success}`. Timeline: assistant message if text; then one `tool_call` per tool with `toolCallId`, `toolName`, `status` (raw string), `arguments`, `result`, `filePaths: [fp]`, timestamp `toolCall.timestamp ?? msg.timestamp`.
  - `info`, `warning`, `error`: role `system` message if content non-empty. Timeline kind `metadata` for `info`, else `warning` with `status = msg.type`.
- Trim: `recentMessages.slice(-recentMessages N)` (`:688`). Simple tail, no user-retention logic. Timeline is not trimmed.
- Session returned with `model` = `sessionNotes.model` if set (`:703`).
- Pending always from `thoughts`, not from subagent or task data.

### 5. Quirks and edge cases
- Rewind semantics (`:151-162`): the message whose id equals `$rewindTo` is removed (`index >= rewindIndex`), not kept.
- Duplicate message id updates in place (`:166-170`), keeping original position.
- Non-message records merge into session state (`:180`), so unrelated JSON keys also become session fields.
- `repo` always `''` (`:540`).
- Discovery sessions without summary are filtered out (`:556`), which hides auth-only sessions.
- `inferGeminiCwdFromToolPaths` uses the first absolute path found, which can be a file outside the project.
- `isError` is false when status is missing (`:311`).
- `startTime` and `lastUpdated` are passed to `new Date` unvalidated.
- `countFileLines` counts lines in legacy JSON files too, so `lines` is the physical line count for JSON.

### 6. External dependencies
- Node built-ins: `node:fs` (`createReadStream`, `promises.readFile`, `promises.stat`, `existsSync`), `node:path`, `node:readline` (`createInterface` with `crlfDelay: Infinity`, `for await` over lines, `close` in `finally`, `gemini.ts:88-100`, `:128-185`).
- Env: `GEMINI_CLI_HOME`.
- Zod: `GeminiMessageSchema`, `GeminiSessionSchema` from `types/schemas.ts` (`gemini.ts:17`, `:104`, `:187`, `:223`). Rules not read.
- Internal not read: `utils/content.ts` (`extractTextFromBlocks`), `utils/fs-helpers.ts` (`findFiles`, `listSubdirectories`), `types/tool-names.ts` (`classifyToolName`), `utils/tool-summarizer.ts`.

---

## Gaps (not read, affect the port)
- `src/utils/jsonl.ts`: `scanJsonlHead`, `scanJsonlFile` (`maxBytes` truncation and behavior mid-line), `readJsonlFile` (malformed-line handling), `getFileStats` (what counts as a line).
- `src/utils/fs-helpers.ts`: `findFiles` recursion default and `listSubdirectories`.
- `src/utils/tool-summarizer.ts`: `SummaryCollector.add`, `trackFile`, `getFilesModified`, `truncate`, `extractExitCode`, and the summary formatters.
- `src/utils/tool-extraction.ts`: `extractAnthropicToolData`, `extractThinkingHighlights`, `isThinkingTool`.
- `src/utils/content.ts`: `isRealUserMessage`, `extractTextFromBlocks`, `extractRepoFromGitUrl`.
- `src/utils/diff.ts`, `src/utils/slug.ts` (`matchesCwd`), `src/types/tool-names.ts` (`classifyToolName` table), `src/types/schemas.ts` (Zod schemas for Gemini and Claude, `CodexMessage`, `CopilotEvent`).
- `src/config/index.ts`: preset values for `recentMessages`, `task.maxSamples`, `task.subagentResultChars`, `pendingTasks.maxTasks`, `chainMaxDepth`, `chainSummaryChars`, `compactSummary.maxChars`, `thinking.maxHighlights`, `mcp.thinkingTools.maxReasoningChars`, and the `agents.claude` flags.
