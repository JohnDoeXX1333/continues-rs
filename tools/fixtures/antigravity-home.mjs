/**
 * Synthetic HOME for the Antigravity parser: conversation .pb files, brain artifacts (incl. `.resolved`
 * variants), and legacy code_tracker logs. Pair with language_server_fake.mjs for the live RPC path.
 *
 *   node tools/fixtures/antigravity-home.mjs <empty-dir>
 */
import * as fs from 'node:fs';
import * as path from 'node:path';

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
console.log(home);
