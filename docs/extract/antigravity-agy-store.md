# Antigravity CLI (`agy`) and IDE store: findings (2026-11-14)

All probes read-only (`sqlite3 -readonly`, `protoc --decode_raw`, `ls`), except one live `agy -p` run in
`/tmp/agy-scratch` and two `agy --conversation <id>` opens in a PTY (no prompt sent). Tokens redacted.

## The binary

- `agy` 1.5.6 at `~/.local/bin/agy`. Relevant flags (`agy --help`): `--conversation <id>` resumes a
  conversation by id; `-c/--continue` resumes the most recent; `-i/--prompt-interactive <prompt>` runs an
  initial prompt interactively and continues; `-p/--print` one-shot; `--model`, `--mode
  (accept-edits|auto|plan)`, `--dangerously-skip-permissions`, `--add-dir` (repeatable), `--agent`,
  `--sandbox`, `--effort`, `--project`.
- On exit it prints `Resume with -c (or command below): agy --conversation=<id>`.
- It runs its own language server inside the `agy` process (log: `Starting language server process with
  pid N`, random HTTPS/HTTP ports). No `language_server_* --app_data_dir antigravity` process exists, so
  the IDE live-RPC discovery never sees CLI sessions. CLI discovery has to be offline.
- `agy --conversation <IDE id>` cannot open IDE conversations: `trajectory <id> not found in any store`.
  IDE sessions therefore cannot be resumed natively through `agy`.

## Two stores with the same layout

| Path | IDE `~/.gemini/antigravity/` | CLI `~/.gemini/antigravity-cli/` |
|---|---|---|
| `conversations/<id>.db` (SQLite, `steps`/`gen_metadata`/`trajectory_meta`) | 30 | 500 (cap, see below) |
| `conversations/<id>.pb` (encrypted, legacy) | 10 | 0 |
| `brain/<id>/` (task.md, implementation_plan.md, walkthrough.md, `.resolved*`) | 40 | 500 |
| `conversation_summaries.db` (+ `-wal`, `-shm`) | 561 rows | 568 rows |
| summary proto file | `agyhub_summaries_proto.pb` (561 entries) | `jetbox_summaries_proto.pb` (558 entries) |
| state | `antigravity_state.pbtxt` (onboarding, migrations, last model enum; no sessions) | `jetski_state.pbtxt` |
| prompt history | n/a | `history.jsonl` (`display`, `timestamp`, `workspace`; not written by `-p`) |

Each store's index mirrors the other's conversations: 532 ids appear in both `conversation_summaries.db`
files, while each conversation's files exist in exactly one store. Ownership is therefore decided by
where `conversations/<id>.(db|pb)` or `brain/<id>/` lives, not by index rows. The `source` and
`app_data_dir` columns are not consistent between the two indexes (the IDE index tags 522 rows
`CORTEX_TRAJECTORY_SOURCE_CLI`, the CLI index leaves `source` empty and uses `app_data_dir`).

## Field mapping

`conversation_summaries.db`, table `conversation_summaries` (sample, IDE index, newest first):

```
1108c286-…|Realistic 3D Dog Blender Model|…|442|2026-11-13 20:28:49.114580644+00:00|["file:///home/coder/blender-works"]|CASCADE_RUN_STATUS_IDLE||2134351e-…|antigravity|…
47a0a82f-…|Linux Screen Streaming to Kindle|…|912|2026-11-13 16:37:11.958880614+00:00|["file:///home/coder/kindle-streaming"]|…
84440dcd-…|Nasal Issues Mimicking ADHD Symptoms|…|143|2026-11-13 12:51:10.038000343+00:00||…|outside-of-project|antigravity|…
```

Summary proto files: repeated field 1 = map entry `{1: conversation_id, 2: summary}`. The summary message
is the same one `state.vscdb` stores (base64) and `extractStateSummaryFromProto` already decodes:

| Field | Meaning | Unified session field |
|---|---|---|
| 2.1 | title (equals the first prompt when the conversation has no generated title) | summary |
| 2.2 | step count | lines |
| 2.3 | last modified (Timestamp) | updatedAt |
| 2.7 | created (Timestamp) | createdAt |
| 2.10 | last user input (Timestamp) | (min/max with 3 and 7) |
| 2.9.1 / 2.17.1.1 / 2.17.7 | workspace `file://` URI | cwd |
| 2.17.18 | project id/name (`default-cli-project` for CLI) | none |

Model: not in either index. It appears only inside `gen_metadata` protobufs of the conversation DB
(e.g. `gemini-4-hydrogen`, `MODEL_PLACEHOLDER_M525`) with no stable field; not used for discovery.

Transcript: `conversations/<id>.db` table `steps` holds protobuf `step_payload` per step (types 14, 15,
101, 132, …). The IDE extraction path (live RPC, else brain artifacts) is kept unchanged; CLI
conversations use the same brain-artifact path.

## Live run (2026-11-14 15:50, `agy -p "reply with the word ok"` in `/tmp/agy-scratch`)

Files tied to the CLI run (`ls -la --time-style=full-iso` diff):
`antigravity-cli/conversations/f1019daf-….db`, `antigravity-cli/brain/f1019daf-…/`,
`antigravity-cli/conversation_summaries.db` (row: title empty, preview "reply with the word ok", 2 steps,
`file:///tmp/agy-scratch`, `app_data_dir=antigravity-cli`), `antigravity-cli/jetbox_summaries_proto.pb`.
The IDE store only had its `-shm` touched.

## Retention cap (side effect observed)

`agy` keeps at most 500 conversations. After the live run added the 501st, the next `agy` start
removed the oldest one, `86dcc412-…` ("Passport Image Data Extraction", 2026-08-11): its `.db` and brain
directory are gone, its index row remains. Any new `agy` session evicts the oldest; resuming does not.
