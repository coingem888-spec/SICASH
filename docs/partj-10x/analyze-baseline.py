#!/usr/bin/env python3
"""Final analysis for Part I baseline measurements.
Reads raw-health-samples.tsv + /tmp/vm-join-parti.log + /tmp/demo-parti.log
(no timestamps in logs; log window start = node start 2026-12-06T14:26 UTC,
from ps etime / watchdog 21:28 restore record).
Prints: block-time stats from height advances, per-height round counts,
proposal-round distribution, WrongRound/polka rates, bad-hello rate,
connect churn, bonded formula check.
"""
import re, collections, statistics, datetime

TSV = '/home/hatch/workspace/sicash/docs/partj-10x/raw-health-samples.tsv'
rows = []
with open(TSV) as f:
    hdr = f.readline()
    for line in f:
        p = line.rstrip('\n').split('\t')
        if len(p) < 11 or p[0].startswith('SAMPLER'):
            continue
        rows.append(p)
print(f"health samples: {len(rows)} rows")
by_node = collections.defaultdict(list)
for p in rows:
    by_node[p[2]].append(p)
for node, rs in by_node.items():
    print(f" {node}: {len(rs)} samples, first {rs[0][0]} last {rs[-1][0]}, "
          f"height {rs[0][4]}->{rs[-1][4]}, peers set {sorted(set(r[6] for r in rs))}, "
          f"healthy set {sorted(set(r[10] for r in rs))}, "
          f"sslb max {max(int(r[9]) for r in rs if r[9])}")
    # bonded check at last sample
    h = int(rs[-1][4])
    print(f"   last height {h}: bonded formula 2100+5*{h}={2100+5*h}")

# inter-block times from bootstrap height advances (30s sampling grid)
bs = sorted(by_node['bootstrap'], key=lambda r: r[0])
adv = []
prev = None
for r in bs:
    t = datetime.datetime.strptime(r[0], '%Y-%m-%dT%H:%M:%S')
    h = int(r[4])
    if prev is not None and h > prev[1]:
        # blocks advanced dh over dt seconds; per-block time approx dt/dh
        dt = (t - prev[0]).total_seconds()
        dh = h - prev[1]
        adv.append((dt / dh, dt, dh, prev[1], h))
    prev = (t, h)
times = [a[0] for a in adv]
print(f"\nblock-time (from {len(adv)} advance intervals, 30s grid, per-block=dt/dh):")
if times:
    print(f" n={len(times)} mean={statistics.mean(times):.1f}s median={statistics.median(times):.1f}s "
          f"min={min(times):.1f} max={max(times):.1f} "
          f"p95={sorted(times)[int(0.95*len(times))-1 if len(times)>1 else 0]:.1f}")
    print(f" gaps>60s: {sum(1 for t in times if t>60)}  >120s: {sum(1 for t in times if t>120)}  >300s: {sum(1 for t in times if t>300)}")
    print(f" total blocks advanced: {sum(a[2] for a in adv)} over {sum(a[1] for a in adv):.0f}s "
          f"-> overall mean {sum(a[1] for a in adv)/max(1,sum(a[2] for a in adv)):.1f}s/block")
# sslb distribution (bootstrap)
sslb = [int(r[9]) for r in bs if r[9]]
print(f" bootstrap seconds_since_last_block: n={len(sslb)} max={max(sslb)} "
      f"mean={statistics.mean(sslb):.1f} median={statistics.median(sslb):.0f} "
      f">60s: {sum(1 for s in sslb if s>60)} >120s: {sum(1 for s in sslb if s>120)}")

print("\n--- log analysis (window: node start 14:26 UTC to file mtime) ---")
for name in ['vm-join-parti', 'demo-parti']:
    lines = open(f'/tmp/{name}.log').read().splitlines()
    print(f"== {name}: {len(lines)} lines")
    out = collections.Counter()
    for l in lines:
        m = re.search(r'vote recv=\w+ .*outcome=(\w+)(?: reason=(\w+))?', l)
        if m:
            out[(m.group(1), m.group(2))] += 1
    print(" vote recv:", dict(out))
    re_rounds = collections.defaultdict(list)
    polka = collections.Counter()
    for l in lines:
        m = re.search(r'round end height=(\d+) round=(\d+) .*polka=(\w+)', l)
        if m:
            re_rounds[int(m.group(1))].append(int(m.group(2)))
            polka[m.group(3)] += 1
    print(" polka:", dict(polka), " round-ends total:", sum(len(v) for v in re_rounds.values()))
    fin_idx = {}
    for i, l in enumerate(lines):
        m = re.search(r'finalized height=(\d+)', l)
        if m:
            fin_idx[int(m.group(1))] = i
    print(" finalized heights:", sorted(fin_idx))
    # per-height: round-ends before finalize, last proposal round before finalize
    stats = []
    for h in sorted(fin_idx):
        fi = fin_idx[h]
        # first proposal recv for this height
        first_prop = next((i for i, l in enumerate(lines)
                           if re.search(rf'proposal recv height={h} round=', l)), None)
        if first_prop is None:
            stats.append((h, None, None, None))
            continue
        seg = lines[first_prop:fi]
        n_re = sum(1 for l in seg if re.search(rf'round end height={h} ', l))
        props = [int(m.group(1)) for l in seg
                 for m in [re.search(rf'proposal recv height={h} round=(\d+)', l)] if m]
        stats.append((h, n_re, props[-1] if props else None, len(props)))
    print(" height | round-ends between 1st proposal and finalize | last proposal round | #proposals")
    for s in stats:
        print("  ", s)
    res = [s[1] for s in stats if s[1] is not None]
    prs = [s[2] for s in stats if s[2] is not None]
    if res:
        print(f" round-ends-to-finality: n={len(res)} median={statistics.median(res)} "
              f"mean={statistics.mean(res):.1f} min={min(res)} max={max(res)}")
    if prs:
        print(f" last-proposal-round: n={len(prs)} median={statistics.median(prs)} "
              f"mean={statistics.mean(prs):.1f} min={min(prs)} max={max(prs)}")
    print(" bad hello:", sum(1 for l in lines if 'bad hello' in l),
          "| dial lines:", sum(1 for l in lines if l.startswith('dial ')),
          "| connected:", sum(1 for l in lines if l.startswith('connected peer=')),
          "| vote timeout:", sum(1 for l in lines if 'vote timeout' in l),
          "| own proposal rejected:", sum(1 for l in lines if 'own proposal rejected' in l),
          "| empty proof:", sum(1 for l in lines if 'empty proof' in l or 'precommit power 0' in l),
          "| propose race:", sum(1 for l in lines if 'propose race' in l))
    peers = collections.Counter(re.findall(r'connected peer=([0-9a-f]{8})', '\n'.join(lines)))
    print(" connected peer prefixes:", dict(peers))
