/**
 * Synthetic HOME for the Mistral Vibe parser, shaped from ~/.vibe/logs/session/unified (vibe 3.2.1,
 * store format mistral.vibe.unified-session-store/v1). Covers what the local store does not: journal
 * deltas written after the snapshot (append, replace, remove), a failed effect, a new-file write,
 * process.start, an unknown tool, multibyte text, a titled session with a branch, and non-sessions.
 *
 *   node tools/fixtures/vibe-home.mjs <empty-dir>
 */
import * as fs from 'node:fs';
import * as path from 'node:path';

const home = process.argv[2];
if (!home) throw new Error('usage: vibe-home.mjs <dir>');
const root = path.join(home, '.vibe', 'logs', 'session', 'unified');
const T0 = 1796497941520;

function session(id, { meta, listed, chunks, journal, snapshot = 9 }) {
  const dir = path.join(root, id);
  const w = (rel, v) => {
    const f = path.join(dir, rel);
    fs.mkdirSync(path.dirname(f), { recursive: true });
    fs.writeFileSync(f, typeof v === 'string' ? v : JSON.stringify(v));
  };
  const gen = '0000000000000009';
  w('meta.json', { session_id: id, parent_session_id: null, git_commit: null, git_branch: null, title: null, ...meta });
  if (listed) w('listing-summary.json', { summary_version: 1, entry: { session_id: id, session: { id, ...listed } } });
  w('CURRENT', { generation: gen, session_id: id, snapshot_sequence: snapshot, store_format: 'mistral.vibe.unified-session-store/v1' });
  const hashes = chunks.map((_, i) => String.fromCharCode(97 + i).repeat(64));
  w(`generations/${gen}/manifest.json`, {
    generation: gen,
    projection_state: { chunks: hashes, path: 'projection-state.json' },
    recovery_journal_segment: { first_sequence: snapshot + 1, path: 'journal/0000000000000010.jsonl' },
    session_id: id,
    snapshot_sequence: snapshot,
  });
  chunks.forEach((c, i) => w(`chunks/${hashes[i]}.json`, c));
  w('journal/0000000000000010.jsonl', journal ?? '');
}

const base = (id, type, at) => ({ createdAt: at, generationStatus: 'completed', id, sessionId: 's', turnId: 'turn-1', type, updatedAt: at });
const msg = (id, role, at, ...texts) => ({ ...base(id, 'message', at), content: texts.map((text) => ({ text, type: 'text' })), role });
const effect = (id, at, toolName, input, structured, success = true) => ({
  ...base(id, 'effect', at),
  detail: { input, kind: 'tool', toolName },
  state: { display: { message: toolName, success }, output: { content: [], structured_content: structured }, outputText: '', status: 'completed' },
});
const delta = (sequence, ops) => JSON.stringify({ payload: { delta: ops }, sequence, type: 'projection_delta' });

// 1. live session: snapshot plus journal tail
session('aaaaaaaa-1111-2222-3333-444444444444', {
  meta: {
    start_time: '2026-12-05T19:12:21.520000+00:00',
    end_time: '2026-12-05T19:20:42.636000+00:00',
    environment: { working_directory: '/home/user/project' },
    config: { active_model: 'zai-glm-5-3-flash' },
  },
  listed: {
    title: null,
    preview: 'Fix auth bug, ünïcödé ✓',
    createdAt: T0,
    updatedAt: T0 + 501116,
    tokenUsage: { inputTokens: 24139, outputTokens: 12, totalTokens: 24151, cachedInputTokens: 6912 },
  },
  chunks: [
    [
      msg('rs-1', 'user', T0, 'Fix the authentication bug in login.ts, ünïcödé ✓', '  <skill_content name="debug">\nbody\n</skill_content>'),
      { ...base('reasoning-1', 'reasoning', T0 + 1000), summary: [], text: '  Let me run the tests to see failures.  ' },
      { ...base('reasoning-2', 'reasoning', T0 + 1100), summary: [], text: '   ' },
      effect('e1', T0 + 2000, 'file_system.bash', { command: 'npm test', timeout_seconds: 120 }, { command: 'npm test', returncode: 1, stderr: '', stdout: 'FAIL login.test.ts\n\n1 failed\n' }),
      effect('e2', T0 + 2100, 'file_system.bash', { command: 'true' }, { returncode: 0, stderr: 'only stderr', stdout: '' }),
      effect('e3', T0 + 3000, 'file_system.read_file', { path: '/home/user/project/login.ts', offset: 2 }, { content: 'x', total_lines: 1 }),
    ],
    [
      effect('e4', T0 + 4000, 'file_system.edit', { file_path: '/home/user/project/login.ts', new_string: 'if (!token) return false;\nreturn verify(token);', old_string: 'return true;' }, { lines_changed: 2 }),
      effect('e5', T0 + 4100, 'file_system.write_file', { content: 'export const a = 1;\n', path: '/home/user/project/new.ts' }, { bytes_written: 20, file_existed: false }),
      effect('e6', T0 + 4200, 'file_system.write_file', { content: 'changed', path: '/home/user/project/old.ts' }, { bytes_written: 7, file_existed: true }),
      effect('e7', T0 + 4300, 'process.start', { command: 'npm run dev', cwd: '/home/user/project' }, { processId: 'p1', status: 'running' }),
      effect('e8', T0 + 4400, 'process.output', { from: 0, processId: 'p1' }, { output: 'ready', status: 'running' }),
      effect('e9', T0 + 4500, 'self.sleep', { seconds: 60 }, {}, false),
      effect('e10', T0 + 4600, 'connector_web_search.search', { query: 'vite   docs', max: 3 }, {}, false),
      effect('e11', T0 + 5000, 'vibe.todo', { action: 'write', todos: [{ content: 'old plan', status: 'pending' }] }, {}),
      effect('e12', T0 + 5100, 'vibe.todo', {
        action: 'write',
        todos: [
          { content: 'Fix validateToken', id: '1', status: 'completed' },
          { content: 'Add a regression test', id: '2', status: 'pending' },
          { content: 'Update the docs', id: '3', status: 'in_progress' },
          { content: '', id: '4', status: 'pending' },
        ],
      }, {}),
      { ...base('hook-1', 'notice', T0 + 5600), detail: { kind: 'hook_run_started' }, level: 'info', message: 'Running hooks' },
      { ...base('cp-1', 'checkpoint', T0 + 5700), kind: 'agent_change', message: 'Agent changed to smart-approve' },
      msg('assistant-1', 'assistant', T0 + 6000, 'draft answer'),
    ],
  ],
  journal: `${[
    delta(9, [{ entry: msg('stale', 'user', T0, 'stale, already in the snapshot'), op: 'append_entry' }]),
    JSON.stringify({ payload: { method: 'turn/start' }, sequence: 10, type: 'command_reserved' }),
    'not json',
    delta(11, [
      { entry: msg('assistant-1', 'assistant', T0 + 6000, 'The token validation was missing. I added a check in validateToken().'), id: 'assistant-1', op: 'replace_entry' },
      { id: 'hook-1', op: 'remove_entry' },
      { op: 'remove_entry' },
      { op: 'set_envelope', state: {} },
    ]),
    delta(12, [
      { entry: msg('rs-2', 'user', T0 + 7000, 'Now run the tests again'), op: 'append_entry' },
      { entry: msg('assistant-2', 'assistant', T0 + 8000, 'All green.'), id: 'missing-id', op: 'replace_entry' },
    ]),
  ].join('\n')}\n\n`,
});

// 2. titled session with a branch, origin_directory only, no listing summary, ms timestamps unused
session('bbbbbbbb-1111-2222-3333-444444444444', {
  meta: {
    start_time: '2026-11-10T15:27:54+00:00',
    end_time: null,
    git_branch: 'fix/login',
    origin_directory: '/srv/app',
    title: 'Short-video and Reels blocking in the family filter rollout plan',
    config: {},
  },
  chunks: [[msg('u', 'user', T0, 'hello'), msg('a', 'assistant', T0 + 1, 'hi there')]],
  snapshot: 2,
});

// 3. no start_time: falls back to the listing timestamps; empty history
session('cccccccc-1111-2222-3333-444444444444', {
  meta: { environment: {} },
  listed: { preview: 'say ok in 3 words', createdAt: 1794000000000, updatedAt: 1794000005000, tokenUsage: {} },
  chunks: [],
});

// 4. no title and no preview: skipped
session('dddddddd-1111-2222-3333-444444444444', { meta: { start_time: '2026-11-01T00:00:00+00:00' }, listed: { preview: '   ' }, chunks: [] });

// non-sessions
fs.writeFileSync(path.join(root, '.vibe-meta-08.lock'), '');
fs.mkdirSync(path.join(root, 'no-meta-dir'), { recursive: true });
fs.mkdirSync(path.join(root, 'bad-meta'), { recursive: true });
fs.writeFileSync(path.join(root, 'bad-meta', 'meta.json'), '[1,2]');
console.log(home);
