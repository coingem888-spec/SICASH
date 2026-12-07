# SICASH Part J 10x proof run — Phase 3 results (LOCAL TESTNET ONLY)

- **Date:** 2026-12-06 17:25–18:22 UTC (2026-12-07 00:25–01:22 +07). Run ended by a VM cell replacement at 18:22:35 UTC (see §7).
- **Binaries (SHA-verified before running):**
  - Part J candidate: `~/workspace/sicash-partj-binary/sicash-node`, commit `54ff9b1`, SHA256 `941ef861908a56b38c8e35c704dd24025e4364a7dd129bba71d279426c4376e8` (verified twice).
  - A/B control (old): `~/workspace/sicash-parti-binary/sicash-node`, commit `a0b99f6`, SHA256 `9b2798201dab7228f565c8839b71244ae5a3341d4c147233c3c237dd1f97fb55` (verified).
- **Chains (local only, fresh datadirs):** Part J chain id `6001401926297059338` (suffix 0x0A); A/B chain id `6001401926297059337` (suffix 0x09). Same genesis shape: bootstrap validator stake 100, faucet funded 1,000,000, nodes 2/3 drip 1,000 + bond 1,000 (Part I flow).
- **Ports (loopback only, no live ports touched):** Part J P2P 19334/19335/19336, RPC 19444/19445/19446; A/B P2P 19337/19338/19339, RPC 19447/19448/19449. Live Part I ports (9334/9335/9444/9445, tunnels 19333/19443) never used; live nodes never restarted, throttled, or touched; watchdog cron untouched; zero spend.
- **Run log:** `~/workspace/sicash-partj-localtest/run-log.md` (every command + timestamp).

## Verdict in one paragraph

The fixes are real where this test can see them, and the headline "10x" is not a block-time claim.
Rounds per finalized height fell 21.9 → 5.8 (3.8x); the winning proposal now arrives at round 2–3
instead of round ~80 (~30x); redundant re-dial churn went from ~1,000 `connected peer=` events/hour
(old binary, measured live) to zero (new binary — every remaining event is a genuine first-connect or
fault re-dial); `bad hello` went from ~200/hour/node (live Part I) to 0 on the new binary. Block time
improved only 21.5 → 16.9 s/block (1.3x) and is confounded by the DAA phase (see §6). WrongRound is
reduced, not eliminated: 39–48% of votes are still rejected on the new binary (2,614–3,238/h, down
from 60–75% / 4,184–5,189/h). The round-reset fault (c) does **not** discriminate the binaries for
the single-height geometry — both heal by proposal jump in seconds (old 7.8 s, new 36.8 s, both
mining-dominated; 0.29 s vs 0.19 s proposal-to-finalization). The new binary's measured (c)-relevant
advantage is cross-height: the old binary starts **every** post-heal height at round 64 (B3, confirmed
live — winning proposals at round 64, a propose-race per height, 37 `own proposal rejected` on node1
in 7 min vs 4 in 30 min on the new binary), while the new binary starts at round 0–3. The Part H
height-1234 stall (19 min) was **not** reproduced by either binary, so this run cannot confirm or
refute a 1234-class difference.

## 1. Before/after table

Baseline = live Part I, 2026-12-06 21:34–22:09 +07 (docs/partj-10x/baseline-measurements.md).
Local new = Part J sustained window 17:28:32–17:58:32 UTC (30.0 min, heights 106→224, 118 blocks).
Local old = A/B control, 7 min total; post-heal window 18:21:28–18:22:35 (67 s, heights 61→84) where noted.
Block times are first-seen from 5 s health/status polling unless stated; rounds are local `round end`
lines per finalized height, as in the baseline doc; WrongRound is share of `vote recv` lines.

| Metric | Live Part I baseline (a0b99f6) | Local OLD binary (a0b99f6) | Local NEW binary (54ff9b1) |
|---|---|---|---|
| Block time, mean | 21.5 s/block (44 blocks / 35 min; see note *) | 14.7 s whole-run (halt gap dominates); ~3 s/block post-heal (young chain, low D — NOT comparable) | **16.9 s/block** (118 blocks / 30 min) |
| Block time, median / p95 / max | 30.0 s (grid) / 31.0 s / 31.0 s (per-interval; grid-limited) | median 5.0 s (grid) / max 272 s (the induced halt gap) | **median 10.0 s / p95 55 s / max 136 s** |
| Gaps >60 s / >120 s / >300 s | 0 / 0 / 0 (dt/dh, resolution-limited); longest completed gap ~276 s | 1 / 1 / 0 (the 272 s induced halt) | **4 / 1 / 0; longest 136 s (217→218, self-healed)** |
| Rounds / finalized height (round-end lines) | 21.9 (VM) / 21.5 (demo); median 17; max 128; ≥20 rounds 45% | 1.42–1.61 whole-run (young fast chain; halt height 61 = 119–128 rounds) | **5.79 / 5.71 / 5.73; median max-round 3; max 57; ≥20 rounds 8%** |
| Max-round+1 per height, mean / median / max | — (not computed that way) | 12.9 / 1 / 128 (halt height dominates) | **6.3 / 3 / 57** |
| Winning-proposal round, median / mean / range | ~80 / ~83 / 64–123 | median 50–64, mean 47–56, range 0–128; **post-heal median 64–65 (B3 floor)** | **median 2–3 / mean 5.3–5.5 / range 0–56** |
| WrongRound share of votes | 60.5% (VM) / 75.0% (demo) | 14.9% / 21.9% / 6.3% whole-run (young fast chain — confounded, see §6) | **48.3% / 40.5% / 39.1%** |
| WrongRound rate | ~4,184/h (VM) / ~5,189/h (demo) | 728 / 1,127 / 237 /h whole-run (confounded) | **3,238 / 2,720 / 2,614 /h** |
| `outcome=buffered` (ADR-111) | n/a (no buffer in old code) | 0 (no buffer in old code) | **173 total (node2 155, node3 18, node1 0) — buffer fires in normal operation** |
| Mesh formation (all nodes peers=2) | ~40 min (star 1/1/2 at 21:17 → 2/2/2 by 21:34) | ≤~8 s (node2→node1 18:15:27, →node3 18:15:30) | **≤21 s (node2→node1 17:26:21, node3→node1 17:26:24, →node2 17:26:26)** |
| `bad hello` / hour / node | ~199/h (VM) / ~193/h (demo) | ~8/h (3 total in 7 min, all at startup) | **0/h (0 in 57 min, all three nodes)** |
| `connected peer=` events (re-dial churn) | VM 423 / demo 148 in 43.5 min (~580 / ~200 per hour) | **116 in 7 min (~1,000/h: node2 92, node3 24)** | **7 in 57 min — all genuine first-connects or fault re-dials, zero churn** |
| `own proposal rejected` | 0 in-window (1/1 benign races in launch window) | 37 / 9 / 7 in 7 min (round-64 propose-race every height) | **4 / 6 / 2 in 30 min** |
| Empty-proof rejects | 0 | 0 | **0** |
| CPU / node (lifetime-avg %CPU, ps) | VM 69–73%, demo 69–71%, bootstrap 93–95% (host) | 18–19% mean, RSS ~522 MB flat | **25–27% mean (range 16–36%), RSS ~521 MB flat** |
| Node agreement | 70/70 samples same height+root | 79/83 samples (4 transition samples) | **359/359 samples same height+root** |
| Bonded formula | 2100 + 5×height EXACT | 2100 + 5×height EXACT (2405 @61) | **2100 + 5×height EXACT (2630 @106, 3215 @223)** |

\* Baseline block-time note: the baseline doc's headline is 21.5 s/block (946 s of advance intervals /
44 blocks) but the same doc's window (35 min 8 s for 44 blocks) implies 47.9 s/block; the 21.5 figure
is the doc's own point estimate from its 30 s grid method. Either way, the local 16.9 s/block is the
same order of magnitude — no 10x block-time effect is measured here. The audit's ~60 → 15–25 s
estimate is already superseded by ADR-112's own recalibration against the 21.5 s baseline.

## 2. Methods

- **Setup (both chains):** `init --chain-id <id> [--faucet]` per node; genesis written by hand in the
  `make-public-genesis.sh` format and validated by a scratch `init --genesis` (1 validator, epoch 1440,
  pool 14384, halving 730, burn 500, H=43200/S=100000, min bond 1000, cap 100); genesis copied into
  each datadir; `listen_addr`/`rpc_addr`/`bootstrap` set in `config.toml`; nodes started detached with
  stdout+stderr through a timestamping filter (`python3 -u timestamper.py`, 1 ms resolution) into
  per-node logs under `~/workspace/sicash-partj-localtest/` (NOT /tmp — cell replacements wipe /tmp).
  `--run-secs 7200` backstop on every start (never hit except by the cell death).
- **Faucet/bond (Part I flow):** `faucet --datadir <bootstrap> --rpc <bootstrap-rpc> --to <addr>
  --amount 1000` (both drips accepted; first bond attempt raced the drip inclusion — "account does not
  exist" — and succeeded on retry after the drip finalized); `bond --datadir <node> --rpc <node-rpc>
  --amount 1000`. Part J: node2 drip tx `61a197ea…`, node3 `2f854480…`; bonds `e4ea0ff6…`,
  `d0b8ca3e…`. A/B: drips `6be334c8…`, `badb58b6…`; bonds `7aa8cd2f…`, `9f893cc4…`.
- **Sampling:** `sampler.py` polled each node's `status.json` every 5 s (height/root/peers/uptime),
  `health` RPC every 30 s (height/peers/`seconds_since_last_block`/healthy), `ps` every 60 s
  (per-process %CPU/RSS + load + mem). Block times are first-seen heights from the 5 s grid, so
  sub-5 s structure is not resolved and the median sits on the 5 s quantum — same limitation as the
  baseline's 30 s grid, only finer.
- **Analysis:** `analyze.py` in the workdir greps the timestamped logs with the baseline doc's
  definitions (`round end` lines per finalized height; `proposal recv … outcome=accepted` round;
  `vote recv … outcome=rejected reason=WrongRound`; `bad hello`; `connected peer=`). Rates divide by
  the analysis-window length, not the log span.
- **Quorum shape (both chains):** genesis 100 + 2×1000 bonds; quorum = 2·total/3+1. At fault time the
  two bonded nodes + bootstrap = 2,600 vs quorum 2,147 (Part J @223) / 2,100 vs 1,604 (A/B @61):
  any pair containing both bonded nodes reaches quorum; bootstrap + one bonded node does NOT
  (1,910 < 2,147 / 1,400 < 1,604). Killing a bonded node therefore halts the chain by design — that
  is quorum math, not a bug, and it is what faults (a) and (c) exercised.
- **Cell replacement:** at 18:22:35 UTC the VM cell was replaced (uptime reset to 0, /tmp wiped, all
  processes killed). Both local runs and the live Part I chain died with it. All local data survives
  in `~/workspace`. The Part J sustained window, all four faults, and the A/B fault (c) were complete
  before the cell died; the A/B post-heal observation window is 67 s (heights 61→84) instead of the
  planned several minutes.

## 3. Sustained run — new binary (30.0 min, 17:28:32–17:58:32 UTC)

- Heights 106→224 (118 blocks), all three nodes bonded (node2 1,080, node3 1,125, bootstrap ~545 at
  window start; total 2,630 = 2100 + 5×106 EXACT), same root at 359/359 samples, peers 2/2/2 throughout.
- Block time mean 16.9 s, median 10.0 s, min 5 s, max 136 s, p95 55 s. Gaps >60 s: 4; >120 s: 1
  (136 s, 217→218, self-healed); >300 s: 0. Longest gaps: 136 s (217→218), 115 s (208→209),
  85 s (205→206), 75 s (194→195).
- Rounds: 5.79/5.71/5.73 round-end lines per finalized height (vs 21.9/21.5 live); max-round+1 mean
  6.3, median 3, max 57; ≥20 rounds 9/108 heights (8%, vs 45% live). `round end early` (ADR-112)
  fired 79 / 2 / 6 times per node in-window — the vote-driven advance does fire, but most heights
  finalize in round 0–3 before any round ends at all, so early-ends are a minority path.
- WrongRound 48.3% / 40.5% / 39.1% of votes (3,238 / 2,720 / 2,614 per hour). Still the dominant log
  noise. The buffer fired (node2 26 in-window, 155 whole-run) — ADR-111 is exercised in normal
  operation, not only in tests.
- Winning-proposal round median 2–3, mean 5.3–5.5, range 0–56 (vs live median ~80, range 64–123).
  Proposals now land in the round the nodes are actually in.
- `bad hello`: 0 in the window, 0 in the whole 57-min run. `connected peer=`: none in-window (the
  only events in the whole run are the 3 mesh-formation connects and 4 fault re-dials).
- CPU 25–27% mean per local node (lifetime avg; range 16–36%), RSS ~521 MB flat, no growth.
  Live Part I nodes on the same VM ran 45–51% (lifetime avg) over the same period — the local nodes
  are cheaper, but the machine has 4 vCPUs and was never saturated (load ~2.0), so contention was
  mild (see §6).
- Post-fault period (18:14:04–18:22:33, heights 231→254, after fault (d)): block time mean 26.4 s,
  median 25 s, max 75 s; agreement 99/99; round-ends/height 8.57 — gaps and rounds lengthen as the
  DAA catch-up phase bites (see §6). Chain healthy until the cell died.

## 4. Induced faults — new binary (all healed, none needed a second restart)

### (a) Kill node3 mid-round, 60 s, restart — 17:58:32 / 18:00:51.879 UTC
- Pre-fault (17:58:25): height 223, bonded total 3,215 EXACT, powers node1 615 / node2 1,295 /
  node3 1,305, quorum 2,144. Pairs: node1+node2 1,910 < 2,144 — killing node3 was predicted to halt.
- **Chain HALTED, as predicted:** last finalization 223 at 17:58:25; no finalization for 149 s.
  node1+node2 cycled rounds 0→62 at height 224 (~2.3 s/round), nil tallies 1,910/2,147 (short of
  quorum), tiebreak standdown/void firing, node2 re-proposing its solved block every round
  (rounds 10–62, all accepted, none finalizable).
- **Restart → finalized in 2.97 s:** node3 replayed 224 blocks, received round-61 precommits from
  node2/node1 (accepted, tallies 1,295/2,147 then 1,910/2,147 — the ADR-111 ≥1/3-power jump),
  accepted the round-62 proposal, voted, height 224 finalized 18:00:54.846 on all three nodes.
- Chain kept finalizing without node3? **NO** — halted 149 s. Quorum math, not a bug.
- Side observation: `status.json` goes stale during a halt (last write ~17:58:26, `uptime_secs`
  frozen) — it is written on height advance, not continuously. Its `finalized` field is the COUNT
  of finalized blocks (heights 0..N−1), not the last finalized height; the replay line
  ("replayed 224 finalized blocks; height 224") confirms the semantics.

### (b) Stop bootstrap node1 ~42 s, verify re-dial — 18:02:13.483 / 18:02:55.270 UTC
- **node2+node3 KEPT FINALIZING without node1:** height 225 → 227 (2 blocks) during the outage,
  same root, healthy. Peers dropped to 1 each (direct mesh link held).
- While node1 was down, node2 and node3 each logged 6× `dial 127.0.0.1:19334 failed: Connection
  refused` (~1 per 5–6 s) — the maintenance loop re-dialing (ADR-110), not silent.
- **Re-dial success 2.6 s after node1's return:** node3 logged `connected peer=b6432bb1` at
  18:02:57.875 (last failure 18:02:51.851, 6.0 s earlier = 5 s throttle + tick). node2's re-dial
  succeeded silently (no log line) — expected: node2's process dates from 17:26:05, its
  `dial_addr_by_peer` map already held node1 from the 17:26:21 first dial, so ADR-114 suppresses
  the re-log. Health RPC confirms node2 peers=2 by 18:03:34.
- node1 itself logged no dial after its restart: both peers reached it via inbound dials, and its
  maintenance healthy-skip (via `by_id` from their Hellos) correctly skipped re-dialing them.
- Mesh 2/2/2 restored, **no restart of node2/node3. Re-dial within ~5–10 s: YES (2.6 s).**

### (c) Round-reset, peers ~134 rounds ahead — restart node3 18:10:52.456 UTC (KEY FIX A PROOF)
- Induction: node3 killed 18:06:36.481; node1+node2 halted at height 229 (quorum needs node3),
  cycling rounds 27 → 131 (~2.3 s/round) over 250 s. Last finalized 228 at 18:05:33.
  (The natural 227 gap — sslb 148 s, rounds to ~61 — ended at ~18:05:25 before the restart, so the
  offset was induced deterministically by the halt instead of waited on.)
- Offset at restart: node3 round 0, peers at round ~134 (first votes node3 received were round 134).
  Past the +64 cap: peers' round-134..137 votes were all rejected WrongRound (88 rejections, no
  buffering — correct per ADR-111: past own+64 is never buffered). node3 cycled rounds 0→11, nil votes.
- During the halt BOTH live nodes had solved 229 (different blocks) and re-proposed each round, but
  neither could finalize (split: node1 615 / node2 ~1,300, quorum 2,164). node1 retired its stale
  solved job at 18:10:17 (30 s idle rule) and re-solved; node2 stopped proposing ~18:07. **No
  proposals reached node3 in rounds 134–148 — the heal waited on a fresh solve, not on consensus.**
- Heal: node1's fresh proposal at round 149 received by node3 18:11:29.063 outcome=accepted →
  node3 JUMPED to round 149 (proposal jump — the only path past +64), prevoted + precommitted hash
  `5455..ef35`; node2 voted the same block (tally 3,245/2,164) → height 229 FINALIZED 18:11:29.255
  on all three nodes.
- **Restart-to-finalization: 36.8 s. Proposal-arrival-to-finalization: 0.19 s.** The 36.6 s before
  the proposal was PoW mining (re-solve after the stale-job retire), not consensus desync.
- **NO restart of any node during the heal.** Compare Part H height-1234 stall: 19 min (1,140 s) at
  the same ~140-round geometry — 36.8 s here is ~31× faster; 0.19 s from proposal to finalization.

### (d) Second induction, 1-round offset — kill 18:13:14.448, restart 18:13:14.557 UTC
- A watcher fired on the height-230 finalization (node1 18:13:14.147, node2 18:13:14.057, node3
  18:13:14.349). node3 was killed 0.099 s after its own 230 finalization and restarted 0.109 s later.
- node3 replayed 231 blocks, reconnected by 18:13:18.855; peers at height 231 rounds 0–1, node3 at
  round 0 (offset 0–1 rounds). First votes received 18:13:18.865 (rounds 0 AND 1) ALL ACCEPTED —
  **zero WrongRound rejections on rejoin.** Round 0 ended early (ADR-112 all-voted) and node3 moved
  to round 1 in the same millisecond batch, so the round-1 votes landed in-round.
- Height 231 finalized 18:14:04.156 on all three nodes (49.6 s after restart — the wait was the PoW
  solve for 231, nil rounds cycling meanwhile, not a consensus delay). Convergence itself was
  immediate (first votes accepted 4.3 s after restart, incl. ~4 s replay+connect).
- **1-round offset: HEALS, no restart of any node.** (Also observed: ADR-108 locked re-propose firing
  for node3 at 230 round 44 just before the kill; the lock did not block finalization.)

## 5. A/B control — old binary (a0b99f6), same fault (c) geometry

- Setup 18:15:22–18:15:54 UTC; chain fast (~1.7 s/block, low D — young chain); mesh 2/2/2 by ~18:15:30.
  Bonds landed (node2 1,085, node3 1,005). Height 61 at kill time, bonded total 2,405 EXACT,
  powers node1 305 / node2 1,095 / node3 1,005, quorum 1,604 (node1+node2 1,400 < 1,604 — halt predicted).
- Induction: ab-node3 killed 18:17:01.275; ab-node1+ab-node2 halted at height 61, cycling rounds
  0 → 119 (~2.1 s/round) over 248 s. Last finalized 60 at 18:16:58. Live tallies showed BOTH nodes
  prevoting the SAME block hash (1,400/1,604, 204 short) — agreed but short.
- Restart ab-node3 18:21:20.573 (round 0, peers at round ~119–127) → first vote round 127 rejected
  WrongRound → proposal height 61 round 128 from node1 ACCEPTED 18:21:28.063 → jumped to 128, voted
  → height 61 FINALIZED 18:21:28.355 on all three nodes.
- **Restart-to-finalization: 7.8 s. Proposal-to-finalization: 0.29 s. NO extra restarts.**
- **B3 CONFIRMED LIVE on the old binary:** height 62's winning proposal went out at round 64 (not 0)
  — `highest_round_seen` never reset. Post-heal heights 62→84 all won at round 64 (median 64–65,
  mean 72–86). A competing proposal from node1 at round 64 was rejected (own-proposal race EVERY
  height: node1 37 `own proposal rejected` in 7 min vs 4 in 30 min on the new binary). The chain still
  finalized at ~3 s/block — the stale round is a wart (a propose-race per height), NOT a stall in
  this configuration. Post-heal (67 s, heights 61→84): 0.35–0.39 round-end lines per finalized height,
  WrongRound 9.6–22.3%, agreement 12/13 samples.
- **The (c) induction does NOT discriminate the binaries:** both heal by proposal jump in seconds
  (old 7.8 s vs new 36.8 s restart-to-finalization; 0.29 s vs 0.19 s proposal-to-finalization — the
  restart-to-finalization gap is mining luck/D, not consensus: the old chain was young with low D
  and the proposal was already being re-proposed every round, while the new chain waited 36.6 s for
  a fresh solve after a stale-job retire). The measured difference is cross-height (round-64 floor
  vs round 0–3), not the single-height heal.
- **The Part H 1234 stall (19 min) was NOT reproduced by either binary.** Its cause involved factors
  beyond a single-height round reset (bootstrap ~809 rounds ahead + pivotal-power shortage + tiebreak
  dynamics). This induction cannot confirm or refute a 1234-class difference — stated plainly so the
  36.8 s vs 1,140 s comparison is not over-read.
- Other old-binary measurements (whole run, 7 min): `bad hello` 1/1/1 (~8/h each, all at startup);
  `connected peer=` node1 0 / node2 92 / node3 24 in 7 min (~1,000/h — the redundant re-dial churn
  the new binary removes); WrongRound 86 / 133 / 28 total; `outcome=buffered` 0 (no buffer in old code).

## 6. Honest caveats (read before quoting any number)

1. **CPU contention was milder than feared.** The task brief said ~1.5 shared CPUs; this cell has 4
   vCPUs (load ~2.0). Local nodes ran 18–27% CPU, live nodes 45–51% (lifetime avgs). No live node was
   killed or throttled. Contention is a minor caveat here, not a dominant one.
2. **DAA phase differs between the runs, and it dominates block times.** Both local chains start at
   D=1 and run far ahead of ASERT's schedule (229 blocks in ~40 min vs 60 s target), so difficulty
   climbs steeply through the run and gaps lengthen (Part J: 1.5 s/block early → 16.9 s mean sustained
   → 26.4 s/block post-fault). The A/B chain was 7 min old at fault time (low D, ~1.7 s/block) while
   the Part J chain was 230 blocks old (high D). Restart-to-finalization times are therefore NOT
   directly comparable across the two runs; proposal-to-finalization (0.19 s vs 0.29 s) is the
   controlled consensus metric.
3. **`bad hello` does not discriminate on loopback.** Part I's ~200/h/node came through SSH tunnels
   (dial racing a half-open tunnel connection). On pure loopback both binaries log ~0 (new 0 in
   57 min; old 3 in 7 min, all at startup). ADR-114's measured effect on loopback is the
   `connected peer=` churn (old ~1,000/h vs new 0), not `bad hello`.
4. **Mesh time does not discriminate on loopback either.** Both binaries reached 2/2/2 in seconds
   locally (old ≤8 s, new ≤21 s — within startup noise). The live 40-min mesh was a tunnel +
   `0.0.0.0`-advertisement artifact; ADR-113's value is deployment-specific (wildcard bind + remote
   peers), not visible here.
5. **WrongRound is reduced, not eliminated.** New binary sustained: 39–48% of votes rejected
   (2,614–3,238/h). The remaining rejections are votes arriving for rounds the receiver already left
   (fast round cycling + the two round scales the baseline doc noted: local round-ends vs proposal
   rounds). The A/B whole-run WrongRound rate looks lower (237–1,127/h) only because the young chain
   finalizes in ~1–2 rounds with few votes per height — a confound, not a code advantage.
6. **Sample sizes are small for the tail metrics.** Sustained window: 118 blocks. Fault (c): one
   induction per binary. The 136 s longest gap (new) and the 19-min 1234 reference are single events.
   The cell replacement cut the A/B post-heal observation to 67 s.
7. **The 5 s sampling grid** puts the block-time median on the 5 s quantum and cannot resolve
   sub-5 s structure; multi-block jumps inside one interval are averaged (same class of limitation
   as the baseline's 30 s grid).
8. **The (c) induction tests the within-height round reset only.** It does not exercise the
   cross-height stale-round seeding (B3) as a stall mechanism — B3 was confirmed live as a round-64
   floor, but it did not stall this chain. A 1234-class reproduction would need the bootstrap hundreds
   of rounds ahead *and* pivotal-power shortage *and* longer observation, and was out of scope here.

## 7. Cell replacement 18:22:35 UTC — what died, what survives

- The VM cell was replaced at ~18:22:35 UTC (uptime reset to 0 at 18:22:57, /tmp wiped, all processes
  killed). Last local log lines: Part J node1 18:22:33.763 (height 254), A/B node1 18:22:35.299
  (height 84, round 64). All Part J measurements, all four faults, and the A/B fault (c) were complete
  before the cell died; all data is in `~/workspace` (persistent) and is analyzed above.
- **The LIVE Part I chain is DOWN as of 18:24:23 UTC** (read-only `ps` check: no `sicash-node`
  processes, no SSH tunnels 19333/19443). This subagent did NOT touch it (task forbids it) and did NOT
  restart anything live. The watchdog cron should restore it as it has ~21 times before; **the parent
  agent must verify the live-chain restore** — that is outside this task's scope and is flagged here
  rather than acted on.
- Local nodes were NOT restarted after the cell death — the proof run is complete as designed.

## 8. Raw data paths

- Workdir: `~/workspace/sicash-partj-localtest/` — `run-log.md` (every command + timestamp),
  `genesis.txt`, `analyze.py`, `sampler.py`, `timestamper.py`, `start-node.sh`, `fault-d-watcher.sh`,
  `fault-d.log`, `node1.log` / `node2.log` / `node3.log` (timestamped, 1 ms),
  `samples-partj.tsv` (5 s), `health-partj.tsv` (30 s), `ps-partj.tsv` (60 s).
- A/B control: `~/workspace/sicash-partj-localtest/ab-old/` — same layout, tag `abold`
  (`genesis.txt`, `node1/2/3.log`, `samples-abold.tsv`, `health-abold.tsv`, `ps-abold.tsv`).
- References: `~/workspace/sicash/docs/partj-10x/audit.md`,
  `~/workspace/sicash/docs/partj-10x/baseline-measurements.md`,
  `~/workspace/sicash/DECISIONS.md` (ADR-111–117),
  `~/workspace/sicash/docs/testnet/genesis-launch-2026-12-06-parti.txt`.
