"""Compare TS oracle output with Rust output; ignore sessions touched in the last 10 minutes."""
import collections
import datetime
import json
import sys
import time

sys.stdout.reconfigure(errors="backslashreplace")

mode, ts_path, rs_path = sys.argv[1:4]


def load(p):
    rows = []
    for line in open(p, encoding="utf-8", errors="surrogatepass"):
        line = line.rstrip("\n")
        if line:
            rows.append((line, json.loads(line)))
    return rows


ts, rs = load(ts_path), load(rs_path)
now = time.time()


def key(o):
    return f"{o['source']}:{o['id']}"


def recent(o):
    u = o.get("updatedAt")
    if not u:
        return False
    try:
        t = datetime.datetime.fromisoformat(u.replace("Z", "+00:00")).timestamp()
    except Exception:
        return False
    return now - t < 600


def first_diff(a, b):
    for i in range(max(len(a), len(b))):
        x = a[i] if i < len(a) else None
        y = b[i] if i < len(b) else None
        if x != y:
            return i
    return None


if mode == "list":
    recent_keys = {key(o) for _, o in ts if recent(o)} | {key(o) for _, o in rs if recent(o)}
    tsl = [(l, o) for l, o in ts if key(o) not in recent_keys]
    rsl = [(l, o) for l, o in rs if key(o) not in recent_keys]
    tsm = {key(o): l for l, o in tsl}
    rsm = {key(o): l for l, o in rsl}
    per, ok, shown = collections.Counter(), collections.Counter(), collections.Counter()
    for k, l in tsm.items():
        src = k.split(":")[0]
        if rsm.get(k) == l:
            ok[src] += 1
            continue
        per[src] += 1
        if shown[src] < 2:
            shown[src] += 1
            print(f"MISMATCH {k}\n  ts: {l[:700]}\n  rs: {rsm.get(k, '<missing>')[:700]}")
    extra = [k for k in rsm if k not in tsm]
    order_ok = [key(o) for _, o in tsl] == [key(o) for _, o in rsl]
    for src in sorted(set(per) | set(ok)):
        print(f"{src:12} ok={ok[src]:5} mismatch={per[src]}")
    print(f"total ts={len(tsm)} rs={len(rsm)} extra_in_rs={len(extra)} order_equal={order_ok} skipped_recent={len(recent_keys)}")
    for k in extra[:5]:
        print("EXTRA", k)
    if not order_ok and not per and not extra:
        a = [key(o) for _, o in tsl]
        b = [key(o) for _, o in rsl]
        i = first_diff(a, b)
        i = i or 0
        print(f"ORDER first difference at {i}: ts={a[i:i+3]} rs={b[i:i+3]}")
    sys.exit(0 if not per and not extra and order_ok else 1)
else:
    tsm = {key(o): o for _, o in ts}
    rsm = {key(o): o for _, o in rs}
    per, ok, shown = collections.Counter(), collections.Counter(), collections.Counter()
    limit = int(sys.argv[4]) if len(sys.argv) > 4 else 1
    for k, o in tsm.items():
        src = o["source"]
        r = rsm.get(k)
        if r is not None and r.get("markdown") == o.get("markdown") and r.get("error") == o.get("error"):
            ok[src] += 1
            continue
        per[src] += 1
        if shown[src] < limit:
            shown[src] += 1
            a = (o.get("markdown") or f"ERROR {o.get('error')}").split("\n")
            b = ((r or {}).get("markdown") or f"ERROR {(r or {}).get('error')}").split("\n")
            i = first_diff(a, b) or 0
            print(f"MISMATCH {k} first differing line {i}")
            for j in range(max(0, i - 2), i + 3):
                print(f"  ts[{j}]: {a[j][:300] if j < len(a) else '<eof>'}")
                print(f"  rs[{j}]: {b[j][:300] if j < len(b) else '<eof>'}")
    for src in sorted(set(per) | set(ok)):
        print(f"{src:12} ok={ok[src]:5} mismatch={per[src]}")
    sys.exit(0 if not per else 1)
