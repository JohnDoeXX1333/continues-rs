# Mistral Vibe store: findings (2026-12-09)

Read-only probes of `vibe` 3.2.1 (`~/.local/bin/vibe`, a Python launcher for the `mistral-vibe` uv tool)
and its 30 local sessions. One live check opened an existing session without sending a prompt.

## The binary

- `vibe --resume <SESSION_ID>` resumes a session (without an id it shows a picker); `-c/--continue`
  resumes the folder's most recent. `vibe [INITIAL_PROMPT]` starts an interactive session with a prompt;
  `-p/--prompt` is headless.
- Flags used by the handoff mapper (`vibe --help`): `--auto-approve` (alias `--yolo`),
  `--approval-policy <ask|accept-edits|smart-approve|auto-approve>`, `--model <ALIAS>`, `--add-dir`
  (repeatable), `--agent <NAME>`, `--workdir <CWD>`.
- Home: `$VIBE_HOME`, default `~/.vibe` (`vibe/utils/vibe_home.py`); sessions in
  `$VIBE_HOME/logs/session` (`vibe/core/paths/_vibe_home.py`).

## Layout

`$VIBE_HOME/logs/session/unified/<session-id>/` (store format `mistral.vibe.unified-session-store/v1`):

| File | Content |
|---|---|
| `meta.json` | `session_id`, `start_time`, `end_time` (ISO, 6 fraction digits, `+00:00`), `environment.working_directory`, `origin_directory`, `git_branch`, `git_commit`, `title`, `config.active_model`, `parent_session_id` |
| `listing-summary.json` | `entry.session`: `title`, `preview` (first prompt), `createdAt`/`updatedAt` (ms), `tokenUsage` (`inputTokens`, `outputTokens`, `cachedInputTokens`, `totalTokens`) |
| `CURRENT` | `generation`, `snapshot_sequence`, `store_format` |
| `generations/<gen>/manifest.json` | `projection_state.chunks` (sha256 names, in order), `recovery_journal_segment.path` and `first_sequence`, `snapshot_sequence` |
| `chunks/<sha256>.json` | JSON arrays. Projection chunks hold the history entries; other chunks hold runtime state |
| `journal/<first-seq>.jsonl` | records `{sequence, type, payload}`; `projection_delta` payloads carry `delta[]` ops |

Other entries next to the session directories (`.vibe-meta-*.lock`) are not sessions.

## History entries (5126 across the 30 sessions)

| `type` | Count | Fields used |
|---|---|---|
| `message` | 339 | `role` (`user`/`assistant`), `content[]` text parts, `createdAt` (ms). A skill invocation adds a second text part starting with `<skill_content`, which is dropped |
| `effect` | 1481 | `detail.toolName`, `detail.input`, `state.display.success`, `state.output.structured_content` |
| `reasoning` | 912 | `text` |
| `notice` | 2360 | hook start/finish, ignored |
| `checkpoint` | 34 | agent changes, ignored |

Tools seen: `file_system.bash` (1318; input `command`, output `returncode`, `stdout`, `stderr`),
`file_system.read_file` (`path`), `file_system.edit` (`file_path`, `old_string`, `new_string`),
`file_system.write_file` (`path`, `content`; output `file_existed`), `process.start` (`command`),
`process.output`, `process.list`, `vibe.todo` (`todos[]` with `content`, `status`), `self.sleep`,
`self.wait`.

## Journal deltas

`projection_delta` ops across all journals: `append_entry` 2631, `set_envelope` 4216, `replace_entry` 622,
`remove_entry` 13. A snapshot (`generations/<gen>`) folds everything up to `snapshot_sequence` into the
projection chunks; the segment named in the manifest holds later records. All 30 local sessions were
quiescent (no entries after the snapshot), so that path is covered by `tools/fixtures/vibe-home.mjs`.

## Not verified

- `parent_session_id` (subagent sessions): none exist locally, so child sessions are listed like any other.
- `git_branch`/`git_commit` are null in all 30 sessions; `branch` is mapped, `git_commit` is not.
