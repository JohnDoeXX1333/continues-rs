/**
 * Fake Antigravity language server for exercising the live RPC path of both implementations.
 * The process command line must look like the real one: it contains `language_server_` and
 * `--app_data_dir antigravity`, plus `--csrf_token` and `--server_port`.
 *
 *   node tools/fixtures/language_server_fake.mjs --app_data_dir antigravity --csrf_token T --server_port P --cert c.pem --key k.pem
 */
import * as fs from 'node:fs';
import * as https from 'node:https';

const arg = (n) => process.argv[process.argv.indexOf(`--${n}`) + 1];
const token = arg('csrf_token');
const port = Number(arg('server_port'));

const LIVE_ID = '11111111-2222-4333-8444-555555555555';
const T = '2026-04-20T09:00:00.000Z';

const summaries = {
  trajectorySummaries: [
    {
      cascadeId: LIVE_ID,
      summary: '  Live title from the language server  ',
      workspaces: [{ workspaceFolderAbsoluteUri: 'file:///home/dev/live%20project' }],
      createdTime: T,
      lastModifiedTime: '2026-04-20T09:30:00.000Z',
      stepCount: '7',
      lastGeneratorModelUid: 'MODEL_CLAUDE_SONNET_4_5',
    },
    { cascadeId: 'no-backing-path', summary: 'skipped: no conversation or brain dir' },
  ],
};

const steps = [
  { type: 'CORTEX_STEP_TYPE_USER_INPUT', createdTime: T, userInput: { items: [{ text: 'Please migrate the build to vite and keep the tests green' }] } },
  { type: 'CORTEX_STEP_TYPE_PLANNER_RESPONSE', metadata: { createdTime: '2026-04-20T09:01:00.000Z' }, plannerResponse: { thinking: 'Look at the current webpack config first.', response: 'Plan:\n- [ ] swap webpack for vite\n* [todo] update CI', toolCalls: [{ name: 'view_file', id: 'c1', argumentsJson: '{"path":"/x"}' }, { toolName: 'grep', args: 'not json' }] } },
  { type: 'CORTEX_STEP_TYPE_RUN_COMMAND', createdAt: 1776675720, runCommand: { commandLine: 'npm test', output: 'ok\n'.repeat(300) + 'exit code: 0' } },
  { type: 'CORTEX_STEP_TYPE_VIEW_FILE', viewFile: { absolutePath: 'file:///home/dev/live%20project/webpack.config.js' } },
  { type: 'CORTEX_STEP_TYPE_TOOL_EXECUTION', toolExecution: { toolName: 'edit_file', input: { target: 'vite.config.ts' }, nested: { filePath: '/home/dev/live project/vite.config.ts' }, diff: '--- a\n+++ b\n+line1\n+line2\n-old' } },
  { type: 'CORTEX_STEP_TYPE_TOOL_EXECUTION', toolExecution: { name: 'search_web', args: { q: 'vite   migration\n guide' }, error: 'rate limited' } },
  { type: 'CORTEX_STEP_TYPE_COMMAND_STATUS', commandStatus: { command: 'npm run build', stdout: 'built' } },
  { type: 'CORTEX_STEP_TYPE_ASK_USER_QUESTION', askUserQuestion: { question: 'Keep the old webpack config around?' } },
  { type: 'CORTEX_STEP_TYPE_PLANNER_RESPONSE', plannerResponse: { toolCalls: [{ name: 'write_file' }] } },
];

const trajectory = {
  trajectory: {
    generatorMetadata: [
      { chatModel: { messagePrompts: [] } },
      {
        chatModel: {
          messagePrompts: [
            { source: 'CHAT_MESSAGE_SOURCE_SYSTEM', prompt: 'system preamble' },
            { source: 'CHAT_MESSAGE_SOURCE_USER', prompt: 'Keep the old webpack config around? yes keep it' },
            { source: 'CHAT_MESSAGE_SOURCE_MODEL', prompt: 'Keeping webpack.config.js as webpack.config.old.js' },
            { role: 'user', content: 'thanks' },
          ],
        },
      },
    ],
  },
};

const server = https.createServer({ cert: fs.readFileSync(arg('cert')), key: fs.readFileSync(arg('key')) }, (req, res) => {
  let body = '';
  req.on('data', (c) => (body += c));
  req.on('end', () => {
    if (req.headers['x-codeium-csrf-token'] !== token) {
      res.writeHead(403).end('{"error":"bad csrf"}');
      return;
    }
    const method = req.url.split('/').pop();
    const payload = body ? JSON.parse(body) : {};
    let out = {};
    if (method === 'GetAllCascadeTrajectories') out = summaries;
    else if (method === 'GetCascadeTrajectorySteps') out = payload.cascadeId === LIVE_ID ? { steps } : { steps: [] };
    else if (method === 'GetCascadeTrajectory') out = payload.cascadeId === LIVE_ID ? trajectory : {};
    res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(out));
  });
});
server.listen(port, '127.0.0.1');
