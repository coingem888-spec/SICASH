# SICASH Part I — baseline measurements (10x program, Phase 1a)

- Chain: Part I public testnet, chain id `6001401926297059337`, ADR-110 binary commit `a0b99f6` (SHA `9b279820…`), launched 2026-12-06 ~20:39 +07 (bootstrap service start 13:44:52 UTC).
- Measurement window: 2026-12-06 21:34–22:09 +07 (14:34–15:09 UTC) for the live health sample; log window 21:26–~22:11 +07 (see §0 caveat).
- Method: READ-ONLY. No node restarted, no host service touched, no cron edited, no code changed, zero spend.
- Raw data: `raw-health-samples.tsv` (health polls, 30 s grid), `raw-ps-samples.tsv` (local `ps` snapshots), `sample-health.sh`, `analyze-baseline.py` — all in this directory (`~/workspace/sicash/docs/partj-10x/`).

## §0 Caveats — what is missing and what was used instead

1. **Logs have no timestamps.** Every line in `/tmp/vm-join-parti.log` and `/tmp/demo-parti.log` is
   timestamp-free, so no wall-clock latency can be derived from logs. Finality (§2) is measured in
   rounds only, exactly as the task specifies; rates (§4, §8) are per-minute/per-hour over the known
   log window (node start 21:26:xx +07, from `ps` etime, to file mtime at analysis time).
2. **The first Part I log window is lost.** The 21:28 +07 cell-replacement restore wiped `/tmp` and
   truncated both logs on restart. No Part I pre-restart log copy exists in
   `docs/vote-split-investigation-part-f/evidence/` (the `*-1348-pre-restart.log` files there are Part H).
   The launch window 20:47–21:26 +07 (heights 0–~270) survives only as aggregates in the launch record
   `docs/testnet/genesis-launch-2026-12-06-parti.txt` (bad-hello VM 105 / demo 83 at 21:17; `own proposal
   rejected` 1/1; empty-proof rejects 0/0). All log-derived numbers below cover heights ~269–326 only
   (post-21:26 restart). The ≥20-height finality sample is met with 55 (VM) / 56 (demo) heights — see §2.
3. **Health `seconds_since_last_block` is a point-in-time counter**, not a block timestamp; inter-block
   times in §1 are derived from height advances on the 30 s sampling grid (per-block time = dt/dh),
   so sub-30 s resolution is not available and a multi-block jump in one interval is averaged.
4. **Host bootstrap log is not readable under this task's rules** (host access limited to read-only
   `ps`/`free`/`uptime`); all host-side numbers are from those commands only. The bootstrap's own
   WrongRound/polka counts are therefore unknown — §4 compares VM/demo logs only.
5. **`ps %CPU` is the lifetime average** since process start, not an instantaneous sample.

## §1 Block-time distribution (health polls, 30 s grid)

- Window: 2026-12-06 14:34:15–15:09:23 UTC (21:34:15–22:09:23 +07). **70 samples/node, 210 rows.**
- Height advanced **281 → 325 (44 blocks in 35 min 8 s)**. Overall mean **21.5 s/block**
  (946 s of advance intervals / 44 blocks).
- Per-interval block time (dt/dh on the 30 s grid, n=31 advance intervals):
  mean **24.8 s**, median **30.0 s**, min **10.3 s**, max **31.0 s**, p95 **31.0 s**.
  The median of exactly 30.0 s is a grid artifact (most intervals show exactly 1 block per 30 s sample);
  the 21.5 s/block overall mean is the better point estimate.
- Gaps by dt/dh measure: **>60 s: 0, >120 s: 0, >300 s: 0** — but this measure averages multi-block
  jumps and cannot resolve sub-30 s structure; treat as "no gap was visible at 30 s resolution except the one below".
- Gaps by `seconds_since_last_block` point samples (n=210 rows): **>60 s: 48 rows (22.9%),
  >120 s: 9 rows (4.3%), >300 s: 0**; sslb mean 42.7 s, median 32 s, max 193 s in-window.
  All 9 rows >120 s are the final height-325 gap (3 samples × 3 nodes).
- **Longest completed gap: height 325 → 326, ≈276 s (~4.6 min).** Block 325 finalized ~15:06:05 UTC
  (first seen 15:06:19, sslb 9 s); block 326 finalized ~15:10:41 UTC (sslb 49 s at 15:11:30).
  It self-healed with no intervention — a normal DAA/throttling gap by the runbook's 2–5 min band,
  but the longest in the window (see §2: 128 rounds cycled during it).
- Agreement: **70/70 samples all three nodes at the same height with the same `state_root`.**
  Peers **2 at all 210 rows**. `healthy: true` in 201/210 rows; `false` only in the last 3 samples
  (the 325 gap, sslb 132 → 163 → 193 s; the flag flips false somewhere between 120–132 s).
- Bonded formula verified: height 325 → 2100+5×325 = **3725**; height 326 → **3730, measured via
  `status` (bonded_stake_total 3730) — EXACT**.

| Metric | Measured value | Method | Sample |
|---|---|---|---|
| Mean block time | 21.5 s/block (overall); 24.8 s (per-interval mean) | height advances, 30 s grid | 44 blocks, 35 min |
| Median block time | 30.0 s (grid quantum) | same | 31 intervals |
| p95 / max (per-interval) | 31.0 s / 31.0 s | same | 31 intervals |
| Gaps >60 s / >120 s / >300 s (dt/dh) | 0 / 0 / 0 | same (resolution-limited) | 31 intervals |
| Gaps >60 s / >120 s / >300 s (sslb samples) | 48 / 9 / 0 rows of 210 | `seconds_since_last_block` | 210 rows |
| Longest completed gap | ~276 s (325→326, self-healed) | sslb + height timeline | 1 gap |
| Node agreement | 70/70 samples same height+root | 3 RPCs per sample | 70 samples |
| Peers | 2/2/2 at every sample | `health` | 210 rows |

## §2 Finality latency (rounds, from VM + demo logs)

Log window: node start 21:26 +07 (14:26 UTC) to ~22:11 +07 — **43.5 min**, heights 269/270–326.
Finalized in-window: VM heights 270–324 (55) + 325 (finalized ~15:10:41 UTC, after the log read);
demo 269–324 (56) + 325. Sample sizes below exceed the ≥20-height requirement.

Two different round scales exist in the logs and must not be conflated:
- **Local round-ends**: `round end height=H round=R` lines the node logs while cycling rounds with nil
  votes before a proposal arrives. This is the node's own per-height round counter.
- **Proposal round**: the `round=` on the accepted `proposal recv` line, and the round on the
  `vote cast=precommit … finalized=true` line that finalizes the height. These agree with each other
  (e.g. height 275: proposal round 81, finalizing precommit round 81; height 280: 117/117) but run
  **~5x higher** than the local round-end count at finalization. The mechanism is unexplained from
  logs alone — but the same discrepancy exists in Part H evidence (height 380: proposals at rounds
  1024–1067 while local rounds were 0–2; height 2804 finalized by a vote cast at round 172), so it
  is pre-existing behavior, NOT a Part I regression. It is a question for the 10x investigation.

| Metric | VM node | Demo node | Method |
|---|---|---|---|
| Heights with round-ends | 55 (270–325) | 56 (269–325) | count `round end` by height |
| Local round-ends per finalized height: mean / median / min / max | **21.9 / 17 / 1 / 128** | **21.5 / 16.5 / 1 / 128** | same |
| Heights needing ≥20 rounds | 25/55 (45%) | 25/56 (45%) | same |
| Heights needing ≥40 rounds | 9/55 (16%) | 9/56 (16%) | same |
| Heights finalizing in ≤3 rounds | 8/55 (15%) | 9/56 (16%) | same |
| Winning-proposal round: median / mean / range | **81 / 83.8 / 64–123** (n=36) | **79 / 81.5 / 64–123** (n=37) | `proposal recv` round before `finalized` |
| Heights with no proposal-recv (node itself proposed) | 19/55 | 19/56 | same |
| `own proposal rejected` | 0 | 0 | grep |
| Empty-proof rejects (`precommit power 0`) | 0 | 0 | grep |
| `propose race` (all outcome=accepted) | 19 | 21 | grep |

Abnormal heights (most local round-ends): **325: 128 rounds, ~4.6 min gap, proposal round 138,
self-healed**; 291: 59; 281: 57; 280: 53; 313: 49; 302: 49; 284: 45; 316: 40. Fastest: height 274
finalized at local round 0 (1 round-end). The two nodes agree almost exactly on round-end counts
per height (same worst-height list) — they cycle rounds in lockstep.

Note: at 15:11:56 UTC the logs had not yet recorded a `finalized height=326` line although RPC
already showed height 326 with bonded 3730 exact — most likely log-flush lag; not investigated
further (read-only task).

## §3 Stall / downtime history

### Part I, 2026-12-06 (launch day)

| Event | Time (+07) | What happened | Downtime / halt | Recovery |
|---|---|---|---|---|
| Launch | 20:39–20:44 | Fresh chain, bootstrap service start 13:44:52 UTC; VM node up ~20:47, demo ~20:52 | — | — |
| Watchdog healthy check | 21:21 | All 3 nodes height 265, same root, bootstrap gap 15 s | 0 | — |
| Cell replacement + watchdog restore | ~21:26–21:28 | VM + demo nodes and both SSH tunnels killed (`/tmp` wiped, no pre-restart log copy possible). Binary SHA verified, tunnels rebuilt, VM + demo restarted | Chain halted from VM death (~21:26) to verified-healthy 21:28 at height 273 — **≤7 min, most likely ~2–5 min** (last healthy check 21:21 at h265; 8 blocks finalized 265→273 across the window, i.e. the chain was still finalizing until the VM died) | Watchdog, routine, silent per standing rule |
| Round-churn gap (no restore) | ~22:06–22:10 | Height 325 stuck: 128 round-ends on both nodes, all-nil tallies, proposal at round 138 accepted, precommit cast but quorum not reached until ~22:10:41 | **~276 s (~4.6 min), self-healed, no intervention**; `healthy: false` on all 3 nodes for the last 3 samples of the window | None needed; under the 600 s watchdog stall threshold |
| Sampling window | 21:34–22:09 | No stall, no restore, no intervention except the 325 gap above | 0 (excluding the 325 gap) | — |

Part I totals, launch → end of sampling (~20:39–22:09, ~90 min): **1 restore, ≤7 min halted, ~0–8% downtime** (≤7/90 min; the halt itself was ~2–5 min).

### Part H for comparison (same VM/host, same watchdog)

| Day | Restores (cell replacement unless noted) | Downtime pattern |
|---|---|---|
| 2026-12-05 | 10 restores: 00:51, 01:31 (P2P tunnel death only), 03:11, 05:36, 08:26, 10:46, 13:01, 14:41, 18:26, 20:46 — plus 2 tunnel-only rebuilds (06:06, 15:16 RPC tunnel, chain did not stall) | ~5 min per restore (14:41: ~5 min; 13:01: ~8 min); 19-min round-misalignment stall at height 1234 (16:26–16:45, self-healed, no restart) |
| 2026-12-06 (until Part H ended 20:39) | 11 restores: 01:21, 02:41, 05:26, 06:41, 08:41, 11:06, 12:56, 14:56, 15:22 (P2P tunnel death, stuck at 2589 — the ADR-110 re-dial bug), 16:46, 18:56 | ~5–8 min per restore; 18:56 restore followed by ~6 min post-restore round-misalignment, self-healed; final height 2928 at 20:46, chain ended by the Part I launch (bootstrap moved), not by failure |
| **Part H total** | **~21 restores in ~2 days** (5/12 00:51 → 6/12 20:46) | Roughly 1 restore per 1.5–2.5 h of wall time; ~5–8 min halt each → **~5–7% of wall time halted** on 6/12 alone (11 restores × ~5–8 min over ~20.7 h) |

Sources: `~/memory/2026-12-06.md` (watchdog entries 00:11–21:28), `~/memory/2026-12-05.md`,
`docs/testnet/genesis-launch-2026-12-06-parti.txt`. Bootstrap host has **never** died on either chain
(uptime 8 days 3 h at check; Part I bootstrap uptime 2,946 s at 21:34, i.e. running since launch).

## §4 Round-misalignment frequency (WrongRound / polka=none)

Log window 21:26–~22:10 +07 (**43.5 min**, heights ~269–325). Counts are totals over the whole window;
per-hour rates divide by 0.725 h. Bootstrap-side counts are unknown (host log not readable under this
task's rules).

| Metric | VM node | Demo node | Method |
|---|---|---|---|
| `vote recv` total | 5,011 | 5,013 | grep |
| …of which WrongRound (rejected) | **3,034 (60.5%)** | **3,762 (75.0%)** | `outcome=rejected reason=WrongRound` |
| …of which WrongHeight (rejected) | 155 (3.1%) | 175 (3.5%) | same, WrongHeight |
| …of which accepted | 1,822 (36.4%) | 1,076 (21.5%) | `outcome=accepted` |
| WrongRound rate | **~4,184/h (~70/min)** | **~5,189/h (~86/min)** | count / 0.725 h |
| WrongRound per finalized height | ~55 | ~67 | count / heights |
| `polka=none` round-ends | **372 (~513/h)** | **796 (~1,098/h)** | grep `round end … polka=none` |
| `polka=nil` round-ends | 813 | 387 | grep `polka=nil` |
| Round-ends total | 1,185 (~1,634/h) | 1,183 (~1,634/h) | grep `round end` |
| Own `vote timeout` lines (prevote+precommit, own nil votes) | 2,370 | 2,272 | grep `vote timeout` |

Comparison with Part H evidence (same directory `docs/vote-split-investigation-part-f/evidence/`):

| Log | WrongRound | polka=none | Round-ends | Finalized | Context |
|---|---|---|---|---|---|
| Part H `vm-node-2026-12-05-1641-stalled-1234.log` (3,217 lines) | VM 1,416 | VM 422 | VM 448 | 1 | **19-min stall at height 1234** (16:26–16:45), self-healed. Cause now recorded (MEMORY.md, 6/12 update): bootstrap was ~809 rounds ahead of VM/demo, VM+demo 54 power short of quorum, recovered via tiebreak — consistent with the proposal-round ≫ local-round pattern measured in §2 |
| Part H `demo-node-…-stalled-1234.log` (3,205 lines) | Demo 909 | Demo 445 | Demo 445 | 1 | same stall |
| Part H `vm-node-2026-12-06-1847-height-2805-wronground.log` (300 lines) | 147 | 31 | 41 | 1 | post-restore misalignment snapshot |
| Part H `vm-node-2026-12-03-1311-baseline.log` (1,663 lines) | 299 | 300 (all) | 300 | 0 | desynced stretch in the "baseline" file — same churn pattern, not steady state |
| **Part I, this window (VM, 43.5 min)** | **3,034** | **372** | **1,185** | **55** | **chain finalizing normally, 21.5 s/block** |
| **Part I, this window (demo, 43.5 min)** | **3,762** | **796** | **1,183** | **56** | same |

**Reading: WrongRound volume alone does NOT discriminate a stall from healthy operation on this chain.**
During the Part H 1234 stall the VM rejected 1,416 WrongRound and the demo 909 in a log covering
~15–19 min (16:26 restore → 16:41 copy, stall 16:26–16:45) — i.e. roughly ~4,500–5,700/h (VM) and
~2,900–3,600/h (demo); Part I in normal operation rejects ~4,180/h (VM) and ~5,190/h (demo) — the
same order of magnitude, demo higher. (The stall-log window has no timestamps, so those stall rates
are ranges, not exact.)
The two nodes also disagree systematically (demo rejects 75% of votes vs VM 60.5%; demo logs ~2x the
VM's `polka=none` but ~half its `polka=nil`). The discriminating stall signal is **height not advancing**
combined with rounds cycling and no proposal accepted — exactly the height-325 signature (§2/§3),
not the reject count. WrongRound rejects are the normal background noise of this consensus as
currently tuned: votes arrive for rounds the receiver has already left, because rounds cycle every
~1–2 s while proposals take much longer to arrive (median proposal round ~80, §2).

## §5 Peer topology

| Metric | Measured value | Method |
|---|---|---|
| Peers at launch verification (21:05, 21:15, 21:17 +07) | VM 1 / demo 1 / bootstrap 2 — star, VM↔demo never connected | `health` on all 3 RPCs, launch record |
| Peers during sampling window (21:34–22:09) | **2 / 2 / 2 on all three nodes at every sample** | `health` polls, 30 s grid (see §1 table) |
| VM→demo direct connects in VM log (21:26–22:10 window) | **283** `connected peer=9df0ec8c…` lines (demo node id) | grep `/tmp/vm-join-parti.log` |
| VM→bootstrap connects in VM log | **140** `connected peer=e70686e9…` lines | same |
| Demo→bootstrap connects in demo log | **148** `connected peer=e70686e9…` lines; **0 lines to the VM id** (demo never logs an outbound connect to VM — VM dials demo, not vice versa) | grep `/tmp/demo-parti.log` |
| Peer exchange | VM `peers.txt` lists both `127.0.0.1:19333` (bootstrap via tunnel) **and `127.0.0.1:9335` (demo direct)** — the direct address was learned by peer exchange | `~/workspace/sicash-vm-join-parti/peers.txt` |
| Disconnect lines | **0** in either log — connections are (re-)established repeatedly, never logged as dropped | grep `disconnected` |
| Bootstrap listen | `0.0.0.0:9333` (P2P), RPC `127.0.0.1:9443` loopback-only | launch record; host service |

Interpretation: the star topology from launch resolved itself without any restart — by 21:34 all three
nodes report 2 peers and the VM log shows repeated direct connects to the demo. Part H took ~28 min
to reach 2/2/2 after its demo joined; Part I took ~40 min from demo start (~20:52) to the first
2/2/2 observation (21:34), with the transition somewhere in 21:17–21:34 (the 21:26 restart may have
helped — the post-restart dial loop re-dials known peers aggressively, see §8).

## §6 CPU / RAM per node

| Node | PID | %CPU (lifetime avg) | RSS | Started | Host RAM context |
|---|---|---|---|---|---|
| VM node | 1970 | **69.7–73.5%** (14 snapshots; 73.0% at 21:36, 71.9% at 22:02) | **~533 MB** (532,732–536,040 KB, flat) | 21:26 +07 (cell-replacement restore) | VM total RAM 6 GB (this cell) |
| Demo node | 1977 | **69.4–71.5%** (14 snapshots; 71.5% at 21:36, 71.5% at 22:02) | **~533 MB** (533,060–536,216 KB, flat) | 21:26 +07 | same |
| Bootstrap (host) | 98549 | **93.0% → 95.4%** (two samples, 14:34 and 15:02 UTC) | **~521 MB** (533,548 → 533,848 KB, flat) | 13:44:52 UTC (launch; etime 50:02 → 1:17:29) | Host total **952 MB**, 726–731 MB used, 27–31 MB free, 220–225 MB available, load 0.97/1.16/1.12 → 1.61/1.20/1.07, uptime 8 d 3 h |

Method: local `ps -eo pid,pcpu,rss,etime,args` (sampler snapshots every ~2.5 min in `raw-ps-samples.tsv`,
14 snapshots/node); host via read-only SSH `ps`/`free`/`uptime` only (no `systemctl`/service commands used).
Note the bootstrap alone holds ~55% of the host's 952 MB RAM and runs at 93–95% CPU (RandomX mining);
host free RAM is 27–31 MB with 220–225 MB available (buff/cache reclaimable). No node grew in RSS
over the window — no memory-leak signature in 43 min.

## §7 Tunnel stability

| Item | Measured value |
|---|---|
| Tunnel PIDs at check | 19333 → pid 1947, 19443 → pid 1948, both started 21:26 +07 (rebuilt in the 21:28 restore), `ss -tlnp` LISTEN on 127.0.0.1:19333 and 127.0.0.1:19443 (+ `[::1]`), keepalives ServerAliveInterval=15 / ServerAliveCountMax=3 |
| Tunnel deaths, Part I today | **1** — both tunnels died together with the VM in the 21:26 cell replacement (not a tunnel-only failure) |
| Tunnel-only deaths, Part I | **0** so far |
| Tunnel-only deaths, Part H (for comparison) | 5/12: 06:06 RPC tunnel, 15:16 RPC tunnel (chain did not stall either time); 6/12 01:31 P2P tunnel (chain stuck at 324, peers 0), 15:22 P2P tunnel (chain stuck at 2589 — ADR-110 re-dial bug, the reason Part I exists) |
| Node listen ports | VM 127.0.0.1:9334/RPC 9444, demo 127.0.0.1:9335/RPC 9445, all LISTEN throughout the sampling window |

## §8 Re-dial churn (`bad hello`)

Log window 21:26–~22:10 +07 (**43.5 min**). For comparison, the launch window 20:47–21:17 +07
(~30 min, from the launch record) and the pre-restart counts at 21:17.

| Metric | VM node | Demo node | Method |
|---|---|---|---|
| `bad hello` dial failures, this window | **144** | **140** | grep `bad hello` |
| `bad hello` rate | **~3.3/min, ~199/h** | **~3.3/min, ~193/h** | count / 0.725 h |
| `dial …` lines total, this window | 145 (144 bad-hello + 1 `Connection refused` to 127.0.0.1:9335) | 140 (all bad-hello) | grep `^dial ` |
| `connected peer=` events, this window | **423** (283 demo-id, 140 bootstrap-id) | **148** (all bootstrap-id) | grep `connected peer=` |
| `bad hello`, launch window (20:47–21:17, ~30 min) | 105 (~3.5/min) | 83 (~2.8/min) | launch record counts |
| `bad hello` at 21:17 final check (cumulative since launch) | 105 | 83 | launch record |

Failure messages seen (both nodes): `bad hello: I/O error: timed out waiting for TLS frame` and
`bad hello: I/O error: peer closed connection without sending TLS close_notify`. The dial target is
the bootstrap through tunnel 127.0.0.1:19333, and connects to the same peer succeed interleaved
(140 in the VM log) — consistent with the launch record's hypothesis of a dial racing a half-open
tunnel connection, not a key mismatch. Unconfirmed.

**Rate is steady, not a restart burst:** ~3.3/min/node now vs ~3.5/~2.8/min in the launch window —
the same order before and after the 21:26 restart. No correlation with stalls can be established
from these logs (no timestamps; the rate is flat across the healthy middle of the window, and the
325 gap cannot be isolated in time). Note the asymmetry: the VM logs 423 `connected` events against
145 dial attempts (~9.7 connects/min) while the demo logs 148 against 140 (~3.4/min) — most of the
VM's connects are inbound accepts (the demo dialing it directly, see §5), not outbound dials.
ADR-110 fixed the never-re-dial bug (a dead peer is now re-dialed), but the dial loop still fails
~99% of its logged outbound attempts with `bad hello` — noisy, log-spammy, and not fatal (the chain
finalizes through it at 21.5 s/block).

## Ranked list — what looks most expensive

1. **Cell-replacement downtime — ~5–8 min halt per event, ~1 event per 1.5–2.5 h of wall time.**
   Part H: 21 restores in 2 days; Part I: 1 restore in its first 90 min (21:28, ≤7 min halt).
   That is ~5–7% of wall time with the chain not finalizing, caused entirely by the VM cell dying
   (the VM node holds ~55% of stake; the bootstrap alone cannot reach quorum). Nothing in the
   consensus can fix this — it is infrastructure. Biggest single cost, and the reason the watchdog exists.
2. **Round churn / consensus latency — ~22 local rounds cycled per finalized height (median 17),
   60–75% of received votes rejected as WrongRound (~4,200–5,200/h), winning proposal arriving at
   round ~80 while local counters sit at ~17.** The chain spends most of its rounds voting nil and
   discarding stale votes. Tail case in-window: height 325 took 128 rounds / ~4.6 min. This is where
   the 10x lives if Fix A (round offset) or vote/round handling can cut the wasted rounds — but note
   the churn is structural, not a Part I regression (same pattern in Part H/F evidence).
3. **Re-dial churn — ~200 `bad hello` failures/h/node plus ~580 connects/h (VM) / ~200/h (demo).** Not fatal,
   but it is hundreds of log lines per node per hour of pure noise and ~99% of logged outbound dials failing.
   Worth one investigation (why does a dial to a live peer through a live tunnel fail with a TLS
   timeout half the time?) — a fix here would also quiet the logs enough to make real anomalies visible.
4. **Block-time tail — healthy on average (21.5 s/block, no gap >300 s in-window), but the 325 gap
   (~4.6 min, 128 rounds) shows the tail risk.** Gaps of this size happened on Part H too (195 s, 330 s,
   366 s sslb readings on healthy checks) — they are the DAA/mining-variance tail, not a new failure mode.
5. **Host bootstrap headroom — 93–95% CPU, 521 MB of a 952 MB host, 27–31 MB free.** No failure
   observed (host uptime 8 d 3 h, bootstrap never died on any chain), but the smallest machine in the
   system runs the most loaded node; any host-side pressure lands here first.

## Verification checks (formulas that must hold)

- Bonded: `2100 + 5×height` — measured via `status` at height 326: bonded_stake_total **3730 = 2100 + 5×326
  EXACT** (and 3725 at 325 by the same arithmetic, one 5-block reward earlier). Launch-record snapshots
  also exact: 3305 @241, 3375 @255, 3395 @259.
- Empty-proof rejects (`precommit power 0 does not reach quorum`): **0/0** in both current logs and
  in the launch window. `own proposal rejected`: **0** in current logs (1/1 benign propose-races in the
  lost launch window, heights 120 and 194 — each a single race, chain finalized on).
- No fork: all three nodes same height + same `state_root` at every health sample (see §1).
