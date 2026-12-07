# SICASH Payout Statement (Phase 12)

One document stating, for each payout layer, what is bonded vs
spendable, when it settles, and when burn applies. All values below
are **decided** (ADRs cited); nothing here invents a new mainnet
value. The normative code is `crates/sicash-core/src/payout.rs`;
this document must agree with it — if they ever disagree, the
document is wrong until the coordinator rules (code and document
were written together in Phase 12, W4).

Related rules implemented elsewhere and reused here, not restated
as new decisions: the economics simulator's settlement logic
(`crates/sicash-economics/src/lib.rs`, `run_sim`: epoch `e` pays
at `e + DISPUTE_WINDOW_EPOCHS + 1`, from the settled epoch's
pool) and the burn cap (`solutions capped by balance / burn`).

## Shared parameters

| Parameter | Value | Source |
|---|---|---|
| Block target | 60 s | ADR-062 |
| Epoch length | 1,440 blocks = 1 day (86,400 s) | ADR-068 |
| Dispute window | 2 epochs | ADR-028/ADR-076 |
| Settlement delay | 3 epochs (window 2 + 1) | ADR-066/ADR-076 |
| Burn suspension | first 4 epochs, 0–3 (window 2 + 2) | ADR-066 |
| Burn per solution | 500, flat | ADR-073 |
| Verifier share | 0% | ADR-077 |
| Minimum bond | 1,000 | ADR-064/ADR-080 |
| Transition threshold S | 100,000 total bonded stake | ADR-080 |
| Transition height H | 43,200 blocks (30 days) | ADR-080 |
| Validator cap | 100 | ADR-080 |
| Initial daily pool | 14,384 / epoch | ADR-071 |
| Halving interval | 730 epochs (2 years) | ADR-070 |
| Supply cap | 21,000,000 (true total 20,996,990) | ADR-071 |

## Layer 1 — PoW block rewards: BONDED, immediate, no burn

- **What:** the reward for mining a block.
- **Bonded vs spendable:** **bonded, never spendable.** The reward
  is credited to the miner's bonded stake (ADR-064, auto-bond).
  No part of a block reward ever lands in the spendable balance.
  Code: `payout::credit_block_reward(bonded_before, reward)` →
  `BlockRewardCredit { bonded_after, became_validator }`.
- **When it settles:** **immediately, in the block itself.** There
  is no dispute window and no settlement delay on block rewards:
  the credit applies when the block is applied. (Contrast Layer 2,
  which waits out disputes.)
- **When burn applies:** **never to the reward itself.** Burn is
  charged per solution *submitted* (Layer 2 / mining eligibility),
  not per reward received. A block reward is not reduced by burn.
- **Validator activation:** a miner becomes an active validator
  when bonded stake reaches the minimum bond **1,000**
  (`payout::is_active_validator`, `became_validator` on the exact
  crossing). Bonded stake is the only voting power.
- **Counting toward the PoS transition:** auto-bonded block rewards
  **and** explicit bonds (Phase 10 `TxBody::Bond` /
  `State::bond`) are the same bonded stake, so **both count**
  toward threshold S. The transition triggers when total bonded
  stake reaches **S = 100,000** OR the chain reaches height
  **H = 43,200**, whichever comes first (ADR-063):
  `payout::transition_triggered(total_bonded, height)`.
  S is measured on the chain-wide total
  (`State::total_bonded_stake()`).

## Layer 2 — Point rewards: SPENDABLE, settle at e+3, burn suspended epochs 0–3

- **What:** rewards for verified work — 1 verified claim =
  1 point (ADR-021), distributed pro-rata from the epoch pool:
  `Reward_i = Pool * points_i / total_points` (integer floor
  division). The pool that pays is the **settled epoch's** pool,
  not the settlement epoch's pool (halving follows the epoch that
  earned the points).
- **Bonded vs spendable:** **spendable.** Settled point rewards
  credit the earner's spendable balance
  (`PayoutMode::Spendable` in the simulator). They do **not**
  auto-bond and do **not** count as voting power unless the holder
  later bonds them explicitly.
- **When it settles:** points earned in epoch `e` settle at epoch
  **`e + 3`** (`payout::settlement_epoch(e)`,
  `payout::is_settled(e, current)`). Epochs `e`, `e+1`, `e+2`
  are the dispute window; the points are final and payable from
  `e+3`. A point revoked by an upheld dispute before settlement
  is never paid (it leaves the epoch bucket — ADR-028/ADR-030).
- **Verifier share:** **0%** (ADR-077). There is **no verifier
  payment path**: `payout::verifier_share(pool)` is always 0 and
  `payout::solver_pool(pool)` is the whole pool. Verification is
  cheap and consensus already requires it, so verifiers are not
  paid separately.
- **When burn applies:** mining burn is **500 per solution
  submitted** (ADR-073), flat — not a percentage of the pool —
  charged through `BurnCategory::Mining`
  (`payout::charge_burn(balance, epoch, solutions)` →
  `BurnCharge { due, charged, solutions_paid, capped }`).
  - **Suspended epochs 0–3:** no burn is due at all, so the first
    miner can earn with a zero balance (ADR-066, bootstrap).
    Burn is effective from **epoch 4**.
  - **Capped by balance:** a miner is never charged more than
    their spendable balance. The charge is `min(due, balance)`;
    the number of solutions that can be submitted in an epoch is
    capped by `balance / 500`
    (`payout::max_solutions_for_balance`). Solutions submitted
    beyond what the balance covers are not burn-covered
    (`solutions_paid < solutions_submitted`, `capped = true`).
  - **Not from bonded stake:** burn is taken from the spendable
    balance only. The simulator's `burn_from_bonded` variant was
    a rejected B2 option (ADR-066 (b)), not the decided rule.

## What this statement does NOT decide

- **Distribution remainder:** DECIDED in integration
  (ADR-082): floor division per address leaves a remainder
  (pool − sum of shares, less than the number of earners),
  and it is handed out one unit at a time to the lowest
  addresses (by address bytes) — the simulator's
  `distribute` leftover rule, implemented as
  `payout::distribute_epoch_rewards`. The paid sum always
  equals the pool when points exist.
- **State wiring:** WIRED in integration (ADR-088).
  Settlement is computed on-the-fly in
  `State::advance_epoch` (epoch e settles at e+3 from the
  point buckets — no pending-payout ledger, because the
  advance is strictly sequential so each epoch settles
  exactly once); the burn is charged at claim verification
  (`State` subtracts `min(500, balance)` per verified
  claim from epoch 4); `State::credit_block_reward` credits
  a PoW block reward as bonded stake. The PoW block reward
  AMOUNT and source are DECIDED (ADR-089, Boss 2026-11-30):
  5/block from the daily pool, PoW phase only, stopping at
  the transition — `credit_block_reward` takes the amount
  as a caller parameter and the Phase 13 caller passes 5
  while in PoW mode, 0 after. No PoW block is produced yet,
  so no issuance exists.
- **Emission beyond the pool schedule:** the pool halves every
  730 epochs from 14,384/day (`payout::daily_pool_for_epoch`),
  reaching 1/day in era 13 (epoch 9,490) and 0 at epoch 10,220.
  Nothing here changes that schedule. The pool a settlement
  actually pays comes from the state's own genesis parameters
  (`halving_interval_epochs`, `initial_pool_per_epoch`), which
  default to the decided values; a test genesis may set a
  shorter interval (ADR-088).

## Consistency check

Every number in the table above appears as a named constant in
`payout.rs` (`MINIMUM_BOND`, `TRANSITION_STAKE_THRESHOLD`,
`TRANSITION_HEIGHT`, `MAX_VALIDATORS`, `BURN_PER_SOLUTION`,
`BURN_SUSPENSION_EPOCHS`, `SETTLEMENT_DELAY_EPOCHS`,
`BLOCKS_PER_EPOCH`, `BLOCK_TARGET_SECONDS`,
`INITIAL_DAILY_POOL`, `HALVING_INTERVAL_EPOCHS`, `SUPPLY_CAP`,
`VERIFIER_SHARE_BPS`), and every rule above has a unit test in
the same file (`cargo test -p sicash-core payout`).

## Phase 13 implementation note (2026-11-30, ADR-090–094)

The reward is now wired, not just decided. The mining loop
(ADR-094) calls `credit_block_reward` with 5 while the
chain is in PoW mode and 0 after the transition
(`State::block_reward_for_height`, ADR-090/092), and the
per-epoch split is derived: the point pool for epoch `e`
is `daily_pool(e) − 5 × pow_blocks_in_epoch(e)`
(saturating at 0), then distributed as above (ADR-082).
A full PoW epoch splits 7,200 to miners + 7,184 to points.
Nothing in this statement's rules changed — Phase 13 only
implements the caller that was missing. The header change
(ADR-091: `proposer_pubkey`, 196 → 228 bytes) is BREAKING:
a chain on the Phase 13 binary needs a fresh launch; the
live Part C chain is incompatible and untouched. Q-22 (no
PoS block reward) is still open.
