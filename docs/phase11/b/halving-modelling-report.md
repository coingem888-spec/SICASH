# Halving modelling report — B5 emission under the proposed values

**Status: modelling evidence, NOT a decision.** Boss chose the
emission shape (ADR-069: Bitcoin-style halving), interval
(ADR-070: 730 epochs = 2 years), cap and initial pool (ADR-071:
21,000,000 / 14,384 per day), and burn purpose (ADR-072:
anti-spam). The remaining B5/B1 values (burn rate 100, minimum
work, concentration, settlement, verifier share, minimum bond,
threshold S, height H, validator cap) are PROPOSAL ONLY
(`proposal-next-directions.md`, 2026-11-29) — Boss reviews them
when back online. This report models the halving schedule with
those proposed values, the same "model first" bar as B2
(ADR-065/ADR-069 note). No mainnet rule is approved here. No ADR
is written by this report.

**Simulator extension (new in this work):** `sicash-economics`
gained halving. `SimParams.halving_interval_epochs` (0 =
disabled, preserving all earlier behaviour); the pool of epoch
`e` is `initial_pool >> (e / interval)` — integer halving,
floor, the Bitcoin rule. The pool that pays out is the pool of
the epoch that SETTLED, not the settlement epoch
(`EpochOutcome.pool` records it, and supply accounting is
`issued + unissued == pool` per settled epoch). Scenarios:
`halving_genesis` (30 epochs, zero-balance first miner),
`halving_two_eras` (1,470 epochs, funded miner), and
`halving_burn_crossover` (3,650 epochs, ~10 years, funded
miner). All values below are measured, 2026-11-29.

**Scope note (read first):** the simulator models the
point/burn economy (Phase 5) — agents solving tasks, paying
burn, earning point rewards — NOT PoW block production. The B1
PoW phase (RandomX, 60 s blocks) pays block rewards
(auto-bonded per ADR-064); these scenarios model the point
system's emission under the halving pool. The funded miner
(balance 10,000,000) in the two long runs is a modelling
device to isolate emission dynamics from the balance cap, not
a mainnet fact. The simulator has NO profitability gate: the
miner keeps solving at the target rate even when the expected
reward per solution drops below the burn. Late-era numbers are
therefore the naive-miner bound — a rational miner would cut
solutions, which raises the reward per solution (the fixed pool
splits among fewer points) until solving pays again.

## 1. Emission arithmetic (exact, no simulation needed)

Pool per day by era (initial 14,384, interval 730 epochs):

| Era | Epochs | Pool/day | Era total | Cumulative |
|-----|--------|----------|-----------|------------|
| 0 | 0–729 | 14,384 | 10,500,320 | 10,500,320 |
| 1 | 730–1,459 | 7,192 | 5,250,160 | 15,750,480 |
| 2 | 1,460–2,189 | 3,596 | 2,625,080 | 18,375,560 |
| 3 | 2,190–2,919 | 1,798 | 1,312,540 | 19,688,100 |
| 4 | 2,920–3,649 | 899 | 656,270 | 20,344,370 |
| 5 | 3,650–4,379 | 449 | 327,770 | 20,672,140 |
| 6 | 4,380–5,109 | 224 | 163,520 | 20,835,660 |
| 7 | 5,110–5,839 | 112 | 81,760 | 20,917,420 |
| 8 | 5,840–6,569 | 56 | 40,880 | 20,958,300 |
| 9 | 6,570–7,299 | 28 | 20,440 | 20,978,740 |
| 10 | 7,300–8,029 | 14 | 10,220 | 20,988,960 |
| 11 | 8,030–8,759 | 7 | 5,110 | 20,994,070 |
| 12 | 8,760–9,489 | 3 | 2,190 | 20,996,260 |
| 13 | 9,490–10,219 | 1 | 730 | 20,996,990 |
| 14+ | 10,220+ | 0 | 0 | 20,996,990 |

**Total supply 20,996,990** — the ADR-071 figure, 3,010 under
the 21,000,000 cap (verified by the `halving_pool` unit test,
which sums all 14 eras). The first era issues exactly half the
total supply (10,500,320 of 20,996,990). The pool reaches 1/day
in era 13 (epoch 9,490, ~26 years in) and zero at epoch 10,220
(~28 years). First halving at epoch 730 (2 years), second at
1,460 (4 years).

## 2. Genesis transient under the real pool — PASSES

Scenario `halving_genesis`: one zero-balance miner, bootstrap
4 epochs, burn 100, pool 14,384, verifier 0%, 30 epochs.

- Epoch 0 solves (39 solutions, difficulty floor 8 bits),
  0 burn — the bootstrap works under the small pool too.
- No stall in epochs 4–29: the miner keeps earning after the
  bootstrap ends.
- 30 epochs: 329 points, issued 388,368 (= 27 settled epochs
  × 14,384, exact), burned 26,000, final balance 362,368.
- Closing equation exact: issued = final balance + burned.
- Reward per point 1,180.4 in the first 30 epochs vs the
  steady-state 1,438.4 — the genesis flood (39 solutions in
  epoch 0 before the difficulty tightens) dilutes early points
  by ~18% for one epoch only; by era 0 as a whole the
  reward/point is 1,432.7 (§3), i.e. the flood is negligible
  over an era.

## 3. Two eras: issuance halves, the solution rate does not

Scenario `halving_two_eras` (1,470 epochs, funded miner):

| | Era 0 (pool 14,384) | Era 1 (pool 7,192) |
|---|---|---|
| Points | 7,329 | 7,300 |
| Issued | 10,500,320 | 5,250,160 |
| Burned | 726,000 | 730,000 |
| Reward / point | 1,432.7 | 719.2 |
| Net (issued − burned) | +9,774,320 | +4,520,160 |

- Issued halves almost exactly (ratio 0.5000 — the test pins
  0.45–0.55): era 1 pays half the pool per epoch, same number
  of points.
- The solution rate stays at the target (~10/epoch) across
  the halving; the difficulty ends at 9 bits in both eras.
  The pool halves, the work does not — the halving cuts the
  reward per solution, not the solution rate.
- Burn share of issuance doubles: 6.9% in era 0, 13.9% in
  era 1 (burn is 1,000/day at the target rate vs a pool of
  14,384, then 7,192).

## 4. The burn crossover is era 4 (epoch 2,920, ~8 years in)

Scenario `halving_burn_crossover` (3,650 epochs, funded miner).
Reward per point at the target rate (10 solutions/epoch),
measured per era:

| Era | Pool/day | Reward/point | Burn share | Net/era |
|-----|----------|--------------|------------|---------|
| 0 | 14,384 | 1,432.7 | 6.9% | +9,774,320 |
| 1 | 7,192 | 719.2 | 13.9% | +4,520,160 |
| 2 | 3,596 | 359.6 | 27.8% | +1,895,080 |
| 3 | 1,798 | 179.8 | 55.6% | +582,540 |
| 4 | 899 | 89.5 | 111.7% | −76,427 |

- **Era 3 is the last profitable era for the naive miner**
  (179.8 > burn 100). **Era 4 is the crossover: 89.5 < 100** —
  at the target solution rate, each solution costs 100 in burn
  and earns ~90 in reward. Era 4 net is −76,427 (issued
  653,573 vs burned 730,000).
- This is a margin squeeze, NOT a death spiral, for three
  measured reasons:
  1. The miner keeps solving in era 4 (no stall — the sim has
     no profitability gate, and the funded balance never
     binds). A rational miner would instead cut solutions;
     with the pool fixed per epoch, fewer points means a
     higher reward per point, so the equilibrium solution rate
     falls below target until reward/point ≥ burn again.
     The model does not simulate that equilibrium — it bounds
     it: the naive run is the worst case for the miner.
  2. The era-4 loss (−76,427) is small against the balance
     accumulated in eras 0–3 (+16,772,100 net). The funded
     miner ends at 26,695,673 (10,000,000 funded +
     16,695,673 net) — it does not go broke in era 4.
  3. The difficulty does not collapse: it ends at 9 bits,
     near the target rate, because the naive miner keeps
     solving. The difficulty is driven by the solution rate,
     not by the reward — halving does not move it.
- **What this means for the burn rate decision:** a fixed burn
  of 100 is ~7% of the expected reward in era 0 and crosses
  100% in era 4 (~8 years in). If Boss wants the burn to stay
  a small anti-spam fee forever, the burn must fall with the
  pool (e.g. burn as a share of the pool, or a burn halving on
  the same schedule) — that is a NEW decision, not modelled
  here. If the burn stays fixed at 100, the protocol relies on
  the self-balancing above (fewer solutions, higher
  reward/point) from era 4 on, and the target rate of
  10 solutions/epoch will NOT hold in late eras. Either way,
  nothing breaks before era 4 — there are ~8 years of runway
  under the proposed values.

## 5. Supply accounting under halving — PASSES

Every settled epoch in all three halving scenarios reconciles
(`issued + unissued == pool` of the settled epoch; unissued 0
throughout — points exist every epoch). The workspace-wide
`all_scenarios_reconcile_supply` test now checks the recorded
per-epoch pool instead of a hardcoded 1,000,000, so the
halving runs are covered by the same invariant as the
constant-pool runs. Total issued over the 3,650-epoch run is
20,341,673, exactly the sum of the era pools for the settled
epochs (eras 0–3 full + era 4 through epoch 3,646).

## Recommendation (for Boss's approval, not a decision)

1. The halving schedule itself (ADR-069–071) models cleanly:
   issuance halves per era, supply totals 20,996,990, the
   genesis works under the real pool, and the solution rate is
   unaffected by the halving. No reason from this modelling to
   change interval, cap, or initial pool.
2. The one open consequence is the fixed burn: it crosses the
   expected reward in era 4 (~8 years in). Decide, when
   approving the burn rate, whether the burn stays fixed at
   100 (accepting the late-era self-balancing: fewer solutions
   per epoch) or tracks the pool (needs a rule + modelling).
   No urgency — era 4 is 8 years out — but the choice should
   be recorded with the burn-rate approval so it is not
   forgotten.
3. The next modelling step, if Boss wants it, is the
   profitability-gated miner (solve only while expected reward
   ≥ burn) to measure the late-era equilibrium solution rate.
   That is a simulator extension, not a protocol change.

## Files

- `crates/sicash-economics/src/lib.rs` — `halving_interval_epochs`,
  `halving_pool()`, `EpochOutcome.pool`, settlement pays the
  settled epoch's pool.
- `crates/sicash-economics/src/scenarios.rs` —
  `halving_genesis`, `halving_two_eras`,
  `halving_burn_crossover`, plus tests (incl. the era-4
  crossover and the era-1/era-0 issuance ratio).
- Tests: `cargo test -p sicash-economics` (halving tests
  included); full workspace `cargo test`.
