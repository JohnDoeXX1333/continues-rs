// Baseline probe: time each adapter's lightweight parseSessions sequentially (TS build at $CONTINUES_TS, default ~/cli-continues).
const { adapters } = await import((process.env.CONTINUES_TS ?? process.env.HOME + '/cli-continues') + '/dist/parsers/registry.js');
const rows = [];
for (const [name, a] of Object.entries(adapters)) {
  const t = performance.now(); let n = 0, err = '';
  try { n = (await a.parseSessions({ lightweight: true })).length; } catch (e) { err = e.message.slice(0, 40); }
  rows.push([name, Math.round(performance.now() - t), n, err]);
}
rows.sort((a, b) => b[1] - a[1]);
for (const r of rows) console.log(r.join('\t'));
