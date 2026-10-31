// Baseline probe: cost of decompressing and JSON-parsing every DeepSeek Harness session log.
import fs from 'node:fs'; import zlib from 'node:zlib'; import path from 'node:path';
const root = (process.env.DSH_HOME ?? process.env.HOME + '/.dsh') + '/sessions'; const files = [];
for (const ws of fs.readdirSync(root)) for (const s of fs.readdirSync(path.join(root, ws))) {
  const d = path.join(root, ws, s); try { for (const f of fs.readdirSync(d)) if (f.endsWith('.zstd')) files.push(path.join(d, f)); } catch {}
}
let t = performance.now(), out = 0;
for (const f of files) out += zlib.zstdDecompressSync(fs.readFileSync(f)).length;
const dec = performance.now() - t;
t = performance.now(); let n = 0;
for (const f of files) { const s = zlib.zstdDecompressSync(fs.readFileSync(f)).toString(); for (const l of s.split('\n')) if (l) { JSON.parse(l); n++; } }
console.log(`files=${files.length} decompressed=${(out/1e6).toFixed(0)}MB decompress=${dec.toFixed(0)}ms decompress+JSON.parse=${(performance.now()-t).toFixed(0)}ms lines=${n}`);
