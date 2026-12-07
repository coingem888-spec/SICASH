# Vote-split investigation — code analysis (HEAD `4606762`)

- **Scope:** read-only analysis of `~/workspace/sicash/` at HEAD `4606762` (Phase D,
  tree clean). No files modified, no commits, no live nodes or chain data touched.
- **Live facts taken as given** (from the parent brief, not re-verified here):
  live Part D chain id `6001401926297059332` (suffix `0x04`), stalled at height 732
  since 18:27:17 UTC 2026-12-01 (last finalized 731); both nodes agree on height 732
  and state root `e03c7c12…`; no fork; bonded 4,760 (VM 2,425 = 51%, bootstrap
  2,335 = 49%); quorum 3,174; watchdog restarted the VM node 10+ times with
  identical failure; bootstrap journal shows 25× `own proposal rejected:
  a different proposal (…) was already accepted for this round` plus dial failures.
- **Important version note:** the live chain runs the older Part D binary (commit
  `4d4ce2d`), which predates ADR-095. This analysis is of HEAD `4606762`, which
  *includes* ADR-095; where the two differ, the difference is called out explicitly.

## (a) Lock initialisation and persistence — VERDICT: ruled out (as a cause)

- `Engine::new` initialises the lock to `None` — confirmed,
  `crates/sicash-consensus/src/engine.rs:458`:
  > `locked: None,`
- The node constructs the engine exactly once per process, with no lock argument —
  confirmed, `crates/sicash-node/src/node.rs:827`:
  > `let engine = Engine::new(cfg.chain_id, my_address, 0, set, Hash::zero(), None, now);`
- **No lock persistence exists.** A grep for `locked` across `store.rs` and the node
  finds only unbonding-stake uses; the replay path (`Node::replay`, `node.rs:939`)
  replays only *finalized* blocks through `apply_block_and_advance`
  (`node.rs:1044`) → `Engine::advance_height`. No lock, vote, round, or proposal
  state is ever written to disk or replayed from `chain.log`. A restart therefore
  always starts unlocked, at round 0.
- The lock is set in exactly one place — when this node precommits a block,
  `engine.rs:1206` (`take_precommit`):
  > `if let Some(hash) = choice {`
  > `    self.locked = Some(LockedValue { block_hash: hash, round: self.round });`
  > `}`
- It is cleared in exactly one place — on height advance, `engine.rs:1490`
  (`advance_height`):
  > `self.locked = None;`
  `jump_to_round` (`engine.rs:1041`) and `advance_round` (`engine.rs:1453`) both
  deliberately *keep* the lock ("Locks, vote history … are kept").
- **Reasoning:** a lock can only form after a prevote quorum (polka) for a block
  (§(d) below shows no polka can form in the 51/49 split), so in the stalled state
  no lock ever exists on either node. Restart clearing the lock is the safe
  direction anyway. The lock rule (ADR-014) is therefore **not** the stall
  mechanism. (It also cannot explain the stall *resolving*: a lock would pin a
  node to a block, which would help convergence, not hinder it.)

## (b) PoW-mode proposal acceptance — VERDICT: ruled in (necessary enabler of the split)

- The designated-proposer check is skipped in PoW mode — confirmed at the reported
  lines. `engine.rs:13` (module doc):
  > `mode the designated-proposer check is SKIPPED — any proposer`
  and `engine.rs:956` (doc on `on_proposal`):
  > `designated-proposer check is SKIPPED (all rounds — a`
- The code enforces it in both branches of `on_proposal` (`engine.rs:961–1040`).
  Round-jump branch (`engine.rs:995–1004`): the proposer check runs only
  `if mode.is_pos()`. Current-round branch (`engine.rs:1023–1031`): same guard.
  In PoW mode the only proposer gate is the PoW validity check in
  `validate_proposal_block` (`engine.rs:834–959`).
- The full PoW acceptance rule for a proposal at the node's current height/round is
  (all in `validate_proposal_block` plus `on_proposal`):
  1. not already finalized; proposal height == engine height; proposal round >=
     engine round (`engine.rs:965–987`);
  2. block chain id, protocol version, height, prev-hash match local state
     (`engine.rs:841–868`);
  3. header target equals the node's expected DAA target, else `BadPow`
     (`engine.rs:887–901`); the target must have been supplied by the node via
     `set_expected_pow_target` — with none set at height > 0 the proposal is
     rejected ("fail closed", `engine.rs:895–900`);
  4. RandomX solution verifies against that target (`engine.rs:903–918`);
  5. timestamp passes the median-time-past rule (see §(f));
  6. the block applies to a scratch copy of local state (`engine.rs:947–957`);
  7. attached double-sign evidence validates (`engine.rs:780`, called at
     `engine.rs:1006/1025`).
- **First-seen-wins, per node, per round** — `engine.rs:1033–1039`:
  > `if let Some(existing) = &self.proposal {`
  > `    if existing.block.hash() == proposal.block.hash() {`
  > `        return ProposalOutcome::Accepted; // Idempotent.`
  > `    }`
  > `    return ProposalOutcome::Rejected(ProposalError::DuplicateProposal {`
  > `        existing: existing.block.hash(),`
  > `    });`
  > `}`
- The test at the reported line confirms the rule —
  `engine.rs:2750` `pow_proposal_from_non_designated_miner_accepted`: a proposal
  "from ANY proposer with a valid PoW solution is accepted — here an outsider miner
  who is not the designated proposer for the round and not even in the validator set."
- **Reasoning — the split is structurally permitted:** "first valid proposal wins"
  is decided independently by each node's *local arrival order*. Nothing in the
  rule makes two nodes agree on *which* proposal was first. Each node therefore
  can — and, as §(g) shows, deterministically does — accept a *different* valid
  block for the same height and round: its own. Both acceptances are individually
  correct under the rule. There is no rule that would reject the second competing
  proposal *network-wide*; the second proposal is only rejected *locally*, by a
  node that already holds one. So yes: two competing proposals can both be accepted
  by different nodes in the same round, and that is exactly the seed of the stall.

## (c) Round structure — VERDICT: ruled in (no synchronisation; the only re-sync path is sealed — see §(g))

- Rounds are a local `u32`, starting at 0 (`engine.rs:455` in `Engine::new`).
  A round advances in exactly two ways:
  1. **Timeout** — the node loop forces a round end after a fixed 2 s without
     progress. `node.rs:68`:
     > `pub const ROUND_TIMEOUT: Duration = Duration::from_secs(2);`
     `node.rs:1226–1230`:
     > `if self.engine.finalized().is_none() && self.round_since.elapsed() >= ROUND_TIMEOUT {`
     > `    let timeouts = self.force_round_end();`
     `    …`
     `    }`
     `force_round_end` (`node.rs:1451`) emits timeout votes, then
     `self.engine.advance_round()` (`engine.rs:1453`), which clears only the
     per-round proposal and vote flags. `round_since` is reset whenever the engine
     round (or height) changes (`node.rs:1217–1221`).
  2. **Proposal jump** — a valid proposal for a *higher* round moves the engine
     to that round (`engine.rs:1041`):
     > `fn jump_to_round(&mut self, round: u32) {`
     > `    debug_assert!(round > self.round);`
     > `    self.round = round;`
     > `    self.proposal = None;`
     > `    self.prevoted_round = None;`
     > `    self.precommitted_round = None;`
     > `}`
     ("Locks, vote history … are kept.")
- **Votes never move rounds.** `engine.rs:1275–1277` (`on_vote` doc):
  > `A vote for a different height or round is rejected (round jumps happen on`
  > `proposals, not on votes).`
  and `engine.rs:1290–1298` rejects any vote whose round != the engine's current
  round with `VoteRejectReason::WrongRound`.
- **There is no round-synchronisation protocol.** The only cross-node round
  information is `highest_round_seen` (`node.rs:589–598`):
  > `Highest engine round observed from a peer's same-height vote or proposal.`
  > `Rounds are local 2s timeouts, so a node … falls many rounds behind its`
  > `peers … [proposing] at the highest seen round lets the engine jump to the`
  > `network's round on our own (valid) proposal instead.`
  It is updated on receipt of any same-height proposal/vote (`node.rs:1840–1842`,
  `1875–1877`) and feeds `propose_round` (`node.rs:1403–1408`):
  > `fn propose_round(&self) -> u32 {`
  > `    let own = self.engine.round();`
  > `    self.highest_round_seen.min(own.saturating_add(64)).max(own)`
  > `}`
  i.e. a node proposes at the network's round (capped at own+64) — which jumps
  *its own* engine to that round on *its own* proposal. It does **not** let the
  node adopt the *peer's* block at that round. Two nodes' 2 s timers free-run on
  independent wall clocks, so their round boundaries drift; nothing ever
  re-aligns them except a proposal jump, and §(g) shows why that jump cannot
  fire for the blocks in play.

## (d) Prevote / precommit logic — VERDICT: ruled in (a 1–1 split can never reach quorum)

- **Prevote** — `take_prevote` (`engine.rs:1054`) casts at most one prevote per
  round; `prevote_choice` (`engine.rs:1080–1104`): if locked, prevote the locked
  block (unless a polka for the proposal exists in a round above the lock round,
  `has_polka_between`, `engine.rs:756`); if not locked, prevote the currently
  held proposal — or nil if its timestamp is > 120 s ahead of the local clock
  (Layer 2, see §(f)) — or wait (`None`) if no proposal is held yet. On round
  timeout, `prevote_timeout` (`engine.rs:1109`) forces the locked value or nil.
- **Precommit** — `take_precommit` (`engine.rs:1199`) casts at most one precommit
  per round, and only on a prevote quorum:
  > `A precommit requires a prevote quorum (polka) for a block in this round,`
  > `or a polka for nil.`
  `precommit_choice` (`engine.rs:1241–1252`) tallies *current-round* prevotes and
  returns the hash (or nil) only if its power ≥ `quorum_threshold`. On timeout,
  `precommit_timeout` (`engine.rs:1254`) forces a nil precommit (and sets no lock).
- **Quorum arithmetic** — `crates/sicash-consensus/src/lib.rs:162`:
  > `pub fn quorum_threshold(total_power: u128) -> u128 {`
  > `    total_power.saturating_mul(2) / 3 + 1`
  > `}`
  For total bonded 4,760: 4,760 × 2 / 3 + 1 = **3,174**. VM 2,425 < 3,174 and
  bootstrap 2,335 < 3,174.
- **Reasoning — the split is terminal per round:** each node holds its own block
  as the round's proposal (§(b)) and prevotes it. The tallies are therefore
  2,425 for block A and 2,335 for block B in every round; neither reaches 3,174,
  so `precommit_choice` returns `None` on both nodes every round, both emit nil
  precommits on timeout, the round advances, and the same two blocks are
  re-proposed (see §(g)). No lock ever forms (a precommit needs a polka first),
  so the lock-release path (`has_polka_between`) never comes into play either.
  The steady state is: **prevote A / prevote B, nil precommits, round+1, repeat
  forever.** Finalisation requires both nodes to prevote the *same* block in the
  *same* round, which requires one node to accept the other's block — blocked
  by §(g).

## (e) DAA difficulty at height 732 — VERDICT: ruled out (quantified; assumption stated)

- The target is ASERT anchored at genesis, via the one shared function
  `pow_target_for_height` (`crates/sicash-core/src/block_daa.rs`):
  `D = 2 ^ ((parent_height × 60 − (parent_timestamp − genesis_timestamp)) / 1200)`,
  then `target_from_difficulty` maps D to a power-of-two target: `k =
  floor(log2(D_real))` leading zero bits, expected `2^k` hashes per solution.
  `D_real ≤ 1` saturates to the maximum target (any hash passes). The LWMA
  fallback trigger is explicitly UNDECIDED — ASERT is the only target rule.
- **Estimate for height 732.** Inputs needed are the height-0 header timestamp
  and the height-731 (parent) header timestamp. Neither is in this repo; using
  the launch record (`docs/testnet/genesis-launch-2026-12-01.txt`: genesis
  generated 2026-12-01T10:14:01Z) and the stall time (block 731 finalised just
  before 18:27:17 UTC, so its timestamp ≈ 18:27 UTC), Δt ≈ 29,596 s:
  D_real = 2^((731×60 − 29,596)/1200) = 2^11.89 ≈ **3,787**, so **k = 11**,
  expected **2,048 hashes** per solution.
- **Sanity check of the formula against the launch record:** at height 178 the
  record states "178 blocks in ~629 s … D_real ~334". The same formula gives
  2^((178×60 − 629)/1200) = 2^8.38 ≈ 332. The formula and the record agree.
- **Hashrate comparison.** The launch record measures light RandomX at ~22–24
  hashes/s single-threaded per node (~40 H/s combined): expected solve time at
  k=11 is ~93 s per node, ~51 s for the faster of the two. The chain was
  finalising at ~22 s/block shortly before the stall — consistent with D in this
  range, not with difficulty above the combined hashrate.
- **Sensitivity.** D doubles per 20 min of accumulated earliness, so the estimate
  is sensitive to the two timestamps — but not enough to change the verdict: k
  stays 11–12 unless Δt is off by > ~40 min, and even k=15 would mean ~25 min
  per solution per node (slow, not impossible). k ≥ 18 (hours per solution) would
  require block 731 to be timestamped before ~16:14 UTC, i.e. a > 2 h gap with
  no 732 proposal attempt, which contradicts continuous mining.
- **Direction of the effect.** Even if difficulty *were* too high, it would not
  produce this stall shape: a node that cannot solve holds *no* proposal, so it
  would *accept* the peer's block (see §(g)) — high difficulty helps convergence,
  it does not cause a vote split. And the observed "miner 90–99% CPU yet no
  finalisation" is consistent with grinding at k≈11, not with a hashrate wall.
- **What would make the number exact:** the height-0 header timestamp and the
  height-731 header timestamp from either node's `chain.log` (live data — not
  read here). Recompute with `asert_next_difficulty(genesis_ts, 731, t731)`.

## (f) Timestamp / MTP rejection — VERDICT: Layer 1 ruled out; Layer 2 (120 s future-drift) inconclusive — live suspect

- **Layer 1 (consensus rule)** — a block's timestamp must be strictly greater than
  the median-time-past of the last ≤ 11 finalized blocks.
  `crates/sicash-consensus/src/time.rs:104–122` (`validate_timestamp`); enforced
  in `validate_proposal_block` (`engine.rs:938–941`). Empty ancestor list
  (genesis) is exempt.
- **Ruled out for fresh jobs:** while the height is stalled, MTP is frozen at the
  median of the last 11 finalized timestamps (≈ block 731's timestamp). Any
  freshly prepared mining job stamps `unix_now()` at preparation (`node.rs:1583`,
  `timestamp: now`), far after MTP, so it passes. A stale job could in principle
  carry an old timestamp, but jobs are retired and re-prepared every 30 s in
  HEAD (§(g)), and no finalisation happens while stalled that could raise MTP
  above a job's timestamp. The launch record already classifies the early MTP
  rejections at genesis as benign noise ("whole-second timestamps vs a fast
  chain"), not a stall mechanism.
- **Layer 2 (local prevote policy, NOT a consensus rule)** — a node *refuses to
  prevote* a proposal stamped more than 120 s ahead of its own clock, while the
  proposal itself stays valid. `time.rs:129–131`:
  > `pub fn is_too_far_in_future(candidate: u64, now: u64) -> bool {`
  > `    candidate > now.saturating_add(MAX_FUTURE_DRIFT_SECS)`
  > `}`
  with `MAX_FUTURE_DRIFT_SECS: u64 = 120` (`time.rs:36`). Applied in
  `prevote_choice` (`engine.rs:1096–1100`): the node prevotes **nil** instead of
  the block. The module doc (`time.rs:18–22`) is explicit that a far-future block
  "can still finalize if two-thirds prevote it" — but with two validators, one
  nil-prevote kills the polka.
- **Why this matters for this stall — inconclusive, needs live data:** the policy
  is asymmetric in exactly the way the symptom is. Each node always prevotes its
  *own* block (its timestamp ≈ its own clock, never > 120 s ahead of itself).
  It only ever nil-prevotes the *peer's* block — and only when the peer's clock
  runs > 120 s ahead of its own. So **if the VM node's clock is > 120 s ahead of
  the bootstrap's clock** (or vice versa), the trailing node accepts the leading
  node's block but prevotes nil, no polka forms, and the round ends in nil
  precommits — even on the rare rounds where the acceptance race is won (§(g)).
  That is a code-exact explanation for the 25 bootstrap acceptances that never
  finalised. It is **not proven**: it needs the two hosts' wall clocks and the
  block-731 timestamp compared (live data — not available to this analysis).
  If the clocks agree within seconds, Layer 2 is ruled out too.

## (g) Other consensus-path blockers — VERDICT: ruled in (gossip dedup is the core mechanism)

### g1. Gossip dedup by block hash seals the round-jump escape — STRONGEST FINDING

- A proposal's gossip identity is its block hash **only** — the round is not part
  of it. `crates/sicash-networking/src/lib.rs:539–540`:
  > `WireMessage::Proposal(p) => Some(GossipId::Proposal(p.block.hash())),`
- The node drops any already-seen message *before* the engine sees it.
  `node.rs:1843–1845`:
  > `let msg = WireMessage::Proposal(prop.clone());`
  > `if !self.gossip.mark_seen(&msg) {`
  > `    return Ok(()); // Duplicate: drop.`
  > `}`
  (Note: `highest_round_seen` is updated *before* this check, `node.rs:1840–1842`,
  so the round is tracked even for dropped proposals — which is what lets
  `propose_round` climb, §(c).)
- Each node re-proposes the **same** solved block every round: the solution stays
  pending while its job lives (`node.rs:1324–1340`, "Re-propose the SAME block
  every round until the height finalizes"), and the job is deliberately kept
  fixed across rounds (`node.rs:1536–1545`, "the proposed VALUE stays fixed
  across rounds (ADR-014 valid-value rule)").
- **Consequence:** after the first round in which the two blocks cross, each node
  holds the peer's block hash in its in-memory seen set. Every later re-proposal
  of that block — at any round — is dropped by gossip and never reaches the
  engine. The round-jump convergence path (§(c)) can therefore only ever fire
  for a block hash the receiving node has *never seen*. Since both nodes always
  propose their own block first in each round (their own proposal is fed to their
  own engine synchronously in `propose_block`, `node.rs:1410–1440`, before it is
  broadcast), the peer's block is rejected as `DuplicateProposal` on first sight
  in ~every round, and deduped in every round after that. The system has **one
  acceptance chance per block hash**: the first round it is seen, in the ~100 ms
  window after the receiving node's round starts and before its own `act()` runs
  (tick is 100 ms, round is 2,000 ms — roughly a 5% window per round).
- The 25× bootstrap "own proposal rejected" lines are the mirror image of this
  mechanism and confirm it: the bootstrap's own proposal was rejected by its own
  engine because the engine already held a different proposal for that round —
  `node.rs:1433` `eprintln!("own proposal rejected: {e}");` with
  `ProposalError::DuplicateProposal` displaying (`engine.rs:213–216`) as
  "a different proposal (…) was already accepted for this round". I.e. 25 times
  the bootstrap *did* accept the VM's block first in a round — and finality still
  never followed, which points at §(f) Layer 2 or at the vote-timing trap in g2.
- **Nuance — the dedup is not absolutely permanent.** The seen set clears itself
  at 50,000 entries (`crates/sicash-node/src/gossip.rs:115–125`):
  > `if self.seen.len() >= 50_000 { self.seen.clear(); self.seen_votes.clear(); }`
  At ~2 inbound vote identities per round per node, 50k entries takes ~25,000
  rounds ≈ 14 h of stalling — roughly at/after the measurement window, so at most
  one clear had plausibly fired by then. A clear re-opens exactly one first-sight
  chance (the next proposal after the clear), still subject to the same ~5%
  no-own-proposal window. It is a weak, uncoordinated escape hatch, not a fix.
  (A restart also clears it — the seen set is in-memory only, `Gossip::new()`.)

### g2. The restart round-gap trap (why 10+ watchdog restarts all failed identically)

- After a restart the VM node is at round 0 with an empty seen set. The first
  queued bootstrap proposal makes it jump and accept — but the bootstrap is
  already ~15–25 rounds ahead, because `open()` warms the RandomX verifier
  *before* the loop starts (`node.rs:918–924`; cache init is "~30-48 s under
  load", `engine.rs:427–430`) while inbound messages queue. The VM then prevotes
  for the jumped-to round, which the bootstrap rejects as `WrongRound`
  (§(c) — votes never jump rounds). Both nodes then advance 2 s/round in
  lockstep, so the gap never closes, and §g1 prevents any later jump. The VM's
  only way back to the network round is `propose_round()` — proposing its *own*
  block at the network round — which the bootstrap rejects (`DuplicateProposal`:
  it already holds its own block for that round).
- The same warmup path has a documented failure mode: warmup failure is
  non-fatal (`node.rs:924–928`), falling back to a lazy verifier build *inside
  the first proposal validation*, which the code comment itself says "blocks the
  consensus loop mid-round, our rounds desync from peers', and the first proposal
  lands stale". Whether warmup failed on either live node is a log question
  (look for `warning: PoW verifier warm-up failed`) — **inconclusive from code**.
- **Live-binary aggravation (HEAD vs live):** HEAD's 30 s miner re-job (§g4) does
  not exist in the live binary (`4d4ce2d`). The launch record already documents
  the consequence at height 179: after the VM-only restart recovery, "the
  bootstrap's miner is still idle (same deadlock)". So on the live chain the
  bootstrap miner is plausibly *still* idle-deadlocked: it never produces a fresh
  block hash, so the VM's only fresh-hash chances come from its own restarts —
  and those run straight into this round-gap trap.

### g3. Maintenance sync cannot help

- `maintenance` (`node.rs:2095–2100`) asks a peer for sync when no block has
  finalised for ≥ 5 s. A `SyncRequest` asks for *finalized* blocks from height
  732 (`node.rs:2011–2019`); the peer has none to give — the response is empty.
  Sync heals a node that is *behind*; it cannot manufacture a block that neither
  node has finalised.

### g4. Miner-idle deadlock class in THIS code (HEAD)

- **Fixed for the known triggers.** `MINER_IDLE_REJOB_DELAY` is 30 s (`node.rs:100`):
  after the miner solves (or reports idle) and the block has not finalised within
  30 s, `maybe_prepare_mining_job` retires the job and prepares a fresh one for
  the same height (`node.rs:1560–1583`). The miner thread also reports `Idle` on
  RandomX init failure and on mining error (`node.rs:376–381`, `425–433`), which
  arms the same timer. The ADR-095 deadlock (solved job, miner blocked on
  `job_rx.recv()`, no new job until the height advances) cannot occur in HEAD
  through these paths.
- **Residual hole — inconclusive, minor.** If the miner *thread itself* dies
  (panic), no `Idle` event ever arrives, `miner_idle_since` stays `None`, and the
  retire check `miner_idle_since.map_or(false, …)` (`node.rs:1562–1564`) is false
  forever — the same deadlock shape, one layer down. No evidence for or against
  in the code; check that the `sicash-miner` thread is alive in live logs / CPU
  samples. (Also note the live binary predates the fix entirely, so on the live
  chain the original deadlock is still in play — see §g2.)

### g5. Timeout / backoff, evidence gossip

- **No unbounded timeout growth.** `ROUND_TIMEOUT` is a constant 2 s, used in
  exactly one place (`node.rs:1226`); there is no backoff, no round-length
  growth, no vote-collection timeout. Rounds turn over forever at 2 s — the
  livelock is stable, not a slowdown. Ruled out.
- **Evidence gossip is irrelevant here.** The Q-15 priority lane sorts `Evidence`
  first in each inbound batch (`node.rs:1199–1212`), but there are no
  double-signs between two honest nodes, no equivocation marks, and `tally`
  (`engine.rs:724`) counts full power for both. Ruled out.

## Ranked root-cause candidates

1. **Gossip dedup by block hash + first-seen-wins + both-nodes-propose-own-first
   (§g1 + §(b) + §(d)) — strongest.** Each node accepts its own block first in
   every round, prevotes it (2,425 vs 2,335, both < 3,174), nil-precommits, and
   advances; the peer's re-proposals are dropped by gossip after first sight, so
   the round-jump escape can never fire for the blocks in play. This alone fully
   explains a permanent stall with no fork, no errors, and restarts that fail
   identically.
   **Minimal-fix direction:** include the round in the proposal gossip identity
   (`GossipId::Proposal(block_hash, round)`, `networking/src/lib.rs:539–540`) so
   a re-proposal at a *new* round reaches the engine, where the per-round
   first-seen-wins rule still applies correctly; the node can then jump to and
   adopt the peer's block in a round where it holds no proposal. (Do not weaken
   the engine's per-round first-seen rule itself — that rule is the safety
   property.) Validate with a two-node test that reproduces the split first.
2. **Layer-2 future-drift nil-prevote from clock skew > 120 s (§(f)) — live
   suspect, unproven.** It is the only code-exact explanation for the 25
   bootstrap acceptances that never finalised. **Check first, do not fix blind:**
   compare wall clocks on both hosts and the block-731 timestamp; if skew >
   120 s exists, fix it operationally (NTP) and re-observe before touching the
   policy.
3. **Restart round-gap trap (§g2) — consequence of #1, not independent.** The VM
   restarts at round 0, jumps to a stale round on a queued proposal, and its
   votes are `WrongRound` forever after. Fixed as a side effect of #1 (a
   deliverable re-proposal lets the lagging node jump to the live round and
   adopt the peer's block). Separately, consider making the post-restart jump
   target the highest seen round rather than the first queued proposal's round —
   but only after #1, or there is still nothing to adopt.
4. **Live binary predates ADR-095 (§g2, §g4).** On the live chain the bootstrap
   miner may be idle-deadlocked (documented at height 179), so no fresh block
   hashes are produced on that side at all. Any fix must ship as a fresh launch
   on the HEAD binary (new chain id, as before) — the live binary cannot be
   patched in place.
5. **DAA difficulty (§(e)) — ruled out.** k≈11 at height 732, ~1–2 min per
   solution combined. No fix indicated.
6. **Lock rule (§(a)), MTP Layer 1 (§(f)), timeout backoff, evidence gossip
   (§g5) — ruled out.** No fix indicated.

## Data still needed (live — not readable from this repo)

1. Wall-clock comparison of the two hosts, and the block-731 header timestamp
   (decides candidate #2 and pins the exact DAA numbers for §(e)).
2. Height-0 header timestamp + height-731 header timestamp from either node's
   `chain.log` (exact `asert_next_difficulty` inputs).
3. `warning: PoW verifier warm-up failed` in either node's log (decides the §g2
   lazy-build desync variant).
4. Whether the bootstrap's `sicash-miner` thread is alive / its CPU ticks
   (decides the §g4 residual hole and the live-binary idle deadlock).
5. The rounds attached to the 25 bootstrap "own proposal rejected" lines, and
   whether a prevote for the accepted block followed in the same round (decides
   between candidates #2 and #3 for those events).
