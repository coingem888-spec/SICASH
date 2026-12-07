# Code analysis — SICASH Part E live wedge (why local ≠ live)

> Worker: code-analysis only. No code changed, no live-chain interaction, no tests run.
> Repo HEAD: the ADR-106 tree (commit `ec84fa7` + chain-id constant commit `cbc0b98`,
> chain `6001401926297059333`). All line numbers are against that tree.
> Prior findings: `docs/vote-split-investigation/FINDINGS.md` (Part D) and ADR-106 in
> `DECISIONS.md:6609-6621`.

## 0. The central puzzle, stated exactly

The ADR-106 fix passed a local 2-node testnet (height 262, 0 wedges) and the live
Part E chain wedged at height 190 with the same vote-split signature (per the task:
31× `own proposal rejected: a different proposal was already accepted for this round`,
20 distinct hashes; MEMORY.md records the same signature as 19× / 11 distinct hashes
— the two counts disagree, presumably different windows/nodes; the signature, not the
count, is what matters).

Working the timing model out exactly (§2) gives an uncomfortable result: **for any
one-way proposal latency L below the 1000 ms jitter window, the fix should converge
within ~1–2 rounds** (expected rounds to converge = 1/(1−p), p = 2L/1000 − (L/1000)²;
even at L = 500 ms that is ~4 rounds, ~8 s). A wedge lasting hours therefore means
**at least one premise of the model fails live**. This document derives the model
precisely, lists the premises, and ranks what could be breaking them. The honest
verdict up front: the code cannot distinguish the candidates — the votes are logged
nowhere, the live latency was never measured, and neither live binary's SHA was
verified in the evidence available to this worker. §4 + §5 give the measurements that
would discriminate; §6 ranks the fixes.

Live parameters used throughout: bonded 2,050 (VM ~1,230 / bootstrap ~820),
quorum = floor(2·2050/3)+1 = **1,367** (`quorum_threshold`, `crates/sicash-consensus/src/lib.rs:162-166`),
so neither node alone can finalize. Rounds ~2 s. Both nodes mining.

---

## 1. (a) The exact vote path

### 1.1 Where votes are counted

- **Tally storage:** `Engine::tally(round, vote_type)` returns power per block-hash-or-nil
  (`crates/sicash-consensus/src/engine.rs:724-750`); `has_quorum` compares against
  `quorum_threshold(total_power)` (`engine.rs:744-751`).
- **Own prevote:** `take_prevote` (`engine.rs:1054-1073`) — at most one per round
  (`prevoted_round` guard). Choice is `prevote_choice` (`engine.rs:1078-1104`):
  prevote the currently-held proposal (or the locked value per ADR-014), nil only if
  the proposal's timestamp is >120 s in the future (`is_too_far_in_future`) or if
  already prevoted; wait (`None`) if no proposal is held yet. The own vote is recorded
  in the tally immediately (`record_own_vote`, `engine.rs:1140-1160`) and signed +
  broadcast by the node (`emit_vote`, `crates/sicash-node/src/node.rs:1538-1544`).
- **Own precommit:** `take_precommit` (`engine.rs:1199-1238`) — at most one per round.
  `precommit_choice` (`engine.rs:1243-1251`) returns a block hash **only if a prevote
  quorum (polka) for that hash exists in this round**, else nil if nil has a polka,
  else `None` (wait). Casting a block precommit **sets the lock**
  (`locked = Some(LockedValue { block_hash, round })`, `engine.rs:1206-1211`) and, if
  the node's own precommit completes the quorum, finalizes immediately
  (`engine.rs:1231-1235`, the Phase 3 correction).
- **Incoming votes:** `on_vote` (`engine.rs:1275-1340`) — verifies signature and set
  membership, rejects `WrongHeight` / `WrongRound` (**votes never jump rounds**,
  `engine.rs:1290-1298` — contrast proposals, §1.3), dedups by voter, detects
  double-signs. A precommit quorum for a hash finalizes via `finalize_by_hash`
  (`engine.rs:1330-1335`).
- **Finalization:** `finalize_by_hash` (`engine.rs:1340-1375`) finalizes only when the
  block is the currently-held proposal; otherwise it records `pending_finality` and
  `maybe_finalize_pending` (`engine.rs:1379-1390`) finalizes when the proposal arrives.
  A precommit quorum for **nil finalizes nothing**.

### 1.2 Quorum arithmetic in the split

| Side | Power | vs quorum 1,367 |
|---|---|---|
| VM prevote for VM block | ~1,230 | short by ~137 |
| Bootstrap prevote for bootstrap block | ~820 | short by ~547 |
| Both prevoting the *same* block | 2,050 | polka ✓ → precommit → finalize |

In a split round each node prevotes its own block, so **no polka forms for any hash**,
`precommit_choice` returns `None`, and at the 2 s timeout `force_round_end`
(`node.rs:1546-1560`) calls `prevote_timeout` (`engine.rs:1109-1128`, returns `None`
— already prevoted) and `precommit_timeout` (`engine.rs:1254-1273`, **nil precommit**),
then `advance_round` (`engine.rs:1453-1458`): round+1, proposal/prevoted/precommitted
cleared. **Lock state is untouched by a split**: the lock is set only in
`take_precommit` (`engine.rs:1206`) and cleared only on height advance
(`engine.rs:1490`); since no polka ever forms, no lock ever forms — lock persistence
is irrelevant here (as ADR-106 already concluded). Next round repeats with fresh
prevote/precommit slots and the same two pending solutions.

### 1.3 The proposal path that feeds the vote

- `on_proposal` (`engine.rs:961-1040`): rejects `AlreadyFinalized`, `WrongHeight`,
  `WrongRound` (proposal round < engine round). A **higher-round proposal jumps the
  engine** (`jump_to_round`, `engine.rs:1041-1050`, clears proposal + vote flags, keeps
  lock/history) — in PoW mode ANY proposer with a valid PoW solution may jump it
  (`engine.rs:984-1009`); the designated-proposer check is skipped in PoW mode
  (`engine.rs:1016-1022`). Same-round: **first-seen-wins** — if the engine already
  holds a different block, `DuplicateProposal` (`engine.rs:1022-1028`); same hash is
  idempotent-accepted.
- Node side: `handle_inbound`, Proposal arm (`node.rs:1897-1930`) — proposals for a
  higher height trigger sync; same-height proposals update `highest_round_seen`, pass
  gossip dedup (`gossip.mark_seen`, `crates/sicash-node/src/gossip.rs:97-132`), then
  reach the engine; accepted proposals are re-broadcast, rejected ones logged
  (rate-limited, `node.rs:1922-1929`).
- **Own proposals:** `act()` (`node.rs:1334-1496`) → `propose_block` (`node.rs:1505-1536`)
  feeds the node's own block to its own engine first; on rejection it logs
  `own proposal rejected: {e}` (`node.rs:1530`) and the caller **drops the job and the
  pending solution** (`node.rs:1440-1448`). That log line is therefore the exact
  signature of *losing* the proposal race in a round: the peer's block was already
  accepted when the node tried to propose its own.

### 1.4 The sharpest puzzle in the live evidence

A lost race should be *good* news: the loser holds the peer's block, prevotes it in
the same `act()` tick (prevote runs after propose, `node.rs:1470-1478`), the winner
prevotes its own, polka 2,050 ≥ 1,367 forms, both precommit, the height finalizes
**within that round**. The live log shows ~31 lost races and no finalization. So one
of these must be true, and the code cannot tell which:

1. **The loser's prevote for the peer's block never completed a quorum** — the
   winner's prevote was lost in transit, or arrived in a different round and was
   discarded as `WrongRound` (`engine.rs:1290-1298`), or the round advanced before
   the votes arrived; or
2. **Each loss was followed within the same round-window by a fresh solve + re-split**
   (§3) — possible only if solve times are ~1 s or less, so the "loser has nothing
   to propose" window is shorter than a round; or
3. **The losses happened on different rounds/nodes in a pattern where neither side
   ever held the other's block at vote time** — e.g. both nodes' proposals crossing
   in flight with round offsets (§2.4).

This is the single most diagnostic question for the follow-up (§4): *in the rounds
where `own proposal rejected` fired, what did the vote tallies show?* Nothing in any
log answers it today.

---

## 2. (b) The timing model

### 2.1 When the delay is drawn — exactly

- **Seed:** per-process, OS entropy at `open()` (`node.rs:931-944`): `getrandom::fill`
  of 8 bytes; fallback wall-time ^ pid. Two nodes therefore draw independent delays.
  The seed is fixed for the process lifetime (a restart re-draws it).
- **Draw:** `pow_propose_delay(seed, height, round)` (`node.rs:89-98`) — deterministic
  splitmix64 mix of `(seed, height, round)`, uniform in `[0, POW_PROPOSE_JITTER_MAX)`
  = **[0, 1000 ms)** (`node.rs:77`). Same (seed, height, round) ⇒ same delay, which is
  what makes the gate unit-testable — but it also means the delay is a fixed number
  per round, not re-rolled within a round.
- **When:** in `act()`, lazily, on the first tick where the node holds a pending
  solution in a (height, round) it has not drawn for yet
  (`node.rs:1417-1421`: `if self.propose_delay_key != key { ... draw ... }`, where
  `key = (engine.height(), engine.round())`). The drawn value is cached in
  `propose_delay` until the key changes.
- **Gate:** `if self.round_since.elapsed() >= self.propose_delay` (`node.rs:1422`) —
  the node proposes its own block once the time since round start reaches the drawn
  delay. `round_since` is reset when the engine round (or height) changes
  (`node.rs:1270-1278`, tracked step after `act()`; also set directly in
  `force_round_end`, `node.rs:1546-1560`).
- **Round the proposal is made at:** `propose_round()` (`node.rs:1498-1504`) — the
  max of the node's own engine round and `highest_round_seen` (capped at own+64).
  Note the delay key uses the **engine** round while the proposal may go out at a
  **higher** round; a lagging node therefore proposes at the network's round with a
  delay drawn for its stale local round (see §2.4).

### 2.2 When `propose_round()` fires relative to round start

`act()` runs once per main-loop tick: `TICK = 100 ms` (`node.rs:66`), and the loop
order per tick is: drain inbox → `handle_inbound` (proposals/votes reach the engine
here) → `maybe_prepare_mining_job` → `act()` (propose/prevote/precommit) →
`maybe_apply_finalized` → round-timeout check (`node.rs:1212-1330`). So within a tick,
**inbound proposals are processed before the node's own proposal decision** — a peer
proposal that arrived during the tick is already in the engine when `act()` decides.
But the gate itself is evaluated only once per tick, so the effective proposal time
is the first tick boundary at or after `round_start + delay`: proposal times are
**quantized to the 100 ms tick grid**. If both nodes' tick phases are aligned (both
started together, both sleep 100 ms — and the (a)-only finding in FINDINGS.md already
established that tick phases stay aligned forever), the quantization is shared, not
independent.

### 2.3 Expected arrival-time difference vs the window

Let the two nodes' round starts be aligned (the phase-locked case) and both hold a
pending solution at round start — the case the ADR-106 symmetry argument assumes.
Node A proposes at round-start + d_A, node B at + d_B, d_A, d_B iid uniform [0, W),
W = 1000 ms. A's proposal reaches B's engine at d_A + L, where L is the effective
one-way latency (network + queueing + processing, §5). B accepts A's block iff
d_A + L < d_B (A's proposal arrives before B's delay expires); symmetrically for A.
The round **splits iff |d_A − d_B| < L**. For iid uniform draws:

> **P(split per round) = 2L/W − (L/W)²   (L < W);   = 1   (L ≥ W)**

| Effective one-way latency L | P(split / round) | Expected rounds to converge 1/(1−p) |
|---|---|---|
| ~1 ms (local testnet) | 0.2% | ~1.0 |
| 100 ms (ADR-106's live assumption) | 19% | ~1.2 |
| 150 ms | 28% | ~1.4 |
| 300 ms | 51% | ~2.0 |
| 500 ms | 75% | ~4.0 |
| **≥ 1000 ms** | **100% — deterministic** | **never** |

Three consequences:

1. **There is a hard threshold.** The mechanism only works while L < W. At L ≥ W the
   peer's proposal can *never* arrive before the local delay expires, so both nodes
   propose their own block in every round and the fix is a no-op. ADR-106's "transit
   ~100 ms over the live tunnel" (`DECISIONS.md:6616`) is an **unmeasured assumption**;
   nothing in the code or the logs pins L down (§5).
2. **Even below the threshold, the local/live gap is enormous.** Locally the race is
   won cleanly 99.8% of rounds; at a plausible live L of 200–500 ms effective, every
   3rd–4th round splits. A split round is harmless *if the next round re-draws* — but
   see §2.4/§3 for why the re-draw may not be independent live.
3. **The window is short relative to the round.** W = 1000 ms is half the 2 s round.
   Any W ≥ ROUND_TIMEOUT is incoherent: if the round advances before the delay
   expires, the key changes and a fresh delay is drawn for the new round — the node
   may never propose in the round it drew for. So widening W requires lengthening
   ROUND_TIMEOUT in step (§6(i)).

### 2.4 The mid-round-solve bypass (the delay often does not apply at all)

The symmetry argument assumes both solutions are pending **at round start**. In the
live regime that is frequently false:

- The gate is `round_since.elapsed() >= propose_delay`. If a solution arrives at
  offset s into the round and s ≥ d (the drawn delay), the node **proposes
  immediately** — the delay is bypassed entirely. For s ~ uniform over the 2 s round
  and d ~ uniform [0, 1000 ms), P(bypass) ≈ 75%.
- At height 190 the chain is young (DAA from genesis; blocks were finalizing in
  seconds), so solve times are ~seconds against 2 s rounds: solutions routinely
  arrive mid-round. Locally, solves were effectively instant at low heights, so both
  solutions were always pending at round start and the delay always applied. **The
  local testnet therefore exercised the mechanism in its best case and never in the
  mid-round-arrival case.**
- A fix for this is a mechanism in its own right (§6(vi-f)): hold a solution that
  arrives mid-round until the next round, then apply the fresh delay.

A second, subtler bypass: the delay is keyed on the **engine** round, but the node
proposes at `propose_round()` (up to `highest_round_seen`). A node whose engine round
lags the network proposes with a delay drawn for a stale round whose `round_since`
is long past — the gate is already satisfied, so it proposes instantly at the
network's round. Round lag is common after restarts and stalls.

### 2.5 Round offsets: helpful in theory, dangerous for votes

Rounds are local `u32` counters driven by local 2 s timers; there is no round
synchronization. An offset Δ between the nodes' round starts shifts the race
(§2.3 with d_B replaced by Δ + d_B): a large offset *helps* convergence, because the
lagging node jumps to the leader's round on proposal receipt (`jump_to_round`,
`engine.rs:1041-1050`) and adopts the leader's block. But **votes do not jump**:
`on_vote` rejects any vote whose round ≠ the engine's current round
(`engine.rs:1290-1298`). So in any round where the nodes' round counters differ at
vote time, the votes are silently discarded as `WrongRound` — and, per §1.4, a lost
race that should finalize can fail to finalize exactly this way. Proposal receipt
re-syncs rounds, so offsets should be transient — *unless proposals stop arriving*,
e.g. during tunnel outages (§5) or while both miners are idle (§3).

---

## 3. (c) Miner cadence — is it phase-locked?

- **Miner thread:** `miner_thread` (`node.rs:362-460`) grinds one job in 64-nonce
  chunks (`MINER_CHUNK_NONCES = 64`, `node.rs:115-122`; a chunk costs up to ~8 s at
  ~130 ms/hash on this VM, but a solution normally arrives on the first nonce of a
  chunk). On solving it sends `MinerEvent::Solved` and then **blocks waiting for the
  next job** — the miner is idle until the main loop hands it a new job.
- **Re-job (ADR-095):** `maybe_prepare_mining_job` (`node.rs:1612-1720`) runs every
  tick. One job per height: the proposed *value* stays fixed across rounds (ADR-014
  valid-value rule, `node.rs:1625-1638`) — only the round on the Proposal moves.
  A solved-but-unfinalized job is retired only after the miner has been idle for
  `MINER_IDLE_REJOB_DELAY = 30 s` (`node.rs:134`, ~15 rounds), where `miner_idle_since`
  is set when the solution (or an idle report) arrives (`node.rs:1350-1368`). On
  expiry the job is retired, a fresh job for the same height is prepared, and the
  miner restarts. A fresh job means a fresh block hash and a fresh solve race.
- **Drop-on-rejection (ADR-106 path):** when the node's own proposal is rejected as
  `DuplicateProposal`, the job is dropped *immediately* (`node.rs:1440-1448`) and a
  fresh job is prepared on the next tick — no 30 s wait. This is the churn behind the
  20 distinct hashes in 31 rejections: each lost race mints a fresh block.
- **Phase-lock assessment — partial, not total.** The 30 s retire timer is
  deterministic and keyed on solve time, so two nodes that solve at nearly the same
  moment retire at nearly the same moment and start fresh jobs at nearly the same
  moment. But the *solve times themselves* are independent RandomX draws
  (exponential with mean μ = difficulty/hashrate), so the lock is across *cycles*,
  not within a cycle: both miners start a cycle together, but who solves first in
  that cycle is random with spread ~μ. The cadence phase-locks the *starts* of
  solve cycles; whether that produces a split depends on μ vs the round (see §2.4):
  - μ ≫ 2 s (Part D at k=12, ~minutes/solve): the first solver wins by a wide margin;
    the second node holds nothing when the first proposal arrives. Converges.
  - μ ≪ 1 s (very easy): both solve almost together; the race falls back on the
    jitter (§2.3) — *unless* the solutions arrive mid-round and bypass it (§2.4).
  - μ ~ 1–3 s (plausible at height 190): the dangerous middle — both nodes hold a
    solution within a round or two of each other, and the loser re-solves its fresh
    job within ~μ of dropping the old one, so the "loser has nothing" window that
    should finalize the winner's block is often shorter than one round.
- **One more cadence fact:** the two nodes' jobs are prepared at the same height
  advance (both apply the same finalized block within ~L of each other), so their
  miners start each height's race within ~L — the cycle starts are synchronized to
  within the same latency that decides the race.

---

## 4. (d) Vote-logging design (the honest gap)

Prevote/precommit votes are logged **nowhere** (confirmed: no `prevote`/`precommit`/
vote lines in the engine or node besides the proposal-rejection lines). Every
inference about the split is from proposal collisions + quorum arithmetic. The
logging below is minimal, local-only (`eprintln!`, matching existing style), no wire
changes, no new state in the engine beyond what it already computes — ~3–5 lines per
round per node at 2 s rounds.

### Where to add it

| # | Location | What to log |
|---|---|---|
| L1 | `take_prevote`, `engine.rs:1054-1073` — after `self.prevoted_round = Some(...)` | The node's own prevote: height, round, voter, choice (hash or nil), and whether it is prevoting the locked value. |
| L2 | `take_precommit`, `engine.rs:1199-1238` — after the vote is built | The node's own precommit: height, round, voter, choice, whether it set the lock, and whether it finalized on its own vote (`has_quorum` true). |
| L3 | `prevote_timeout` (`engine.rs:1109-1128`) and `precommit_timeout` (`engine.rs:1254-1273`) | Forced (timeout) votes — distinguishes "waited, then nil" from "polka-driven". |
| L4 | `on_vote`, `engine.rs:1275-1340` — **the key one** — at each return point | Every incoming vote: voter, height, round, type, block hash, outcome (`accepted` / `duplicate` / `rejected:<reason>` / `doublesign`), and, on accept, the running tally for that (round, type, hash) as `have/need`. This is what shows whether the peer's prevote ever arrives, whether tallies reach quorum, and whether votes die as `WrongRound`. |
| L5 | `act()` PoW branch, `node.rs:1417-1448` | The proposal race per round: delay drawn (ms), `round_since` elapsed at propose time (ms), whether the engine already held a peer proposal, and the `propose_block` outcome. (Rejections are already logged in `propose_block`; add the accept case + the two numbers.) |
| L6 | `handle_inbound` Proposal arm, `node.rs:1897-1930` | Accepted proposals: height, round, proposer, `round_since` elapsed at receipt (ms), whether the node had already proposed this round. This gives the race margin **on one node's clock** — no cross-node clock sync needed. |
| L7 | `force_round_end`, `node.rs:1546-1560` | Round advance: height, round, and the prevote tally snapshot for the round just ended (power per hash + nil). This makes a split round *visible* as one line instead of inferable. |

### Proposed log-line format (single line, `key=value`, hex hashes truncated)

```
vote cast=prevote height=190 round=42 voter=abcd..12 choice=hash:9f3c..77e1 locked=false
vote cast=precommit height=190 round=42 voter=abcd..12 choice=hash:9f3c..77e1 lock_set=true finalized=false
vote timeout=precommit height=190 round=42 voter=abcd..12 choice=nil
vote recv=prevote height=190 round=42 voter=ef01..34 choice=hash:9f3c..77e1 outcome=accepted tally=2050/1367
vote recv=prevote height=190 round=42 voter=ef01..34 choice=hash:1a2b..90cd outcome=rejected reason=WrongRound expected=43 got=42
propose race height=190 round=42 delay_ms=637 round_elapsed_ms=641 held_peer=false outcome=accepted
proposal recv height=190 round=42 proposer=ef01..34 outcome=accepted round_elapsed_ms=812 own_proposed=false
round end height=190 round=42 prevote_tally={9f3c..77e1:1230, 1a2b..90cd:820, nil:0} polka=none
```

Design notes: hash truncation to 8 hex chars is enough to distinguish the two live
blocks (full hash is in the existing rejection lines); `tally=have/need` reuses the
already-computed quorum; no timestamps are logged on the wire messages themselves —
round-relative `round_elapsed_ms` is the latency observable that survives the ≤3 s
clock skew (§5).

---

## 5. (e) Live latency budget (VM ↔ bootstrap)

Path: VM node → localhost:19333 → SSH tunnel → HTTP CONNECT proxy `198.19.0.1:3128`
→ internet → Toronto host `147.5.119.52:9333` → bootstrap node (TLS + gossip relay).
No per-message timestamps exist anywhere on this path: `Inbound` is `{from, msg}`
(`crates/sicash-networking/src/lib.rs:917-920`), `WireMessage::gossip_id` carries no
time, and `Proposal` carries only the block header timestamp (job-preparation time,
not proposal time). **Live one-way latency is therefore unmeasured; the budget below
is a decomposition, not a measurement.**

| Component | Plausible range | Basis |
|---|---|---|
| Network RTT, VM ↔ Toronto via proxy | 150–400 ms RTT → **75–200 ms one-way** | Unmeasured; typical for a proxied intercontinental path. ADR-106 assumed "~100 ms transit" with no measurement. |
| Tick/inbox queueing | 0–100 ms + up to one loop iteration | Inbox is drained once per tick (`node.rs:1224-1244`); a proposal arriving just after the drain waits a full tick. |
| Per-proposal processing on the main loop | ~130 ms RandomX light verify per proposal (`node.rs:115-122` comment) + signing/RPC/agent tick | The loop does consensus, mining-job prep, RPC and the agent tick inline; on a contended VM cell an iteration is plausibly **200–500 ms**. This delays *both* the node's own proposal gate evaluation and its processing of the peer's proposal. |
| TLS + gossip relay | ~ms per hop, amortized handshake | `broadcast` (`lib.rs:1334-1350`) is a direct write to each connected peer; no batching, no store-and-forward beyond one relay hop (2 nodes = 1 hop). |
| Tunnel flap / redial | unbounded while down | `broadcast` is fire-and-forget: if the peer is not connected the message is silently dropped. A lost proposal is re-sent next round, but a lost *vote* is never re-sent (gossip dedup + no re-broadcast) — it costs that round's quorum. Part D showed 177 dial failures in the stall window (FINDINGS.md). |
| **Effective one-way, proposal-created → peer engine processes it** | **~300 ms (good case) to >1000 ms (loaded cell / flap)** | Sum of the above. The upper end crosses the hard threshold in §2.3. |

**What would pin it down:**
1. **TCP RTT through the tunnel** — `ss -ti` on the established SSH/tunnel connection,
   or ping to `127.0.0.1:19333` (measures to the tunnel endpoint, not the far node).
   This isolates the network component.
2. **The §4 logging, L5+L6** — per round, on one node's clock: own-proposal time vs
   peer-proposal receipt time, both relative to round start. If the peer's proposal
   consistently arrives *after* the local delay expired, the race is lost on latency
   alone; if it arrives *before* and the round still splits, the fault is downstream
   (votes, §1.4).
3. **Do NOT difference wall-clock timestamps across nodes** — measured clock skew is
   ≤ ~3 s (FINDINGS.md Step 0), an order of magnitude coarser than the 100–1000 ms
   quantities at issue. Round-relative times (L5/L6) or RTT are the only sound
   observables without NTP discipline.

---

## 6. (f) Candidate mechanisms, ranked

Ranking criterion: what the live evidence actually supports, and what each change
costs. Premise: the §2.3 model + §1.4 puzzle say the wedge needs either L ≥ W, the
mid-round bypass, vote loss / round-offset vote discards, or a node not on the fix.
No candidate below is proven by the evidence; the ranking is by expected value given
that uncertainty.

### 0. (Precondition, not a mechanism) Verify the deployed binaries

Confirm by SHA that **both** live nodes run the ADR-106 binary, and confirm the
jitter is behaviorally present (e.g. proposals spread across the round in logs, not
all at round start). If either node runs a pre-ADR-106 binary, every code-level
conclusion is void and no mechanism below helps until redeployment. Cost: one SSH
command per node. **Do this before any code change.**

### 1. Repair the jitter gate: hold mid-round solutions to the next round + widen the window with longer rounds — COMBINED TOP CANDIDATE

- **What changes:** (a) a solution arriving mid-round is held and proposed in the
  *next* round, after that round's fresh delay — the delay then always orders
  proposals, closing the §2.4 bypass; (b) raise `POW_PROPOSE_JITTER_MAX`
  (`node.rs:77`) and `ROUND_TIMEOUT` (`node.rs:68`) together, e.g. W = 3000 ms with
  5 s rounds, sized from the measured p95 one-way latency (rule of thumb: W ≥ ~3×
  p95 L, so P(split) ≤ ~20%).
- **Cost:** uncontested finalization slows to ~one round (5 s/block best case vs 2 s
  now); mid-round holds add up to one round of proposal latency. Both are liveness
  costs, not safety costs — engine, wire format, vote rules untouched (same class of
  change as ADR-106).
- **Evidence for:** the bypass (§2.4) is a live-only regime the local testnet never
  exercised; the L ≥ W threshold (§2.3) is the only deterministic wedge mechanism in
  the model. **Evidence that would kill it:** measured effective L ≪ W already, with
  L5/L6 logs showing peer proposals arriving *before* the local delay expires and
  rounds still splitting — that would point at votes (§1.4), not the gate.

### 2. Latency-adaptive window

- **What changes:** measure one-way/round-trip latency continuously (peer RTT, or the
  L5/L6 race margins) and set W = k × observed p95 latency, clamped to a sane band.
- **Cost:** new measurement machinery + a feedback loop (a misbehaving estimator can
  oscillate the window); still probabilistic — it cannot beat L ≥ W if latency
  spikes beyond the clamp.
- **Evidence for:** principled version of (1); keeps the window minimal when the
  tunnel is healthy. **Evidence against / precondition:** needs the §4 logging first;
  do not build it before measuring — size (1) from the measurement instead, then
  decide whether adaptivity is worth it.

### 3. Round-timeout jitter (ADR-106 alternative (f′), revisited as a complement)

- **What changes:** randomize `ROUND_TIMEOUT` per round per node (e.g. 2 s ± 500 ms)
  so round boundaries drift apart instead of staying phase-locked.
- **Cost:** trivial (local timing); slows uncontested turnover slightly; ADR-106
  estimated ~5% per round *alone* — it is a complement to proposal jitter, not a
  substitute.
- **Evidence for:** round offsets help convergence (§2.5) and break the tick-phase
  lock the (a)-only finding documented. **Evidence against:** if L5/L6 logs show
  round starts already offset by >500 ms live, there is nothing left to gain here.

### 4. Cross-round valid-value tie-break (min-hash / higher-stake wins next round)

- **What changes:** after a split round, both nodes adopt the *same* block for the
  next round — e.g. the lower-hash (or higher-stake-proposer's) block of the two seen
  — and re-propose *that* block instead of their own. Deterministic convergence one
  round after a split.
- **Cost:** medium-high and the most invasive of the top candidates. Two new pieces:
  (i) a node must **retain the peer's rejected proposal** (today `on_proposal`
  rejects it and `handle_inbound` drops it — the block bytes are gone); (ii) a new
  engine rule for cross-round proposal replacement. It must preserve the
  one-prevote-per-round invariant: the tie-break can only apply *before* the node
  prevotes in the new round, never within a round already voted (replacing a
  prevoted value would be a double-sign). The within-round first-seen rule stays
  untouched.
- **Evidence for:** deterministic, unlike (1)–(3); directly answers the §1.4 puzzle
  (a split round becomes a convergent next round by construction). **Evidence
  against / that would kill it:** if L5/L6 + L4 logs show the wedge is vote loss
  rather than proposal splits, this fixes the wrong layer.

### 5. Designated proposer per round, hybrid with outsider fallback (ADR-106 (b), re-examined)

- **What changes:** a deterministic rotation (e.g. by stake-weighted round-robin)
  names one proposer per round; others self-gate. Outsiders (never bonded) may
  propose only after the designated proposer has not proposed within X ms of the
  round — preserving the Phase 13 outsider-mining rule
  (`pow_proposal_from_non_designated_miner_accepted`, `engine.rs:2750`) that killed
  the full version in ADR-106.
- **Cost:** highest of the serious candidates — a new proposer-election rule, the
  outsider fallback threshold to tune, and a new failure mode (designated node down
  ⇒ every round waits X ms). It is consensus-adjacent in a way (1)–(4) are not.
- **Evidence for (new, live):** the cost of the status quo is now measured — a
  probabilistic mechanism failed live after passing locally — which strengthens the
  case for determinism relative to ADR-106's assessment. **Evidence against
  (unchanged):** the outsider chicken-and-egg vs ADR-064 auto-bonding is still
  undecided, and (b′) still degrades small bonded miners (designated rounds ~100
  rounds apart, past the 30 s re-job). Keep as the backstop if (1)–(4) fail again;
  do not reach for it first.

### 6. Vote re-broadcast on round timeout

- **What changes:** re-broadcast the node's own prevote/precommit for the current
  round when the round times out (or once, on `force_round_end`), so a vote lost to
  a tunnel flap gets a second delivery. Votes are idempotent; gossip dedup
  (`gossip.rs:97-132`) makes re-delivery harmless.
- **Cost:** trivial; one extra message per round per node in the worst case.
- **Evidence for:** directly addresses hypothesis §1.4(1) (lost votes) and the known
  Part D dial-flap history. **Evidence against:** it treats a symptom — it cannot
  fix a proposal split, only a lost vote — so it is insurance, not a fix, and should
  not be mistaken for one.

### 7. Lock/polka-based round skipping — lowest, defer

- **What changes:** on round advance, a node locked on a value re-proposes the locked
  value rather than its own fresh block (a stronger valid-value rule).
- **Cost:** low — mostly already the design (`maybe_prepare_mining_job` keeps one
  value per height, `node.rs:1625-1638`).
- **Why last:** it **cannot fire in the observed state**. A lock requires a polka
  (`take_precommit`, `engine.rs:1199-1211`), and the split produces no polka (§1.2),
  so no lock ever exists to skip with. It addresses a different failure (lock formed
  but value never re-proposed). Revisit only if L4 logs ever show a polka forming
  without finalization.

---

## 7. Summary verdict

1. **The vote path is exact and the split arithmetic is not in doubt** (§1): in a
   split round each node prevotes its own block (1,230 vs 820, both < quorum 1,367),
   no polka forms, both nil-precommit at the 2 s timeout, the round advances, no lock
   forms. That part of ADR-106's diagnosis stands.
2. **The timing model is now exact, and it indicts the fix's live premises, not its
   local behavior** (§2): P(split/round) = 2L/W − (L/W)² with W = 1000 ms; the
   mechanism is a deterministic no-op when effective one-way latency L ≥ W; and the
   delay is bypassed whenever a solution arrives mid-round (≈75% of the time for
   uniform arrival), which is the normal live case at height 190 and a case the local
   instant-solve testnet never exercised.
3. **The live evidence contains a puzzle the model cannot explain** (§1.4): ~31 lost
   proposal races should each have finalized the peer's block within a round. Either
   votes are being lost/discarded (`WrongRound`, tunnel flaps) or the loser
   re-splits within the same round window. Vote logging (§4) is the only way to tell.
4. **Most likely reason local differs from live:** locally L ≈ 1 ms *and* solves are
   instant, so both solutions are pending at round start and the jitter race is won
   cleanly 99.8% of rounds. Live, the effective one-way latency is unmeasured but
   plausibly several hundred milliseconds (proxy + SSH tunnel + TLS + 100 ms ticks +
   ~130 ms RandomX verifies on a contended VM loop) *and* solves arrive mid-round,
   bypassing the delay — and if effective L meets or exceeds the 1000 ms window, the
   fix cannot work at all. The local testnet measured the mechanism under conditions
   the live chain does not satisfy.
5. **Next steps, in order:** (0) verify both live binaries are the ADR-106 build;
   (1) land the §4 vote + race logging and measure effective L (TCP RTT + L5/L6
   race margins); (2) repair the jitter gate (§6.1); (3) if probabilistic fixes fail
   a second time, take the deterministic backstop (§6.4 or §6.5).
