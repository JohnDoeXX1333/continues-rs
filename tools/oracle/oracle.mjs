/**
 * TS oracle (built dist at REF) for the Rust port. Runs the real continues parsers (TS source at $CONTINUES_TS,
 * default ~/cli-continues) and prints JSONL that `continues __oracle` must reproduce byte for byte.
 *
 *   oracle.mjs list                       one JSON session per line, index order (lightweight parse)
 *   oracle.mjs handoffs [--source s] [--preset p] [--limit n] [--ids file]
 *                                        {"id","source","markdown"} per session
 *
 * Read-only: never writes the index, handoff files or the context cache.
 */
const TS = process.env.CONTINUES_TS ?? `${process.env.HOME}/cli-continues`;
const { adapters } = await import(`${TS}/dist/parsers/registry.js`);
const { TOOL_NAMES } = await import(`${TS}/dist/types/tool-names.js`);
const { getPreset } = await import(`${TS}/dist/config/index.js`);

function arg(name) {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

async function allSessions(source) {
  const names = source ? [source] : TOOL_NAMES;
  const results = await Promise.allSettled(names.map((n) => adapters[n].parseSessions({ lightweight: true })));
  const sessions = results.flatMap((r) => (r.status === 'fulfilled' ? r.value : []));
  sessions.sort((a, b) => b.updatedAt.getTime() - a.updatedAt.getTime());
  return sessions;
}

function write(line) {
  return new Promise((resolve) => (process.stdout.write(`${line}\n`) ? resolve() : process.stdout.once('drain', resolve)));
}

const cmd = process.argv[2];
if (cmd === 'list') {
  for (const s of await allSessions(arg('source'))) await write(JSON.stringify(s));
} else if (cmd === 'handoffs') {
  const config = getPreset(arg('preset') ?? 'standard');
  let sessions = await allSessions(arg('source'));
  const idsFile = arg('ids');
  if (idsFile) {
    const fs = await import('node:fs');
    const ids = new Set(fs.readFileSync(idsFile, 'utf8').split('\n').filter(Boolean));
    sessions = sessions.filter((s) => ids.has(`${s.source}:${s.id}`));
  }
  const limit = arg('limit');
  if (limit) sessions = sessions.slice(0, Number(limit));
  for (const s of sessions) {
    let markdown = null;
    let error = null;
    try {
      markdown = (await adapters[s.source].extractContext(s, config)).markdown;
    } catch (e) {
      error = String(e?.message ?? e);
    }
    await write(JSON.stringify({ id: s.id, source: s.source, markdown, error }));
  }
} else {
  console.error('usage: oracle.mjs list|handoffs');
  process.exitCode = 2;
}
