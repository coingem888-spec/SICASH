# ADR-095 — Miner-idle deadlock fix (Phase D, W0)

Status: implemented in `crates/sicash-node/src/node.rs`, regression test added.
No commit (coordinator integrates). No block-format, consensus-rule, or
DAA change: node-local scheduling only.

## 1. The incident (evidence)

Part D live stall, 2026-12-01, height 179 (record:
`docs/testnet/genesis-launch-2026-12-01.txt`, parent-verified addendum):

- Chain stuck at height 179 (last finalized 178) for 11+ min. Both nodes
  healthy, no errors, no "own proposal rejected" in either log.
- Decisive measurement: BOTH miner threads at 0 CPU ticks over a 5–10 s
  sample (VM node `sicash-miner` TID 8089: 18557 → 18557 in 10 s;
  bootstrap TID 36827: 31558 → 31558 in 5 s). The miners were BLOCKED
  waiting for a job, not starved of cycles. Host load 0.20, 389 MB free.
  The "CPU throttling" hypothesis for the earlier stall is NOT supported.
- Recovery (proven live): restart the VM node only. Height 179 → 181
  within 15 s, → 189 in ~75 s, → 196 with both nodes agreeing on root
  `c623d005…`; miner back to ~93% of a core. The bootstrap's miner stayed
  idle (same deadlock) — the VM node's miner alone produced blocks and
  the bootstrap voted/finalized them.
- Production DAA target at the stall was D=256; a demo `mine` at that
  target found a solution in 9.5 s (~24 H/s single-threaded). Hashrate
  was fine — the miners simply were not running.

## 2. The mechanism

`miner_thread` (`node.rs`): after finding a solution it sends it on the
channel and blocks on `job_rx.recv()` for the next job (`current = None`).

`maybe_prepare_mining_job` (main loop, every tick): returns early — no
new job — while `self.mining_job` still holds a job for the current
height with the same `prev_hash`.

So: miner solves → solution proposed → block does not finalize promptly
→ height never advances → no new job is ever sent → miner idles forever.
A liveness deadlock. Both miners hit it at the same height (both had
solved a job for 179).

Why the solved block did not finalize live is a consensus-layer question
(two nodes each proposing their own block for 179, votes split, no
quorum) and is OUT of scope here: this fix does not touch consensus.
What matters for this fix is the node-local consequence — a solved job
whose block never finalizes must not park the miner forever — and the
proven recovery: a fresh job (new timestamp, fresh tx set) unblocks the
chain, exactly as the restart did.

## 3. The fix (chosen approach)

**Re-prepare the job on a timer while the height is unchanged, keyed on
tracked miner-idle state.** Concretely:

- New tracked state: `RealNode::miner_idle_since: Option<Instant>` —
  "the miner thread holds no job, since this instant". Set when the main
  loop drains a `MinerEvent::Solved` for the current job, or a
  `MinerEvent::Idle` for the current job (see below). Cleared when a job
  is handed to the miner, and when the tip advances.
- New channel event: `MinerEvent::{Solved(MinedSolution), Idle { job_id }}`
  replaces the bare `MinedSolution` on the miner→main channel. `Idle`
  is sent when the miner drops a job WITHOUT a solution (RandomX init
  failure, or a mining error) — the same idle shape with a different
  trigger, previously unobservable to the main loop and equally
  deadlocking. The `job_id` on `Idle` (and the existing id check on
  `Solved` via `solution_is_current`) is load-bearing: a stale event
  arriving after its job was replaced must NEVER mark the miner idle,
  or the main loop would retire a job the miner is still grinding.
- New constant: `MINER_IDLE_REJOB_DELAY = 30 s`.
- `maybe_prepare_mining_job`: when the active job is for the current
  height/prev_hash AND the miner has been idle on it longer than the
  delay, retire the stale job (`mining_job = None`,
  `pending_solution = None`) and fall through to prepare a fresh job
  for the SAME height. While the grace runs, the old block keeps being
  re-proposed every round (ADR-014 honoured while it can still
  finalize); only after many rounds with no finality is it abandoned.
- The fresh job is proposed in a LATER round, never the same round:
  `proposed_round` is NOT reset on retirement, preserving one proposal
  per round per proposer (no equivocation-shaped behaviour).
- The miner's `Stop` path is unchanged (no `Idle` is sent on `Stop`),
  and the tip-advance path still clears the job and sends `Stop`.

Net effect: after solving, the miner idles at most ~30 s (plus solve
time) before a fresh job arrives; the chain keeps receiving fresh
proposals until one finalizes — the restart recovery, automated,
without a restart. The watchdog's >10 min restart remains as a
backstop, but should no longer fire for this cause.

### Why 30 s

`ROUND_TIMEOUT` is 2 s; a healthy block finalizes within a few rounds
(≤ ~5 s). 30 s is ~15 rounds of re-proposal — far beyond any healthy
finalization, yet far below the 11-min observed stall and the >10 min
watchdog threshold. Retiring earlier would churn jobs on
slow-but-healthy heights; retiring later just lengthens the stall.
Even if a healthy block were retired at 30 s, the consequence is only
a fresh proposal (new timestamp) — progress, not a correctness
violation.

### ADR-014 (fixed value across rounds) — why retiring is safe

ADR-014's rule exists because a fresh block every round would strand a
lock formed on an earlier round's block (`finalize_by_hash` only
finalizes the CURRENT proposal). Two points:

1. During the 30 s grace the value stays fixed and is re-proposed
   every round — ADR-014 is honoured for as long as the block has any
   realistic chance to finalize.
2. A quorum lock on the old block would have finalized it: a lock needs
   2/3 prevotes, and the lockers then precommit the locked value, which
   is itself a quorum. A block unfinalized after ~15 rounds has no
   quorum lock; abandoning it strands nothing. This is also what the
   live restart did, and the chain moved.

## 4. Rejected alternatives

- **Clear `self.mining_job` as soon as its solution is sent.** Breaks
  the re-proposal path: `act()` rebuilds the block from
  `self.mining_job` every round, so clearing it on solution arrival
  would leave the pending solution unproposable — the block would get
  at most one proposal, strictly worse for finalization. Clearing it
  only after the proposal, without tracking, is equivalent to the
  chosen fix minus the grace period (no re-proposal window at all).
- **Re-issue the SAME job (same header bytes) for the miner to
  re-grind.** The miner would deterministically find the same nonce
  again — busywork that produces nothing proposable. Grinding the same
  job from a different nonce offset would produce a different block
  (different nonce → different hash → different value), which is just
  the chosen fix with extra steps and no benefit.
- **Keep the old block as the proposed value while the miner grinds
  fresh jobs "speculatively".** The fresh solutions could never be
  proposed without abandoning the old value, so the chain would stay
  stuck; the miner would burn cycles on solutions nobody uses.
- **Timer-only, without tracking miner-idle state.** Job age alone
  cannot distinguish "miner grinding" from "miner idle after init
  failure". Retiring on age would discard healthy in-progress work
  (at high D a solve takes longer than any reasonable grace). The
  tracked `miner_idle_since` is what makes the timer safe.

## 5. What did NOT change

- Block format, header, tx roots: untouched. A fresh job is built by
  the same `build_block_parts` path as any job.
- Consensus rules, engine, votes, quorum, DAA target: untouched.
- `MinerCommand` (`Mine`/`Stop`), chunk size, RandomX VM caching:
  untouched.
- PoS mode, `--no-mine`, transition logic: untouched (the retirement
  path runs only when a PoW job is active for the current height).

## 6. Tests

Regression test `solved_unfinalized_job_is_reprepared_after_idle_grace`
(`node.rs` tests module), drives the real scheduler
(`maybe_prepare_mining_job` + `act`) on the test thread:

- Genesis with TWO equal validators (10 + 10) but only this node
  running: its block can never reach a prevote quorum (10 of 20 < 14),
  so the proposal is accepted and re-proposed but finality never
  comes — the live stall's shape at the scheduler layer. (The
  two-proposer vote split that caused it live is a consensus-layer
  phenomenon, not this fix's scope; the test reproduces the exact
  node-local state the stall produced: solved job, height never
  advances, miner idle.)
- Asserts: no fresh job before the grace (ADR-014 window preserved);
  after aging `miner_idle_since` past the grace, a fresh job for the
  SAME height is prepared, stale job + solution retired, miner grinds
  it (its solution arrives and is drained), and the fresh block is
  proposed at the next round while the stale round-0 block is never
  proposed again.
- Jobs are told apart by id and proposals by round, never by nonce:
  a fresh job for the same height may legitimately rebuild an
  identical block when the timestamp second has not changed.
- The idle marker is aged directly to skip a real 30 s wait; the
  miner solves at the height-0 max target on the first nonce.

Targeted release runs (coordinator runs the full suite at integration).
All in the SHARED tree (`~/workspace/sicash/`, with the other Phase D
workers' changes also present):

- `cargo test -p sicash-node --release solved_unfinalized_job_is_reprepared_after_idle_grace`
  → `ok. 1 passed; 0 failed` (14.75 s; 83 filtered out).
- `cargo test -p sicash-node --release mine`
  → `ok. 4 passed; 0 failed` (`mine_args_parse_and_reject`,
  `agent_mines_a_puzzle_end_to_end`,
  `no_mine_flag_disables_miner_thread`,
  `mined_blocks_finalize_and_restart_in_pow_mode`).
- `cargo test -p sicash-node --release restart_in_pos_mode_keeps_transition_height`
  → `ok. 1 passed; 0 failed`.
- `cargo test -p sicash-node --release solution_currency`
  → `ok. 1 passed; 0 failed` (isolated tree; not re-run in the shared
  tree — adjacent, unchanged code).

Sensitivity check (isolated checkout of HEAD 457dd77 + only this
item's 17 diff hunks, `/tmp/sicash-w0-check`, patch
`/tmp/w0-only.patch`): the regression test PASSES with the fix
(13.31 s) and FAILS with the fix neutered (`idle_stale = false`):
`assertion failed: node.maybe_prepare_mining_job(unix_now())` at
the step-4 assertion — i.e. the test detects exactly the deadlock
(no fresh job ever). The isolated run was needed because the shared
tree did not compile for most of this session (other workers'
in-flight breakage: W6's `issued_total` field missing in
`sicash-core/src/state.rs`, then fork-tooling errors in
`sicash-node/src/fork.rs`, then a new `sandbox.rs` FFI `open`
signature error); the shared-tree runs above were done once it
compiled again.

Local testnet run: NOT run. `scripts/phase13-testnet.sh` is a heavy
4-node M1–M4 run (~2+ min plus build) whose design is single-miner
(only node 0 mines; nodes 1–3 run `--no-mine`), so it cannot
reproduce the two-proposer stall shape anyway — the height-179 stall
is timing-dependent (both miners solving for the same height
near-simultaneously, once in ~179 blocks) and is NOT reliably
reproducible on a local testnet. The regression test above is the
reproducible evidence; the mining end-to-end test
(`mined_blocks_finalize_and_restart_in_pow_mode`, passing) is the
live-mining smoke check. A testnet run would add no signal for this
fix.

## 7. Open / not done here

- The consensus-layer question of WHY the two live proposals split
  votes for 11 min (two competing blocks for 179, neither reaching
  quorum) is not answered by this fix and not in W0's scope. If it
  recurs, it needs a consensus-side look (vote-split / lock behaviour
  under competing proposers), not a miner-side one.
- Q-22 (PoS validator incentive after transition) and the unbonding
  terms: explicitly NOT decided here.
- `MINER_IDLE_REJOB_DELAY = 30 s` is a judgment value (see §3); Boss
  may revise it. The mechanism does not depend on the exact number.
