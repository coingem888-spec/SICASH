# Part F wedge — mechanism verification (worker D)

> Fix implementation + verification for the Part F wedge (chain
> `6001401926297059334`, height 380). Root cause established by
> worker B (`code-analysis.md`) and worker A
> (`evidence/ANALYSIS-vote-logs.md`): a **proposal-vs-LOCK split** —
> the bootstrap locked on `3b98..f171` at round 233 (the wedge's only
> prevote polka), precommitted it once, and has prevoted it 1,072x
> since while proposing new blocks; the VM prevotes the bootstrap's
> proposals but the tally still splits `{3b98:1365, other:1635}` vs
> quorum 2,001. ADR-107's tie-break only manipulates proposals, never
> votes or the lock, so it cannot fix this wedge. This document records
> the fix, the test evidence, and the testnet comparison. It does NOT
> decide the ADR — the coordinator owns that.

## 1. The fix (3 parts, one binary)

All in repo `~/workspace/sicash/`, uncommitted (coordinator to review
and commit). No chain parameters, wire format, or finalization rules
changed. No designated-proposer revival; the void path is kept.

### 1.1 Primary: locked node re-proposes its locked value

- `crates/sicash-consensus/src/engine.rs` — `LockedValue` now retains
  the locked **block** (`block: Option<Block>`), set in
  `take_precommit` when the node holds the proposal for the polka
  hash; `None` when the lock was taken on a polka for a hash whose
  proposal was never held (then the node degrades to today's
  behaviour). New accessors: `locked_block()`, `is_locked()`,
  `proposal()`. Cleared with the lock on `advance_height`; survives
  `advance_round` (the per-round proposal is cleared by it).
- `crates/sicash-node/src/node.rs` — `act()`, PoW arm: when locked
  with a retained block and the engine holds no proposal this round,
  the node re-proposes the locked block at `propose_round()`,
  promptly (no ADR-106 jitter wait — it must reach the peer before
  the peer's jitter expires so the peer adopts it first-seen), and
  records it as a tie-break candidate. While locked, the mined branch
  is skipped entirely (the prevote is the locked value regardless, so
  a mined proposal could only lose the race and drop the job on
  rejection); job + solution survive. Safety: the locked value already
  had a prevote polka once (that is how the lock formed), so
  re-proposing it cannot create a second finalizable value; the
  `check_proposal_valid` guard still applies to tie-break candidates.

Expected effect (live shape): the bootstrap re-proposes `3b98` every
round; the VM's candidate set becomes `{own, 3b98}`; the tie-break
freezes on `min(3b98, own)`; the VM stands down and prevotes `3b98`
(its engine holds it first-seen); the bootstrap prevotes `3b98`
(locked); polka 3,000 → both precommit `3b98` → finalize → lock
clears on height advance.

### 1.2 Complement (a): void only after K=3 consecutive stand-down rounds the winner missed

- `crates/sicash-node/src/tiebreak.rs` — `TieBreak` gains a
  `winner_absent_streak` counter and
  `VOID_AFTER_EMPTY_STANDDOWN_ROUNDS: u32 = 3`. The void fires only on
  the third consecutive stand-down round in which the frozen
  winner's block did not arrive; the winner arriving, or any round
  the node did not stand down in, resets the streak. Live round 1227
  voided the freeze on the first missed round (the winner's job hit
  the ~30 s stale retirement); with K=3 that freeze survives. Cost
  when the winner really is dead: at most two extra wasted rounds
  (~4 s) per height. The void path is NOT removed: without any void,
  a freeze on a truly retired winner would stand the loser down
  forever.
- The count is keyed to the WINNER's absence, not to zero candidates
  (refined after the first wedge testnet run — see §4.3): a round in
  which some other block arrives but the winner's does not is still a
  round the winner missed. Counting zero candidates instead let a
  live non-winner candidate keep a dead winner's freeze alive
  forever — the locked node's re-proposal arrived every round while
  the frozen winner was retired, and the loser stood down for it for
  40+ rounds.

### 1.3 Complement (b): loser prevotes the frozen winner from memory

- `engine.rs` — new `prevote_fallback: Option<Proposal>` field.
  `prevote_choice` prevotes the fallback (subject to the same
  future-timestamp rule as a proposal) when unlocked with no proposal
  held. The fallback is NEVER consulted for the first-seen decision
  (`on_proposal` untouched) or by `prevote_timeout` (deliberately
  untouched: `take_prevote` runs on every `act()` tick, so a set
  fallback is always prevoted before any timeout fires); it is
  cleared on height advance.
- `node.rs` — the node retains the winner's full proposal
  (`winner_proposal`, plus `last_valid_competitor` for the
  duplicate-rejected-but-valid case), sets it when a validated
  proposal's hash is the frozen winner or at freeze/refreeze time
  from the competitor / held proposal, clears it on void and on
  height advance, and syncs the engine fallback every tick in
  `act()` before the prevote step. If the node does not hold the
  winner's block, it still prevotes nil (it must not prevote a hash
  it cannot help finalize; when a polka later forms for the retained
  hash, `finalize_by_hash` records pending finality and finalizes
  when the proposal arrives — the existing path). The fallback is
  consulted only by `prevote_choice` (the timeout path is
  untouched: `take_prevote` runs on every `act()` tick, so a set
  fallback is always prevoted before any timeout fires).

## 2. Unit tests

New tests (all in-repo, run by name):

| Test | Where | What it proves |
|---|---|---|
| `take_precommit_retains_locked_block_and_clears_on_height` | `engine.rs` | lock keeps the block; survives `advance_round`; proposal cleared |
| `lock_without_held_proposal_retains_no_block` | `engine.rs` | polka without a held proposal locks with `block: None` (graceful fallback) |
| `prevote_fallback_prevotes_frozen_winner_without_proposal` | `engine.rs` | fallback prevoted with no proposal; live proposal wins; survives round advance; cleared explicitly |
| `void_after_three_empty_stand_down_rounds_not_one` | `tiebreak.rs` | freeze survives 2 winner-absent stand-down rounds, voids on the 3rd |
| `winner_absent_streak_resets_on_arrival_or_no_standdown` | `tiebreak.rs` | streak resets on winner arrival / non-stand-down round |
| `void_when_winner_absent_but_other_candidates_arrive` | `tiebreak.rs` | void fires on winner absence even when other candidates arrive (the refinement; would stay frozen under the first zero-candidates rule) |
| `locked_node_reproposes_locked_block_and_finalizes` | `node.rs` | **wedge-break**: lock on A with peer precommit withheld → round 1 re-proposes A (never a mined block) → peer adopts A → height finalizes on A |
| `standdown_loser_prevotes_frozen_winner_from_memory` | `node.rs` | loser prevotes frozen winner from memory rounds 1–3 with no proposal arriving; freeze survives rounds 1–2, voids after round 3; own block proposed again round 4 |

Updated tests: `locked_node_prevotes_its_locked_block_not_a_new_proposal`
(`LockedValue` literal gains `block: Some(...)`);
`void_on_empty_stand_down_round_and_kept_when_winner_arrives` (void
now after 3 winner-absent rounds, not 1).

### NEUTER (the wedge test is not vacuous)

With the locked re-proposal temporarily forced off in `act()`
(`locked_block()` replaced by `None`), the test
`locked_node_reproposes_locked_block_and_finalizes` **FAILS** on the
"round 1 must re-propose the locked block" assertion (the node
proposes its mined block instead and the height never finalizes).
The neuter was reverted immediately; the committed tree contains the
fix. This follows the repo's own neuter discipline (cf. the tiebreak
test's documented `stands_down`-false check).

## 3. Full suite

Final tree (after the void refinement; the rest-of-workspace run
happened after the campaign, so no testnet timing was distorted):

- `cargo test -p sicash-consensus --lib --release -- --test-threads=1`
  (serialized — the parallel run OOM-kills on this VM):
  **106 passed, 0 failed, 0 ignored** (425.37 s).
- `CARGO_BUILD_JOBS=1 cargo test --workspace --exclude
  sicash-consensus --release -- --test-threads=1`: **504 passed,
  0 failed, 1 ignored** (bridge 28, core 265, economics 25,
  mempool 15, modules 20, networking 25, node bin 101,
  integration targets 1+1+2+9+1+11).
- **Combined workspace total: 610 passed, 0 failed, 1 ignored**
  (previous total 609; +1 is the new
  `void_when_winner_absent_but_other_candidates_arrive` test).

## 4. Local 2-node testnet (fix vs control)

Harness: `~/workspace/sicash-latency-runs/partf-fix/` (copy of worker
C's `partf-testnet.py` + `partf-analyze.py`, stakes 1635/1365, quorum
2001, fresh test chain id `6001401926297059363` — never a live id and
distinct from worker C's `...9362`; ports 19933+, throwaway datadirs).

### 4.1 Why there is no binary-swap un-wedge demo

Option (i) in the brief — start from a locally reproduced wedge on the
current binary and show the fixed binary un-wedging it — is not
demonstrable by restarting nodes: the engine lock is **in-memory
only** (no persistence of `LockedValue` anywhere in the node; verified
by grep — the lock lives in `Engine::locked` and dies with the
process). A restart clears the lock, so any post-restart finalization
would prove the restart, not the fix. The deterministic wedge-break
evidence is therefore the node-level test in §2 (a live locked node,
same process, no restart: no re-proposal → no finalization; with the
fix → finalization on the locked block), plus the prevention runs
below. A local wedge reproduction on the current binary would also
only re-confirm worker C's control baseline, not add fix evidence.

### 4.2 Runs

Fixed binary: `~/workspace/sicash-partf-fix-binary/sicash-node`.
Two builds from this (uncommitted) tree — the tree changed once
during verification, see §4.3:
- Build 1, SHA256
  `19bcc1ddd2b8184a9d4678379598fb930983927ba78941d581bfc23a2e180092`
  (smoke + first wedge run; K=3 void counted zero-candidate rounds).
- Build 2 (current), SHA256
  `b171d5fd182ce228ccaf6146f76eecc16cf69192da09e863f5c7c7b98fc4a9fb`
  (wedge runs 2–3 + prevention campaign; K=3 void counts rounds
  the winner missed).
Control binary (worker C's): SHA256
`d84d133c653b6943c87721872d56c085629c3ea64877089934ee412df17eb13e`
(live Part F binary, ADR-107 single-round void).

Smoke (fixed binary build 1, standard harness, chain `...9363`, L300):
`FIX-smoke`, target 10 — PASS, 10 heights in 42 s, 0 stalls,
rej/h 0.273. Binary + harness work.

### 4.3 Constructed wedge-unblocking demonstration (the decisive check)

Worker C's control runs never reproduced the wedge locally (0 wedges
in 600 heights) and the live void signature never fired locally (the
proxy delays but never drops). So instead of waiting for a stochastic
wedge, the wedge is CONSTRUCTED deterministically with a one-way
proxy hold (`wedge-testnet.py`, chain `...9364`, same stakes/quorum/
latency): hold node1→node0 from t=20 s for 60 s. Node1 still sees
node0's votes and locks on node0's block (prevote polka in node1's
tally, node0 precommits nil); node0 never sees node1's votes, so
nothing finalizes. The hold lasts 60 s so node0's mining job for the
locked block retires on the ~30 s stale timer — node0 cannot
re-propose the locked block itself after the lift, so only the
FIXED node's re-proposal can break the wedge. Then lift and observe
150 s.

- OLD arm (`WEDGE-old`, live binary): expected verdict `wedged` —
  height stuck, node1 prevoting the locked hash every round.
- FIXED arm (`WEDGE-fix`, fixed binary): expected verdict `unwedged`
  — height finalizes on the locked block within seconds of the lift,
  with `locked re-propose` lines on node1 and the finalized hash
  matching the locked hash's prefix.

Results:

- OLD arm (`WEDGE-old`, live binary d84d133c, chain `...9364`, L300):
  **verdict `wedged`**. Hold 1to0 from t=20 s (h0=7, h1=6); LOCK on
  node1 at height 7, round 4, hash `86f4..748f`, t=22 s; LIFT t=80 s;
  wedge height 7 **still stuck 150 s after lift** (wall 232 s). After
  the lift: node1 prevoted `86f4` 72× (every round, `locked=true`),
  72 round ends `polka=none`, 0 polkas; node0 never prevoted `86f4`
  after the lift (last V prevote 31.5 s BEFORE the lift — its job for
  V retired pre-lift, so the anti-confound holds: nobody re-proposed
  V); tallies split `{other:1650, 86f4:1385}` vs quorum; node1 own
  proposals rejected 91×; rej/h 2.167 (control baseline ~0.37). The
  construction reproduces the live wedge shape exactly, including
  the tally powers (1650/1385 — stakes grew slightly from auto-bonded
  block rewards over heights 0–6).
- FIXED arm, first run (`WEDGE-fix`, fixed binary 19bcc1dd — pre-refinement
  void, zero-candidates rule): **verdict `unwedged`**. Hold 1to0 from
  t=20 s (h0=7, h1=7); LOCK on node1 at height 7, round 5, hash
  `c246..18c7`, t=22 s; LIFT t=80.1 s; wedge height 7 **finalized
  88.1 s after lift** (t=168.1 s, wall 170 s). Finalized hash
  `c246c92f…0318c7` matches the locked short prefix — the height
  finalized ON THE LOCKED BLOCK. Node1 `locked re-propose` lines: 52
  (rounds 7–74). Node0 prevoted `c246` only 1× after the lift (round
  74, the finalizing round). **The wedge broke, but 88.1 s is not "a
  few rounds"** — the delay was investigated round by round before
  any claim was made, and it exposed a real interaction between the
  new parts (see below).
- FIXED arm, second run (`WEDGE-fix2`, refined binary b171d5fd): **no
  wedge constructed** — the 60 s hold expired with no lock on node1
  (wall 81.7 s, final height 4). Wedge construction is stochastic:
  a lock needs a prevote polka to form on node1's side during the
  hold, and it did not this time. Not a fix failure; the run was
  discarded and repeated.
- FIXED arm, third run (`WEDGE-fix3`, refined binary b171d5fd):
  **verdict `unwedged`, 6.0 s after lift**. LOCK node1 height 7,
  round 5, hash `2158..49a8`, t=22 s; LIFT t=80.1 s; finalized
  t=86.1 s on hash `2158809c…8349a8` — matches the locked prefix.
  Node1 `locked re-propose` lines: 24. Node0 froze on the locked
  block at round 33 (winner `2158..49a8`, candidates 2), stood down,
  prevoted it rounds 34–35, finalized. The locked hash here is LOW
  (0x21), so min-hash favours it immediately — part of the 88 s →
  6 s difference is hash-rank luck, not the refinement alone (see
  below).

Why 88.1 s in the first FIXED run (round-by-round forensics,
`WEDGE-fix/node0.log` / `node1.log`):

1. **Min-hash freezes on the peer's smaller live blocks.** The
   locked hash was HIGH (`c246`, 0xc2). Node0's own blocks
   (`4ca4`, then `402f` after a job rotation) are smaller, so the
   tie-break froze on node0's blocks, not on the locked value, and
   node0 kept proposing its own block. The locked value only became
   the freeze winner at round 73, when node0's job had rotated to a
   block larger than `c246`. Convergence time therefore depends on
   the locked hash's rank: a low locked hash converges in rounds, a
   high one waits for the peer's ~30 s job rotations (P(new block >
   `c246`) ≈ 24% per rotation).
2. **Stale freezes that could not void (the K=3 rule as first
   written).** Once node0's frozen winner retired (job 11 `4ca4`,
   retired t=…283), node0 stood down for it for 9+ rounds — but the
   void never fired, because the locked node's re-proposal arrived
   every round and the void counted *zero-candidate* rounds. A live
   non-winner candidate kept a dead winner's freeze alive
   indefinitely. This is a genuine Fix-1 × Fix-2 interaction, and
   it was fixed before the campaign: the void now counts
   consecutive stand-down rounds **the winner missed** (other
   candidates arriving do not reset it) — see §1.2, plus the new
   unit test `void_when_winner_absent_but_other_candidates_arrive`.
   With that rule the stale `4ca4` freeze would have voided after 3
   rounds; the remaining delay would have been one job rotation
   (~30 s), i.e. the refinement removes the unbounded part of the
   delay but not the hash-rank part.
3. **Round-phase shift.** Node1's round ends lag node0's by
   0.9–1.9 s for the same round number, so re-proposals arrived at
   node0 a median 1641 ms into its round (n=15, max 2039 ms) —
   usually after node0 had already proposed and prevoted its own
   block. Nothing in this fix controls the peer's round phase; it
   is reported as a limit, not fixed here.

Net: the fix demonstrably breaks a reproduced wedge (two independent
constructed wedges finalized on the locked block; the old binary
stayed wedged 150 s past the lift on the same construction). Speed
of convergence varies with the locked hash's rank and round phase:
6 s observed for a low locked hash, 88 s for a high one with a
stale-freeze interaction that has since been fixed at the rule
level. The 88 s run is not re-run on the refined binary at wedge
level — the campaign's prevention runs (next section) are the
remaining testnet evidence, and the unit test isolates the
refinement.

### 4.4 Prevention runs (fix vs control)

Campaign `run-fix.sh` (fixed binary build 2, `b171d5fd…`), 600 heights
total, chain `...9363`:

| run | latency | heights | wedges | stalls | rej/h | freeze | standdown | void | WrongRound | polka=none |
|---|---|---|---|---|---|---|---|---|---|---|
| FIX-L300-s1 | 300±75ms | 200 | 0 | 0 | 0.151 | 118 | 50 | 0 | 36% | 86% |
| FIX-L300-s2 | 300±75ms | 200 | 0 | 0 | 0.181 | 110 | 43 | 0 | 33% | 80% |
| FIX-L50-s1 | 50±10ms | 200 | 0 | 0 | 0.206 | 20 | 7 | 0 | 27% | 62% |
| Control L300-s1 | 300±75ms | 200 | 0 | 0 | 0.392 | 114 | 55 | 0 | 37% | 75% |
| Control L300-s2 | 300±75ms | 200 | 0 | 0 | 0.357 | 110 | 55 | 0 | 42% | 73% |
| Control L50-s1 | 50±10ms | 200 | 0 | 0 | 0.251 | 52 | 21 | 0 | 35% | 60% |

Split rate roughly halves vs control (0.15–0.21 vs 0.25–0.39);
freeze/standdown/void counts keep the same shape; no liveness
regression (0 stalls in 600 heights). The likely cause of the lower
split rate is the two complements working as designed (K=3 void keeps
freezes alive through delivery misses; prevote-from-memory lets the
loser converge on the winner's block in-round) — stated as
hypothesis, not proven; the runs were not designed to isolate it.
Honest limit, repeated: 0 wedges is already the local control
result, so these runs prove no-regression, not prevention. The
locked re-proposal path engaged exactly once in the wild:
FIX-L50-s1 height 180, node0 locked on `6234..58ff`, re-proposed it,
height finalized on that hash 0.28 s later.

## 5. Honest limits

- Convergence time after the lift is not bounded to a few rounds: it
  depends on the locked hash's rank (min-hash freezes on the peer's
  smaller live blocks until its job rotates above the locked hash)
  and on round-phase shift between the nodes (re-proposals arrived a
  median 1641 ms into the peer's round in the slow run). Observed:
  6 s for a low locked hash, 88 s for a high one. The fix guarantees
  the wedge breaks (the locked value is re-proposed every round
  forever), not that it breaks fast. A lock-aware tie-break or
  round-phase alignment could speed it; neither is in this fix.
- The node-level wedge test is deterministic and single-height: it
  proves the mechanism (locked re-proposal → peer adoption →
  finalization) in the exact live shape, but it is a scripted peer,
  not a live network — delivery timing, WrongRound discards, and the
  anti-aligned job cycles of the live chain are not in it.
- Testnet prevention runs are stochastic: the wedge is rare (~1 in 4
  L300 runs pre-ADR-107, ~1 in 700 heights), so 200-height runs
  showing 0 wedges are consistent with both "fix works" and "no wedge
  would have formed anyway". Their value is (a) the fix does not
  regress liveness/throughput vs control, and (b) engagement counts
  (`locked re-propose` lines, freezes/voids) showing the new paths
  actually run.
- The fallback retention has a known gap: if the frozen winner is the
  node's OWN block, rejected locally and never broadcast, no side
  retains it and the fallback stays empty (pre-existing ADR-107
  asymmetric-knowledge limit, worker B §5). The freeze then voids
  after K=3 empty stand-down rounds as designed.
- `locked re-propose` proposes promptly without jitter: if BOTH nodes
  are locked on the same value, both propose it immediately each
  round; the first-seen loser of that race falls through to the mined
  branch only if unlocked — while locked the mined branch is skipped,
  so no job is dropped; the height finalizes on the locked value the
  same round.
