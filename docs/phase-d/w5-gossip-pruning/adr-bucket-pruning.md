# ADR-101 — Bucket pruning: settle-then-prune (Q-16(b) follow-up)

- Status: Implemented (Phase D, W5). Consensus change: the state
  root changes. NOT live: the live Part D chain cannot adopt it in
  place.
- Decides: Q-16(b) follow-up — per-epoch point buckets are pruned.

## Context

`State::epoch_points` is a `BTreeMap<(epoch, Address), u64>` holding
every point ever earned, per epoch and claimant. It is committed by
the state root (count + entries in the encoding), so pruning it is a
consensus change, not local bookkeeping: every node must prune the
same buckets at the same advance or the roots diverge.

The buckets grow without bound — one entry per (epoch, claimant)
forever, roughly one epoch per day — while only the last few epochs'
buckets are ever read:

- `settle_epoch_rewards(epoch)` reads ONLY epoch `epoch`'s buckets,
  at the advance to `epoch + 3` (`SETTLEMENT_DELAY_EPOCHS = 3`).
- A dispute that revokes a point (`ClaimDispute`, upheld
  re-verification) subtracts from the bucket of the claim's
  `verified_epoch` — but only while the dispute window is open:
  `current_epoch <= verified_epoch + DISPUTE_WINDOW_EPOCHS`
  (`DISPUTE_WINDOW_EPOCHS = 2`).
- Nothing else in the state machine reads old buckets. The
  `points` map (lifetime points, separate) is untouched by this ADR.

The constraint from ADR-088: settlement is computed on-the-fly from
the buckets at e+3 with no pending ledger. So pruning must settle an
epoch before pruning it — or a pending ledger becomes necessary.

## Decision

**Settle-then-prune, in the same deterministic advance.**

In `State::advance_epoch`, at the advance to `new_epoch`, the epoch
`settle = new_epoch - 3` is settled first
(`settle_epoch_rewards(settle)`), then its buckets are pruned
immediately (`prune_epoch_points(settle)` — retain buckets with
epoch strictly greater than `settle`).

This is safe exactly because the dispute window has already closed:
at the advance to e+3, `current_epoch` becomes e+3, so no dispute
for a claim verified in epoch e can be accepted afterwards, and
settlement has already read the buckets. There is no window in which
a bucket is needed after it is pruned, and no pending ledger is
needed — the design the constraint required.

Pruning happens inside `advance_epoch`, the single choke point every
node applies identically (`apply_block` via `advance_to_height`,
and block builders on scratch state), so every node prunes the same
buckets at the same block and computes the same state root. A node
replaying from genesis prunes at the same advances and lands on the
same roots.

**Bound.** After the advance to epoch N, the retained buckets are
epochs N-2, N-1, N (the two unsettled epochs plus the current one).
Bucket storage is O(3 epochs × claimants per epoch) however long the
chain runs. Buckets are only ever created for the current epoch
(`ClaimVerify`) or adjusted for epochs inside the dispute window, so
nothing outside that window can appear.

**What is lost.** Per-epoch point totals for pruned epochs are no
longer queryable from state — only the paid-out balances remain.
Consequences, accepted deliberately:

- `settled_points_in_epoch` is DELETED. With pruning it could only
  ever report 0: it returned the total once `current_epoch >
  epoch + 2`, but the advance to `epoch + 3` settles and prunes
  that epoch in the same step. Settlement is now asserted on the
  balances (the money moved), which is the stronger check anyway.
- `points_in_epoch` / `epoch_points_total` return 0 for pruned
  epochs. The RPC view that iterates `epoch_points` shows only
  retained epochs.
- No settled-totals ledger was added. One entry per epoch forever
  would have preserved the query, but it would re-introduce
  unbounded (if slow) growth to save a query with no production
  consumer. If a future need for historical per-epoch totals
  arises, it belongs in an archive/index outside consensus state,
  not in the state root.

## Alternatives considered

- **Prune without settling first** (prune at e+2, settle from a
  snapshot): rejected — it needs the pending ledger ADR-088 ruled
  out, or it pays revoked points.
- **Prune later (e.g. at e+10)**: keeps more history queryable but
  the same consensus change for a weaker bound; the dispute window
  closes at e+2, so e+3 is the earliest safe point and the natural
  one — settlement already visits the epoch then.
- **Never prune, archive off-chain**: leaves unbounded state-root
  growth; rejected for a chain meant to run for years.

## Consequences

- Consensus change: the state root after the first prune differs
  from the pre-prune binary's root for the same logical state. A
  live chain cannot adopt this in place; it lands with the next
  genesis (fresh chain, new chain id). A node migrating from an old
  snapshot converges on prune at its next advance, but its root
  differs from a fresh node until then — migration by snapshot is
  NOT supported; the coordinator must do a fresh launch.
- Interaction with W6's `issued_total` (same tree, concurrent
  work): settlement records issuance in the cumulative ledger in
  the same call that precedes pruning. The two changes compose —
  pruning touches only `epoch_points`, issuance only
  `issued_total` — and the long-run test below verifies balances,
  which both changes affect, stay exact.

## Tests

- `sicash-core --release per_epoch_point_buckets_and_settlement`:
  1 passed — updated to assert settlement on balances (epoch 0
  pays 3-of-5 points pro-rata at the advance to epoch 3; epoch
  0's buckets are pruned, epoch 1's survive).
- `sicash-core --release epoch_point_buckets_stay_bounded_over_a_long_run`:
  1 passed — 40 epochs, one claimant (1 point) per epoch: bucket
  count stays at 2 (epochs 38, 39 retained; 0..=37 settled and
  pruned) instead of 40; every settled epoch's claimant balance
  equals exactly the formula pool (daily pool minus 5 per PoW
  block in the epoch); unsettled epochs paid nothing; an identical
  second run lands on the same state root.
- Full `sicash-core --release --lib` run: 262 passed, 1 failed —
  the single failure is NOT this work: it is
  `state_encode_roundtrip_with_transition_fields`, which reads the
  transition fields from the last 24 encoding bytes; W6's
  concurrent `issued_total` append (16 bytes after those fields)
  shifted the tail, so the test now reads 43,200 (the height
  threshold) where it expects `u64::MAX`. Pruning adds no fields
  and touches no encoding layout. Left for W6/coordinator to fix;
  not touched here per coordination rules.
