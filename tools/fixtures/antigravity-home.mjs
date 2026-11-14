/**
 * Synthetic HOME for the Antigravity parser: conversation .pb files, brain artifacts (incl. `.resolved`
 * variants), and legacy code_tracker logs. Pair with language_server_fake.mjs for the live RPC path.
 *
 *   node tools/fixtures/antigravity-home.mjs <empty-dir>
 */
import * as fs from 'node:fs';
import * as path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

const home = process.argv[2];
const ag = path.join(home, '.gemini', 'antigravity');
const w = (p, v) => {
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, v);
};

const LIVE_ID = '11111111-2222-4333-8444-555555555555';
w(path.join(ag, 'conversations', `${LIVE_ID}.pb`), Buffer.from([1, 2, 3, 4]));
w(path.join(ag, 'conversations', 'not-a-uuid.pb'), Buffer.from([9]));
w(path.join(ag, 'conversations', 'ignore.txt'), 'x');

// brain dir with resolved variants only and CRLF headings
const b1 = path.join(ag, 'brain', 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee');
w(path.join(b1, 'task.md.resolved.0'), '# Old task\n');
w(path.join(b1, 'task.md.resolved.1'), '#  \r\n## Ship the release notes\r\n- [ ] draft notes\r\n- [x] done item\n* [pending] tag v2\n');
w(path.join(b1, 'implementation_plan.md'), 'Plan body referencing file:///home/dev/rel%20notes/README.md here\n- [IN_PROGRESS] write changelog\n');
const now = Date.now() / 1000;
fs.utimesSync(path.join(b1, 'task.md.resolved.0'), now - 100, now - 100);
fs.utimesSync(path.join(b1, 'task.md.resolved.1'), now - 50, now - 50);

// non-uuid brain dir with artifacts (kept) and without (skipped)
w(path.join(ag, 'brain', 'custom-brain', 'walkthrough.md'), 'No heading here, just a long walkthrough paragraph that keeps going.\n');
fs.mkdirSync(path.join(ag, 'brain', 'empty-brain'), { recursive: true });

// legacy code_tracker logs
w(path.join(ag, 'code_tracker', 'proj', 'sess1.jsonl'),
  '\u0000\u0001{"type":"user","timestamp":"2026-03-01T10:00:00Z","content":"Legacy question about caching"}\r\n' +
  '{"type":"assistant","timestamp":"2026-03-01T10:05:00Z","content":"Use an LRU cache."}\rgarbage line\n' +
  '{"type":"system","content":"ignored"}\n');
w(path.join(ag, 'code_tracker', 'other', 'sess1.json'), '{"type":"assistant","timestamp":"bad date","content":"assistant only"}');
w(path.join(ag, 'code_tracker', 'noise.jsonl'), '{"type":"tool","content":"x"}\n');

// ── Store-format files (2026-11-14 layout): conversations/<id>.db, summary proto files, FTS index ──
const vint = (n) => { const b = []; while (n > 0x7f) { b.push((n & 0x7f) | 0x80); n = Math.floor(n / 128); } b.push(n); return Buffer.from(b); };
const fb = (f, buf) => Buffer.concat([vint((f << 3) | 2), vint(buf.length), buf]);
const fv = (f, n) => Buffer.concat([vint(f << 3), vint(n)]);
const ts = (s, ns) => Buffer.concat([fv(1, s), fv(2, ns)]);
const entry = ({ id, title, steps, created, updated, ws }) =>
  fb(1, Buffer.concat([fb(1, Buffer.from(id)), fb(2, Buffer.concat([
    fb(1, Buffer.from(title)), fv(2, steps), fb(3, ts(updated, 683506933)), fv(5, 1), fb(7, ts(created, 843135358)),
    ...(ws ? [fb(9, fb(1, Buffer.from(`file://${ws}`)))] : []), fb(10, ts(created + 1, 921538331)), fv(22, 4),
  ]))]));
const convDb = (p) => {
  fs.mkdirSync(path.dirname(p), { recursive: true });
  const d = new DatabaseSync(p);
  d.exec('CREATE TABLE `steps` (`idx` integer,`step_type` integer NOT NULL DEFAULT 0,`step_payload` blob,PRIMARY KEY (`idx`))');
  d.close();
};

const IDE_DB_ID = '22222222-3333-4444-8555-666666666666';
const CLI_ID = '77777777-8888-4999-8aaa-bbbbbbbbbbbb';
const CLI_EMPTY = '99999999-aaaa-4bbb-8ccc-dddddddddddd';
convDb(path.join(ag, 'conversations', `${IDE_DB_ID}.db`));
fs.mkdirSync(path.join(ag, 'brain', IDE_DB_ID, 'scratch'), { recursive: true });
w(path.join(ag, 'agyhub_summaries_proto.pb'), Buffer.concat([
  entry({ id: IDE_DB_ID, title: 'Realistic 3D Dog Blender Model', steps: 442, created: 1794595557, updated: 1794601729, ws: '/home/dev/blender works' }),
  entry({ id: CLI_ID, title: 'mirrored CLI row', steps: 3, created: 1794667844, updated: 1794667851, ws: '/tmp/agy-scratch' }),
]));

const cli = path.join(home, '.gemini', 'antigravity-cli');
convDb(path.join(cli, 'conversations', `${CLI_ID}.db`));
convDb(path.join(cli, 'conversations', `${CLI_EMPTY}.db`));
fs.mkdirSync(path.join(cli, 'brain', CLI_ID, 'scratch'), { recursive: true });
w(path.join(cli, 'brain', CLI_EMPTY, 'task.md'), '# Ship the CLI fix\n- [ ] add a test\n');
w(path.join(cli, 'jetbox_summaries_proto.pb'), Buffer.concat([
  entry({ id: CLI_ID, title: 'reply with the word ok', steps: 3, created: 1794667844, updated: 1794667851, ws: '/tmp/agy-scratch' }),
  entry({ id: CLI_EMPTY, title: '', steps: 0, created: 1794500000, updated: 1794500100 }),
  entry({ id: IDE_DB_ID, title: 'mirrored IDE row', steps: 442, created: 1794595557, updated: 1794601729, ws: '/x' }),
]));
const idx = new DatabaseSync(path.join(cli, 'conversation_summaries.db'));
idx.exec("CREATE TABLE 'conversations_fts_content'(id INTEGER PRIMARY KEY, c0, c1, c2, c3, c4, c5, c6, c7, c8, c9, c10, c11, c12, c13, c14)");
const ins = idx.prepare('INSERT INTO conversations_fts_content (c0, c1, c8, c9, c13, c14) VALUES (?, ?, ?, ?, ?, ?)');
ins.run(CLI_ID, -1, '', '', '', '');
const user = 'reply with the word ok — ünïcödé\nsecond question ✓';
const firstLen = Buffer.byteLength('reply with the word ok — ünïcödé\n');
ins.run(CLI_ID, 0, Buffer.from(`[[0,0],[2,${firstLen}]]`), Buffer.from('[[1,0],[3,3]]'), user, 'ok\n✓ done');
ins.run(CLI_ID, 1, Buffer.from('[[4,0]]'), Buffer.from(''), 'third chunk', '');
idx.close();
console.log(home);
