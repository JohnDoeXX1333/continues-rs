/**
 * Synthetic HOME for the Cline / Roo Code / Kilo Code parsers (no local Roo or Kilo data on this machine).
 * Shapes follow ~/cli-continues/src/__tests__/cline-parser.test.ts and the real Cline tasks under ~/.cline/data.
 *
 *   node tools/fixtures/cline-family.mjs <empty-dir>
 */
import * as fs from 'node:fs';
import * as path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const home = process.argv[2];
if (!home) throw new Error('usage: cline-family.mjs <dir>');
fs.mkdirSync(home, { recursive: true });

const T0 = Date.parse('2026-04-16T10:00:00.000Z');
const w = (p, v) => {
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, typeof v === 'string' ? v : JSON.stringify(v, null, 2));
};
const gs = (app) => path.join(home, '.config', app, 'User', 'globalStorage');
const task = (root, id) => path.join(root, 'tasks', id);

// ── Roo Code (VS Code): cumulative totals, streaming partials, JSON tool asks, api history with tools ──
const roo = path.join(gs('Code'), 'rooveterinaryinc.roo-cline');
{
  const dir = task(roo, 'roo-1');
  w(path.join(dir, 'ui_messages.json'), [
    { ts: T0, type: 'say', say: 'text', text: 'Refactor the auth module and add tests' },
    { ts: T0 + 1000, type: 'say', say: 'api_req_started', text: JSON.stringify({ tokensIn: 10, tokensOut: 5, totalTokensIn: 100, totalTokensOut: 50, totalCacheReads: 7, cwd: '/home/dev/projects/auth-svc' }) },
    { ts: T0 + 2000, type: 'say', say: 'reasoning', reasoning: 'Thinking about how the auth flow is wired together.' },
    { ts: T0 + 3000, type: 'say', say: 'text', text: 'Looking', partial: true },
    { ts: T0 + 3100, type: 'say', say: 'text', text: 'Looking at the module', partial: true },
    { ts: T0 + 3200, type: 'say', say: 'text', text: 'Looking at the module now.', partial: false },
    { ts: T0 + 4000, type: 'ask', ask: 'tool', text: JSON.stringify({ tool: 'editedExistingFile', path: 'src/auth.ts' }) },
    { ts: T0 + 4500, type: 'say', say: 'tool', text: '<read_file><path>src/util.ts</path></read_file>' },
    { ts: T0 + 5000, type: 'say', say: 'api_req_started', text: JSON.stringify({ tokensIn: 20, tokensOut: 8, totalTokensIn: 220, totalTokensOut: 90 }) },
    { ts: T0 + 6000, type: 'say', say: 'user_feedback', text: 'Also keep the old API working.' },
    { ts: T0 + 7000, type: 'ask', ask: 'completion_result', text: 'Done.\n- [ ] Add integration tests\nTODO: update docs\nnext steps: release' },
  ]);
  w(path.join(dir, 'api_conversation_history.json'), [
    { role: 'user', content: [{ type: 'text', text: '<task>Refactor the auth module</task>\n<environment_details>\nCurrent Working Directory (/home/dev/projects/auth-svc)\n</environment_details>' }], ts: T0 },
    { role: 'assistant', content: [{ type: 'thinking', thinking: 'Plan: read files then edit them carefully.' }, { type: 'text', text: 'Reading.' }, { type: 'tool_use', id: 't1', name: 'read_file', input: { path: 'src/auth.ts' } }], ts: T0 + 1000, modelInfo: { modelId: 'claude-sonnet-4-5', providerId: 'anthropic' } },
    { role: 'user', content: [{ type: 'tool_result', tool_use_id: 't1', content: [{ type: 'text', text: 'export function login() {}' }] }], ts: T0 + 1500 },
    { role: 'assistant', content: [{ type: 'tool_use', id: 't2', name: 'execute_command', input: { command: 'npm test' } }, { type: 'tool_use', id: 't3', name: 'apply_diff', input: { path: 'src/auth.ts', diff: '...' } }, { type: 'tool_use', id: 't4', name: 'search_files', input: { regex: 'login', path: 'src' } }, { type: 'tool_use', id: 't5', name: 'list_files', input: { recursive: 'true' } }, { type: 'tool_use', id: 't6', name: 'use_mcp_tool', input: { server_name: 'gh', tool_name: 'issues', arguments: '{"q":1}' } }, { type: 'tool_use', id: 't7', name: 'write_to_file', input: { path: 'src/new.ts', content: 'x' } }], ts: T0 + 2000 },
    { role: 'user', content: [{ type: 'tool_result', tool_use_id: 't2', content: 'Tests failed\nexit code: 1', is_error: true }, { type: 'tool_result', tool_use_id: 't3', content: 'ok' }, { type: 'tool_result', tool_use_id: 't6', content: 'x'.repeat(700) }], ts: T0 + 2500 },
    { role: 'assistant', content: 'All done with the refactor.', ts: T0 + 3000 },
  ]);
  w(path.join(dir, 'task_metadata.json'), {
    files_in_context: [
      { path: 'src/auth.ts', record_source: 'cline_edited' },
      { path: 'src/read-only.ts', record_source: 'read_tool' },
      { path: 'src/user.ts', record_source: 'read_tool', user_edit_date: T0 },
    ],
    model_usage: [{ model_id: 'claude-opus-4', model_provider_id: 'anthropic', mode: 'act' }],
  });
}
{
  // Roo task with only api history (ui missing) and incremental usage via api metrics
  const dir = task(roo, 'roo-2-api-only');
  w(path.join(dir, 'api_conversation_history.json'), [
    { role: 'user', content: 'Fix the flaky date test\n<environment_details>cwd: /srv/app</environment_details>', ts: T0 + 60000 },
    { role: 'assistant', content: [{ type: 'text', text: 'Next step: pin the timezone.' }], ts: T0 + 61000, metrics: { tokens: { prompt: 11, completion: 22, cached: 3 } } },
  ]);
}
{
  // Roo task: ui JSON broken (warning), api empty, history file provides task + tokens
  const dir = task(roo, 'roo-3-broken');
  w(path.join(dir, 'ui_messages.json'), '{not json');
  w(path.join(dir, 'history_item.json'), { id: 'roo-3-broken', ts: T0 + 120000, task: 'Investigate memory leak in worker pool', tokensIn: 5, cacheReads: 2, cwdOnTaskInitialization: 'C:\\Users\\dev\\repo', modelId: 'gpt-5', status: 'completed' });
}
w(path.join(roo, 'state', 'taskHistory.json'), [
  { id: 'roo-1', ts: T0 + 7000, task: 'Refactor auth', tokensIn: 300, tokensOut: 120, cacheWrites: 4, cacheReads: 9, cwdOnTaskInitialization: '/home/dev/projects/auth-svc', modelId: 'claude-sonnet-4-5', mode: 'code' },
]);

// Roo on Cursor with an incremental-only usage task and _index.json history (object form)
const rooCursor = path.join(gs('Cursor'), 'roo-code.roo-cline');
{
  const dir = task(rooCursor, 'roo-cursor-1');
  w(path.join(dir, 'ui_messages.json'), [
    { ts: T0 + 200000, type: 'say', say: 'text', text: 'Add a dark mode toggle' },
    { ts: T0 + 201000, type: 'say', say: 'api_req_started', text: JSON.stringify({ tokensIn: 3, tokensOut: 4, cacheWrites: 1 }) },
    { ts: T0 + 202000, type: 'say', say: 'api_req_finished', text: JSON.stringify({ tokensIn: 6, tokensOut: 1 }) },
    { ts: T0 + 203000, type: 'say', say: 'completion_result', text: 'Toggle added.', modelInfo: { modelId: 'roo-model-x' } },
  ]);
}
w(path.join(rooCursor, 'tasks', '_index.json'), { taskHistory: [{ id: 'roo-cursor-1', modelId: '' }] });

// ── Cline via custom storage (JSONC settings) + JetBrains + remote server ──
const custom = path.join(home, 'custom-cline-store');
w(path.join(home, '.config', 'Code', 'User', 'settings.json'), `{
  // custom storage for cline
  "cline.customStoragePath": "~/custom-cline-store", /* block */
  "editor.fontSize": 13,
}`);
{
  const dir = task(custom, '1761000000000');
  w(path.join(dir, 'ui_messages.json'), [
    { ts: T0 + 300000, type: 'say', say: 'task', text: 'Write a CLI that converts CSV to JSON' },
    { ts: T0 + 301000, type: 'say', say: 'api_req_started', text: JSON.stringify({ request: '<task>x</task>\nCurrent Working Directory: /home/dev/csv2json\n', tokensIn: 40, tokensOut: 12, cacheReads: 30 }) },
    { ts: T0 + 302000, type: 'say', say: 'deleted_api_reqs', text: JSON.stringify({ tokensIn: 5, tokensOut: 1, cacheWrites: 2 }) },
    { ts: T0 + 303000, type: 'say', say: 'text', text: 'I will scaffold the CLI.' },
    { ts: T0 + 304000, type: 'ask', ask: 'tool', text: '<write_to_file>\n<path>bin/csv2json.js</path>\n</write_to_file>' },
    { ts: T0 + 305000, type: 'ask', ask: 'followup', text: 'Should the output be pretty printed?' },
    { ts: T0 + 306000, type: 'say', say: 'user_feedback', text: 'yes' },
  ]);
  w(path.join(dir, 'task_metadata.json'), '[]');
}
const jb = path.join(home, '.config', 'JetBrains', 'IntelliJIdea2025.2', 'globalStorage', 'saoudrizwan.claude-dev');
{
  const dir = task(jb, 'jb-1');
  w(path.join(dir, 'ui_messages.json'), [
    { ts: T0 + 400000, type: 'say', say: 'task', text: '   ' },
    { ts: T0 + 400500, type: 'say', say: 'text', text: 'second message is the first real user line' },
  ]);
}
const remote = path.join(home, '.vscode-server', 'data', 'User', 'globalStorage', 'saoudrizwan.claude-dev');
{
  const dir = task(remote, 'remote-1');
  w(path.join(dir, 'ui_messages.json'), { not: 'an array' });
  w(path.join(dir, 'api_conversation_history.json'), [
    { role: 'user', content: [{ type: 'text', text: 'Remote task: tune nginx config' }] },
    { role: 'assistant', content: [{ type: 'tool_use', id: 'r1', name: 'read_file', input: { file_path: '/etc/nginx/nginx.conf' } }] },
    { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'r1', content: 'worker_processes auto;' }] },
  ]);
  w(path.join(dir, 'task_metadata.json'), { model_usage: [{ modelId: 'remote-model' }] });
}
// a task dir with no signal files (ignored) and one with only metadata (no summary -> skipped)
fs.mkdirSync(task(remote, 'empty-dir'), { recursive: true });
w(path.join(task(remote, 'meta-only'), 'task_metadata.json'), { files_in_context: [] });

// ── Kilo Code: extension tasks + kilo.db ──
const kiloExt = path.join(gs('Windsurf'), 'kilocode.kilo-code');
{
  // older task-dir copy (DB row wins) and a newer one (task dir wins)
  w(path.join(task(kiloExt, 'ses_kilo_db'), 'ui_messages.json'), [
    { ts: T0 + 100, type: 'say', say: 'task', text: 'Older task-dir copy of a DB session' },
  ]);
  const dir = task(kiloExt, 'ses_untitled');
  w(path.join(dir, 'ui_messages.json'), [
    { ts: T0 + 900000, type: 'say', say: 'task', text: 'Newer task-dir copy of a DB session' },
    { ts: T0 + 901000, type: 'say', say: 'completion_result', text: 'ok' },
  ]);
  const dir2 = task(kiloExt, 'kilo-task-only');
  w(path.join(dir2, 'ui_messages.json'), [
    { ts: T0 + 500000, type: 'say', say: 'task', text: 'Kilo extension-only task' },
    { ts: T0 + 501000, type: 'say', say: 'reasoning', text: 'short' },
    { ts: T0 + 502000, type: 'say', say: 'text', text: 'Working on it' },
  ]);
}

const dbPath = path.join(home, '.local', 'share', 'kilo', 'kilo.db');
fs.mkdirSync(path.dirname(dbPath), { recursive: true });
const db = new DatabaseSync(dbPath);
db.exec(`
  CREATE TABLE project (id TEXT PRIMARY KEY, worktree TEXT NOT NULL);
  CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, slug TEXT NOT NULL, directory TEXT NOT NULL,
    title TEXT NOT NULL, version TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL);
  CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
  CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
`);
const ins = (sql, ...a) => db.prepare(sql).run(...a);
ins('INSERT INTO project VALUES (?, ?)', 'proj_kilo', '/tmp/kilo-project');
const S = 'INSERT INTO session VALUES (?, ?, ?, ?, ?, ?, ?, ?)';
const M = 'INSERT INTO message VALUES (?, ?, ?, ?, ?)';
const P = 'INSERT INTO part VALUES (?, ?, ?, ?, ?, ?)';
ins(S, 'ses_kilo_db', 'proj_kilo', 'kilo-db-session', '/tmp/kilo-project', 'New session - 2026', '7.1.17', T0, T0 + 180000);
ins(M, 'msg_user', 'ses_kilo_db', T0, T0, JSON.stringify({ role: 'user' }));
ins(P, 'part_user', 'msg_user', 'ses_kilo_db', T0, T0, JSON.stringify({ type: 'text', text: 'Build DB-backed Kilo support' }));
ins(M, 'msg_asst', 'ses_kilo_db', T0 + 180000, T0 + 180000, JSON.stringify({ role: 'assistant', modelID: 'claude-sonnet-4', tokens: { input: 12, output: 34, reasoning: 5, cache: { read: 3, write: 2 } } }));
ins(P, 'part_a1', 'msg_asst', 'ses_kilo_db', T0 + 180000, T0 + 180000, JSON.stringify({ type: 'reasoning', text: 'Need to inspect schema columns first.' }));
ins(P, 'part_a2', 'msg_asst', 'ses_kilo_db', T0 + 180001, T0 + 180001, JSON.stringify({ type: 'tool', tool: 'bash', state: { status: 'error', input: { command: 'ls   -la\n/tmp' }, error: 'permission denied' } }));
ins(P, 'part_a3', 'msg_asst', 'ses_kilo_db', T0 + 180002, T0 + 180002, JSON.stringify({ type: 'file', filename: 'notes.md', mime: 'text/markdown' }));
ins(P, 'part_a4', 'msg_asst', 'ses_kilo_db', T0 + 180003, T0 + 180003, JSON.stringify({ type: 'retry', attempt: 2, error: { name: 'RateLimit' } }));
ins(P, 'part_a5', 'msg_asst', 'ses_kilo_db', T0 + 180004, T0 + 180004, JSON.stringify({ type: 'patch', hash: 'abc', files: ['a.ts'] }));
ins(P, 'part_a6', 'msg_asst', 'ses_kilo_db', T0 + 180005, T0 + 180005, JSON.stringify({ type: 'step-finish', tokens: {} }));
ins(P, 'part_a7', 'msg_asst', 'ses_kilo_db', T0 + 180006, T0 + 180006, JSON.stringify({ type: 'subtask', agent: 'explore', description: 'map the repo' }));
ins(P, 'part_a8', 'msg_asst', 'ses_kilo_db', T0 + 180007, T0 + 180007, JSON.stringify({ type: 'text', text: 'Kilo DB sessions are now parsed safely.\n- [ ] add migration docs' }));
// second session: seconds timestamps, project worktree fallback, usage-style tokens, system role, malformed part
ins(S, 'ses_two', 'proj_kilo', 'brave-otter', '', 'Port the parser to Rust', '7.2.0', 1776340000, 1776340500);
ins(M, 'm2u', 'ses_two', 1776340000, 1776340000, JSON.stringify({ role: 'user' }));
ins(P, 'p2u', 'm2u', 'ses_two', 1776340000, 1776340000, JSON.stringify({ type: 'text', text: 'Port it' }));
ins(M, 'm2s', 'ses_two', 1776340100, 1776340100, JSON.stringify({ role: 'system' }));
ins(P, 'p2s', 'm2s', 'ses_two', 1776340100, 1776340100, JSON.stringify({ type: 'text', text: 'System reminder text' }));
ins(M, 'm2a', 'ses_two', 1776340500, 1776340500, JSON.stringify({ role: 'assistant', providerID: 'openai', usage: { input_tokens: 7, output_tokens: 9, cache_read_input_tokens: 4 } }));
ins(P, 'p2a', 'm2a', 'ses_two', 1776340500, 1776340500, '{bad json');
ins(P, 'p2b', 'm2a', 'ses_two', 1776340501, 1776340501, JSON.stringify({ type: 'compaction', summary: 'compacted earlier turns' }));
// third session: no messages (skipped); fourth: untitled, slug fallback
ins(S, 'ses_empty', 'proj_kilo', 'empty', '/tmp/x', 'Empty', '7', T0, T0);
ins(S, 'ses_untitled', 'proj_none', 'quiet-heron', '/tmp/heron', '', '7', T0 + 1, T0 + 2);
ins(M, 'm4', 'ses_untitled', T0 + 1, T0 + 1, JSON.stringify({ role: 'assistant' }));
ins(P, 'p4', 'm4', 'ses_untitled', T0 + 1, T0 + 1, JSON.stringify({ type: 'text', text: 'hello' }));
db.close();
console.log(home);
