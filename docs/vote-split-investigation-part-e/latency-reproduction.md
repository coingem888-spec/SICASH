# Latency reproduction — SICASH Part E live wedge

> Worker: latency-reproduction only. No live-chain interaction (no SSH,
> no live datadir, no live ports). No code shipped: the sweep ran the
> ADR-106 binary at HEAD `b90def7`; the vote-logging runs used a
> snapshot of the vote-logging worker's uncommitted logging patch
> (see §1.3). No chain parameters changed. Nothing committed.
>
> Headline: **(a)+(f) DOES wedge under injected latency — at 300 ms,
> height 148, for 1,825 s (to the end of the 2,400 s budget) — but the
> wedge is NOT a deterministic latency threshold: at 500 ms the chain
> never wedged, and three repeat runs at 300 ms never wedged either.
> The §2.3 timing model (code-analysis.md) does not predict this:
> its premises fail in two measured ways — 33–37% of proposals
> bypass the jitter delay entirely (mid-round solves), and ~24–37%
> of received votes are discarded as `WrongRound`.**

## 0. Setup

### 0.1 Testnet (matches Part E)

2 nodes, bonded **1,230 / 820** (total 2,050, quorum 1,367 — the live
Part E split, 60/40; neither node alone can finalize), both mining,
S=100,000 / H=43,200, epoch 1,440, halving 730, fresh test chain id
`0x5349434153480021`. Same 30 s miner re-prepare cadence (ADR-095).
Separate local datadirs/ports per run; never the live datadir or ports.

### 0.2 Binaries

| Binary | SHA256 | Source |
|---|---|---|
| Sweep binary (`sicash-node`) | `c9f59364cfa8ae859352eb9dc0b83829b9265b7c637e7ab53dad7f8274fa9d1f` | Scratch clone `~/workspace/sicash-latency-scratch`, HEAD `b90def7` (ADR-106 fix), `cargo build --release -j 2 --bin sicash-node` |
| Vote-logging binary | `2dba49b5a51cb355a6a64c24c0b093add823f06cc4cc7981a6fa88162ab0425a` | Scratch clone `~/workspace/sicash-latency-scratch-votelog`, HEAD `b90def7` + the vote-logging worker's uncommitted patch copied file-for-file (`crates/sicash-consensus/src/engine.rs` sha `38fa6a05ae1580482f388d54db52aa50afbc3541bbbbeb3c59f7cdd58ab1045a`, `crates/sicash-node/src/node.rs` sha `ed05d14b5969c4e0350c54543ba0b149acc82de8908a72245a5504b8a81d21d7`; `git diff --stat`: 622 insertions, 2 files). Logging only (`eprintln!` per vote/race/round-end, code-analysis §4 L1–L7); no behavior change. |

### 0.3 Latency mechanism — userspace delay proxy (tc unavailable)

`tc qdisc add dev lo root netem` fails on this VM with
`RTNETLINK answers: Operation not permitted` (no `CAP_NET_ADMIN`
despite uid 0); raw-socket `ping` is likewise denied. So all
inter-node bytes go through a userspace TCP delay proxy
(`latency-testnet.py`, class `DelayProxy`): node1 bootstraps to the
proxy port, the proxy forwards to node0's real P2P port, delaying
**every chunk in each direction by L ± J ms** (drawn per chunk,
uniform; delivery order preserved per direction via a monotonic
`deliver_at`, i.e. a FIFO delay line). The proxy is byte-stream
level only — TLS is end-to-end between the nodes; it never parses,
modifies, or terminates traffic.

**Why the proxy carries 100% of consensus traffic** (verified in
code before relying on it):
- `register()` (`sicash-networking/src/lib.rs`) keeps the FIRST
  connection per peer and drops duplicates, so node0's maintenance
  dial to node1's real listen addr (learned from Hello) can never
  create a bypass connection: the proxied node1→node0 connection is
  registered first (node0 cannot learn node1's addr before the
  proxied Hello arrives).
- `maintenance()` (`sicash-node/src/node.rs`) skips dialing addrs of
  already-connected peers, so node1 never dials node0's real addr.
- Verified per run: the proxy log's byte counts (all consensus
  bytes flow through conn 1; see §4) and peers 1/1 throughout.

**Verified applied delay** (proxy log, `deliver_ts − recv_ts` per
chunk): median within 1–9 ms of configured L in every run, p90
within L+J, max exactly L+J (e.g. L300: median 304 ms, p90 362 ms,
max 375 ms = 300+75). No queueing blow-up — the FIFO delay line
behaves, and the effective network latency is the configured L.

**Known noise:** node0 sometimes learns the proxy port from node1's
`Peers` reply (node1's bootstrap addr) and dials it ~every 6 s
(128 failed self-dials in the control run: `dial 127.0.0.1:19735
failed: bad hello: peer closed connection…` — node0 dialing *itself*
via the proxy; the handshake fails because the peer id is its own).
These carry only 4–5 handshake chunks each, never complete, carry
no consensus messages, and cannot bypass the proxy (they go *through*
it). They are excluded from the vote/race analysis by construction
(they produce no log lines in the nodes beyond the dial failure).
In the L100-partial, L500 and votelog3 runs node0 never self-dialed
at all — the phenomenon is intermittent and immaterial.

### 0.4 Measurement method

Node logs have **no timestamps** (plain `println!`/`eprintln!`), so
the driver timestamps every log line as it is read (wall clock, ms).
Both nodes run on this VM, so both logs share one clock and
cross-node timestamp differences are meaningful (unlike live).
Heights are sampled every 5 s from `status.json`. The driver also
logs every proxy chunk (`recv_ts deliver_ts dir conn size`).

**"Final height 199" note:** every run that hit the target shows
status height 200 but a last finalized *log line* of 199. That is a
1-block log-flush race at shutdown (the driver terminates the nodes
right after the sampler sees status 200, before the reader thread
flushes the height-200 line), not a missing block: 200 heights
(0–199) finalized. "Final height" in the tables below is the last
finalized log line; the run reached status height 200 unless stated.

**`rej→final` metric blind spot (read this before quoting §2):**
the driver's rejection→finalization latency only counts rejections
that HAVE a subsequent finalization. In the L300 wedge, the 558
rejections at the stuck height have no following finalization and
are EXCLUDED from that metric — the reported median/p90/frac<2s
there describe only the pre-stall rejections. §2 gives the corrected
counts (748 total rejections, 558 unresolved).

### 0.5 Runs

Sweep (binary `c9f59364…`, budget 2,400 s, early stop at height 200):
control (1 ms), L50, L100, L200, L300, L500 — plus L100-partial
(killed by a VM cell replacement at t=560 s, height 176; salvaged).
Vote-logging runs at L300 (binary `2dba49b5…`): L300-votelog (full),
L300-votelog2-partial (killed by a second cell replacement at t=560 s,
height 155; salvaged), L300-votelog3 (full). Two cell replacements
hit this work (11:19 UTC and ~13:24 UTC); the sweep script is
resume-safe (skips levels with `SUMMARY.md`) and all artifacts
survived in `~/workspace/sicash-latency-runs/`.

## 1. Per-run results

### 1.1 Sweep table

| Run | L (ms) | Wall (s) | Heights | Stalls >60 s | Longest stall | Own-proposal rejections | Rej / height | Stale-job retirements | Rej→final median (s) | Rej→final frac <2 s |
|---|---|---|---|---|---|---|---|---|---|---|
| control | 1 ± 0 | 1,031 | 200 | 0 | — | 39 | 0.196 | 0 | 0.103 | 1.000 |
| L50 | 50 ± 10 | 707 | 200 | 1 (65 s @197) | 65 s | 52 | 0.261 | 0 | 0.107 | 1.000 |
| L100 | 100 ± 25 | 657 | 200 | 0 | — | 77 | 0.387 | 0 | 0.175 | 1.000 |
| L100-partial | 100 ± 25 | 560 | 176 | 0 | — | 70 | 0.398 | 0 | 0.187 | 1.000 |
| L200 | 200 ± 50 | 782 | 200 | 0 | — | 129 | 0.648 | 0 | 0.133 | 1.000 |
| **L300** | **300 ± 75** | **2,402 (budget)** | **147 finalized** | **1** | **1,825 s @148** | **748 total (190 pre-stall + 558 unresolved)** | **1.293\*** | **32 (19+13)** | **0.223\*** | **1.000\*** |
| L500 | 500 ± 125 | 1,112 | 200 | 0 | — | 338 | 1.698 | 2 | 0.318 | 0.997 (max 2.122 s) |

\* L300's `rej/height`, `rej→final` median and frac<2 s are computed
over the 190 pre-stall rejections only (see §0.4). True totals:
748 rejections; 558 unresolved at height 148.

Finalize-gap medians by height band (s): control 0.91 / 1.40 / 2.74 /
8.97 (bands 0–50 / 50–100 / 100–150 / 150–200); L50 0.68 / 0.93 /
1.70 / 4.75; L100 0.80 / 1.08 / 2.06 / 6.08; L200 1.25 / 1.67 / 1.90 /
4.76; L300 1.60 / 2.67 / 2.65 / — (never reached 150); L500 2.59 /
2.55 / 2.80 / 5.19. Gaps grow with height in every run (DAA raises
difficulty: solves take seconds by height ~150, tens of seconds past
~190) — that is solve time, not consensus; the consensus signal is
the stall column and the rejection counts.

### 1.2 The L300 wedge, in detail

- Height 147 finalized 11:55:48 UTC (run t≈571 s). Height 148 never
  finalized. Stall 1,825 s (30.4 min) to the end of the 2,400 s
  budget (12:26:19 UTC). Both nodes agreed on height 148 the whole
  time (no fork; peers 1/1 throughout).
- **558 unresolved own-proposal rejections** after the last
  finalization (node0 235, node1 323), **18.3/min** sustained over
  1,829 s. Pre-stall rate was already 1.284 rejections/height.
- **32 stale-job retirements** (node0 19, node1 13): the ADR-095
  30 s re-job churned 32 fresh block hashes at height 148 and none
  finalized. The re-job does NOT heal this stall.
- Proposal rounds kept advancing (~2.11 s/round; peer-rejection
  lines show rounds 109 → 457 at height 148 — the round counter is
  the cumulative network round, see §3.3).
- In the first ~30 s of the stall, node1 lost the race to the SAME
  node0 block hash (`11146d94…`) 8+ times while node0 logged no
  own-rejections: node0's block sat accepted in node1's engine for
  minutes while node1 kept proposing its own blocks and losing.
  The loser held the winner's block and still never finalized.
- Applied proxy delay during the stall: median 304 ms, p90 362 ms,
  max 375 ms — the network was behaving exactly as configured.
  CPU load ~0.8, nodes ~22–29% CPU each: no starvation.
- Stall arrival margins (latest ≥400 B chunk to the loser in the
  2 s before each stall rejection): median 0.637 s, p90 1.402 s,
  max 1.97 s (n=312); 246/558 stall rejections had NO ≥400 B chunk
  to the loser in the prior 2 s — the winner's block had been
  sitting in the loser's engine for multiple rounds by then.
- Stall round-offsets (rejection time − loser's own finalize of
  147, mod 2 s): median 1.033 s, 48.7% in [0,1 s).

### 1.3 Vote-logging runs at L300 (binary `2dba49b5…`)

| Run | Wall (s) | Heights | Stalls | Rej | Rej / height | Vote recv | WrongRound | Round ends polka=none |
|---|---|---|---|---|---|---|---|---|
| L300-votelog | 867 | 200 | 0 | 183 | 0.92 | 1,746 | 532 (30%) | 404/471 (86%) |
| L300-votelog2-partial | 560 | 155 | 0 | 188 | 1.221 | 1,158 | 275 (24%) | — (see note) |
| L300-votelog3 | 1,022 | 200 | 0 | 203 | 1.02 | 2,056 | 765 (37%) | 531/615 (86%) |

None of the three wedged. Vote detail is in §3; the full
per-run vote analysis is saved as `vote-analysis.txt` in each run
dir (`~/workspace/sicash-latency-runs/L300-votelog*/`).

### 1.4 What did NOT wedge

- **L500 (500 ± 125 ms) never wedged**: 200 heights in 1,112 s,
  0 stalls, despite the HIGHEST split rate in the sweep (1.698
  rejections/height) and the longest rej→final tail (max 2.122 s,
  one height took just over one round). Only 2 stale-job
  retirements in the whole run.
- **L50's single 65 s stall (@197) is solve-bound, not consensus**:
  during those 66 s there were **0 own-proposal rejections and 0
  retirements** — nobody was proposing at all (both miners grinding
  a hard DAA block, k≈12). Same signature as the prior fixed2 run's
  late-height solve-bound stalls.
- Control reproduces the prior no-wedge result at the new 60/40
  split: 200 heights, 0 stalls, 0.196 rejections/height.

## 2. Verdicts

### (a) Does (a)+(f) wedge under injected latency? At which level, at what height?

**YES — at 300 ms, height 148, 1,825 s and counting (budget end).**
But the wedge is **not a deterministic latency threshold**:

- Wedge incidence at L=300 ms: **1 in 4 runs** (sweep L300 wedged;
  votelog1, votelog2-partial, votelog3 did not). Across the four
  L300 runs: 1 wedge in ~700 heights.
- At L=500 ms (higher latency, higher split rate) the chain never
  wedged in 200 heights.
- Split rate (rejections/height) rises monotonically with L
  (0.196 → 0.261 → 0.387 → 0.648 → ~1.0–1.3 → 1.698), yet
  wedging does not follow the same monotone order. The wedge is a
  stochastic phase event (§3.4), not a threshold crossing.
- The live Part E wedge (height 190, hours) is consistent with
  this: the chain fell into the bad phase and stayed there. The
  local reproduction shows the bad phase exists at realistic
  latency (300 ms one-way, well inside the plausible live budget)
  and, once entered, does not self-heal within 30 minutes despite
  32 fresh hashes from the 30 s re-job.

### (b) Proposal arrival times vs the [0,1000 ms) delay draws. Is the window too short?

**No — the window is not too short in the §2.3 sense, and the
measured failure is elsewhere.** Direct measurements (vote-logging
runs, same node clock — no proxy-chunk heuristic needed):

- Delay draws are uniform [0,1000 ms) as designed: median
  414 / 495 ms across runs, min 0–1 ms, max 996 ms.
- Tick quantization (elapsed − delay at propose time): median
  73–81 ms (the expected 0–100 ms from the 100 ms tick grid).
- **But the delay only applies to 63–67% of proposals.** In
  33–37% the node proposes long after the delay expired:
  elapsed−delay p90 537–649 ms, max ~2 s. That tail is the
  **mid-round-solve bypass** (§2.4 of code-analysis.md): the
  solution arrives mid-round, the gate is already satisfied, the
  node proposes immediately. Measured split: gate-applied 418/666
  (62.8%), 395/598 (66.1%), 483/721 (67.0%); mid-round 37.2% /
  33.9% / 33.0%.
- Peer proposals arrive at median **735–739 ms** into the
  receiver's round (p90 1,131–1,535 ms, max ~2.1 s — arrivals
  after the nominal 2 s round end, i.e. the receiver's round
  started later than the sender's).
- Paired race margins (own propose elapsed − peer arrival
  elapsed, same node/round): median +147 / +240 / +360 ms,
  peer-first 64–69% — the peer's proposal usually arrives before
  the node's own propose attempt, yet the round still splits
  ~1/height because the node proposes its own block anyway when
  its solution is already pending, or re-splits the next round
  after a fresh solve.
- The §2.3 model predicts P(split/round) = 0.2% at L≈1 ms, 19%
  at 100 ms, 51% at 300 ms, 75% at 500 ms. Observed rejections
  per height (0.196 at L≈1 ms!) are ~100× the model's control
  prediction: even at ~1 ms latency, ~20% of heights split. The
  model's "both solutions pending at round start" premise fails
  in every run — solutions arrive mid-round and bypass the delay.
  The model also predicts convergence in ~2 rounds at L=300 ms;
  the wedge ran 400+ rounds without converging. **The model is
  falsified as a predictor of liveness; the window W=1000 ms is
  not the binding constraint.** (For reference: applied network L
  at the wedge was 300±75 ms, far below W — the L≥W deterministic
  no-op case never occurred in any run.)

### (c) Phase-locked mining cycles?

**No phase-lock in the 30 s re-job retirements; cycle starts are
synchronized but solve times desynchronize the proposes.**

- Retirements are NOT synchronized across nodes. L300 (the only
  run with many retirements): 32 retirements, only 3 pairs within
  60 s of each other, median paired |Δt| = **40.5 s**; retire
  counts differ per node (19 vs 13). L500: 1 pair, |Δt| = 0.044 s
  (n=1 — a single coincidence, not evidence). All other runs: 0
  retirements.
- The 30 s retire timer fires per node off ITS OWN idle timer,
  which depends on its own solve/loss history — so the cadences
  drift apart. What IS synchronized is the cycle START: both nodes
  start grinding a fresh job within ~L of each other after each
  height finalizes (both learn of finalization within one transit).
  But the solve times are independent RandomX draws (exponential,
  mean μ = seconds at heights ~150), so the propose moments spread
  over the round and across rounds — and 33–37% of proposes are
  mid-round bypasses (§2b).
- The `held_peer=true` rate (engine already held a peer proposal
  at propose time) is 214/666 (32%) — in a third of attempts the
  node is already too late before it even proposes.

### (d) When a node loses a proposal race, does it prevote the peer's block and finalize — or do votes get lost?

**In the converging regime: it DOES finalize, via polka — votes are
not the blocker there. In the wedge regime: unobserved directly
(no vote logging in the sweep binary), but the vote-logging runs
show the vote path is already badly degraded, and the wedge's
signature is consistent with the loss persisting.**

Converging regime (3 vote-logging runs, L300, 555 heights total):

- Lost races resolve fast: rej→final median 0.22–0.23 s,
  frac <2 s = 1.000 in all three runs.
- In the race→finalize window of each rejected race, a polka
  formed (max accepted-prevote tally ≥1,367) in 101/183, 111/188
  and 115/203 cases (55–59%). The remainder resolve without an
  observed polka — those are lagging-node races where the node
  finalizes by adopting the peer's gossiped `Finalized` block
  (its own race happened after the peer already finalized the
  height).
- **WrongRound discards inside resolving windows: 1, 1, and 0
  across the three runs.** When a lost race resolves, essentially
  no vote is discarded in that window.
- But overall vote loss is heavy: **24–37% of all received votes
  are discarded as `WrongRound`** (votelog1 532/1,746 = 30%;
  votelog2-partial 275/1,158 = 24%; votelog3 765/2,056 = 37%).
  Breakdown: precommit WrongRound dominates (380/532,
  251/275, 521/765) — mostly the timeout nil-precommits arriving
  a round late, harmless by themselves. **Prevote WrongRound is
  152/888 (17%), 24/587 (4%), 244/1,042 (23%)** — the rate varies
  widely run to run, which is itself the signal: it depends on
  the per-run round-phase offset (see below). Nearly all
  WrongRound gaps are exactly 1 (arrived one round late:
  e.g. 483 of 532 in votelog1); a minority have large gaps
  (up to 64–65 rounds — stale votes from long-past rounds).
- Rounds end with **polka=none 86% of the time** (404/471,
  531/615). Heights take median 4–5 rounds (mean 4.6–5.5, max 18
  in votelog1, **44 in votelog3** — a near-wedge height that did
  resolve). Nodes essentially never nil-prevote by choice (0 nil
  prevote casts; all nil votes are timeouts: 691–940 timeout
  votes per run vs 1,083–1,118 casts).
- Asymmetry flips between runs: in votelog1, node1's accepted
  prevotes completed a polka on receipt 248/351 times vs node0's
  127/372; in votelog3 it was node1 323/419 vs node0 106/367.
  Which node's rounds run ahead (and therefore discards the
  other's votes) is a per-run random variable.

Wedge regime (sweep L300, no vote logging — the gap):

- The loser's block was held for 1,825 s with 558 unresolved
  rejections and 32 fresh hashes, yet nothing finalized. Either
  (i) the loser's prevotes for the winner's block kept missing
  their rounds (WrongRound) round after round, or (ii) the loser
  kept re-splitting before the winner's block could finalize
  (fresh solve → immediate propose → new split, §2.4 bypass).
  The vote-logging runs prove BOTH mechanisms are live at L300
  (prevote WrongRound 4–23% per run; bypass re-splits 33–37%
  of proposes), and the wedge's stochasticity (1 in 4 runs at
  identical latency) points at the round-phase offset locking
  into a bad attractor rather than either mechanism alone.
- **The decisive discriminator — a wedged vote-logging run —
  was attempted three times and never wedged.** This is reported
  as an open gap, not papered over: the wedge-regime vote fate
  (WrongRound vs re-split) is still unobserved directly.

## 3. What this means for the §2.3 model and the fix

1. The §2.3 model is falsified as a liveness predictor: it
   assumes both solutions pending at round start (fails 33–37%
   of the time), assumes votes land in-round (fails 24–37% of
   the time), and predicts convergence in ~2 rounds at L=300 ms
   (observed: 400+ rounds, 1,825 s, no convergence in 1 of 4
   runs). The W=1000 ms window is not the binding constraint —
   effective L at the wedge was 300 ms.
2. The wedge needs no exotic cause: at L=300 ms the chain runs
   ~4–5 rounds/height with an 86% no-polka round-end rate, and
   occasionally the round-phase offset locks into a regime where
   every round splits and the resolving votes keep missing. The
   30 s re-job cannot heal it (32 fresh hashes, 0 finalizations)
   because each fresh solve re-splits within ~μ of the loss.
3. The non-monotonicity (L500 fine, L300 wedged) is expected
   under the phase-lock picture and inexplicable under a pure
   latency-threshold picture: larger L shifts the phase but does
   not monotonically worsen it — and larger round-start offsets
   can even help (§2.5: the lagging node jumps to the leader's
   round and adopts its block).
4. Candidate fixes (§6 of code-analysis.md) in light of this:
   - (1) hold-mid-round-solutions + wider window with longer
     rounds directly addresses the two measured failures (37%
     bypass; votes arriving a round late). It is the only
     candidate that touches both.
   - (4) cross-round tie-break (deterministic convergence one
     round after a split) addresses the stochasticity itself: it
     does not care about phase.
   - (6) vote re-broadcast on round timeout addresses the
     measured 24–37% WrongRound loss, but only its symptom.
   - (0) verify the live binaries remains a precondition for any
     live conclusion (this work is local-only and says nothing
     about which binary the live nodes run).

## 4. Artifacts (all under `~/workspace/sicash-latency-runs/`)

- Driver + proxy + analysis: `latency-testnet.py`,
  `vote-analysis.py`, `run-sweep.sh` (resume-safe).
- Sweep runs: `control/`, `L50/`, `L100/`, `L100-partial/`,
  `L200/`, `L300/`, `L500/` — each with `node0.log`,
  `node1.log` (timestamped), `proxy.log` (per-chunk
  recv/deliver times), `heights.csv`, `SUMMARY.md`,
  `analysis.json`, `meta.json`, `genesis.txt`.
- Vote-logging runs: `L300-votelog/`,
  `L300-votelog2-partial/`, `L300-votelog3/` — same plus
  `vote-analysis.txt`.
- Scratch clones (throwaway, never pushed):
  `~/workspace/sicash-latency-scratch/` (sweep binary),
  `~/workspace/sicash-latency-scratch-votelog/` (vote-logging
  snapshot). Main repo untouched except this doc (no commit).

## 5. Open gaps (honest)

- **No wedged vote-logging run.** Three attempts at L300, none
  wedged. The wedge-regime vote fate (WrongRound vs re-split)
  is inferred, not observed.
- **One L300 wedge is a single sample.** Wedge incidence at
  L300 is 1/4 runs (1/~700 heights); the confidence interval is
  wide. More L300 repetitions would pin the rate down.
- **No levels above 500 ms run.** The task's sweep topped at
  500 ms; the L≥W deterministic no-op case (code-analysis §2.3)
  was never exercised. It is a model prediction, not a
  measurement.
- **Round-phase offset never measured directly.** It is inferred
  from WrongRound rates, the leader/lagger asymmetry flipping
  between runs, and proposal-recv elapsed times (median 735 ms,
  max >2 s). A direct round-start-offset measurement would need
  per-node round-start logging (not present).
- **The `rej→final` metric in `analysis.json` excludes
  unresolved rejections** (see §0.4); use the corrected counts
  in §1.1/§1.2 for the wedge.
