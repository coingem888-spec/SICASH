# B5 proposal for Boss — reward and difficulty economics

**Status: proposal, NOT a decision. No mainnet value is set here.
No issuance exists until B1, B2, B4, and B5 are approved (ADR-031).**

## What is verified

The simulator's dynamics hold (Phase 11 re-run, 15/15
`cargo test -p sicash-economics` pass): supply reconciles every
settled epoch; burn alone earns nothing; difficulty tracks a 10x
power jump and returns near target within ~5 epochs; 1,000 idle
nodes change nothing (Q-10); disputes pay only settled points.
See `evidence.md`. The items below are parameters, not
properties — each needs a mainnet value from Boss.

## Parameter-by-parameter

### 1. Epoch duration

- **Simulation value:** one step = one epoch. No wall-clock or
  block definition exists in the simulator.
- **On-chain reality:** `State::advance_epoch` is a state
  primitive called only in tests. No production code path
  advances epochs; no blocks-per-epoch constant and no
  wall-clock epoch rule exists. (The consensus sim harness uses
  100 blocks/epoch — a test convention, not a protocol rule.)
- **Recommended mainnet value: UNDECIDED, needs Boss — and needs
  a design decision first.** Before a duration can be chosen,
  the trigger must be decided: epochs advance every N blocks
  (deterministic, consensus-simple, duration floats with block
  time) or every T wall-clock seconds (predictable for humans,
  needs a clock rule — cf. Q-12's MTP discipline). Block-based
  is the natural fit for this codebase; time-based is the
  natural fit for human-readable reward schedules.
- **What the choice constrains:** the dispute window, the
  settlement delay, the evidence window, and the unbonding
  delay are all counted in epochs — so epoch duration sets the
  real-world length of all of them at once.

### 2. Reward pool (per epoch)

- **Simulation value:** fixed 1,000,000 units per epoch,
  distributed pro-rata to settled points; undistributed pool is
  recorded as unissued, never minted.
- **Recommended mainnet value: UNDECIDED, needs Boss.** The pool
  cannot be sized until total supply and the emission schedule
  exist, and neither exists yet. What the simulation does fix
  is the **shape**: a fixed pool per epoch (ADR-031 rejected a
  variable pool that grows with points — point volume must not
  print tokens). Recommend keeping the fixed-pool shape and
  deciding the number only after supply is decided.

### 3. Emission adjustment

- **Simulation value:** none — the pool is fixed; emission
  adjusts only through dilution (many points → less per point).
- **Recommended mainnet value: UNDECIDED, needs Boss.** Options:
  (a) constant pool forever (simplest; issuance never ends
  unless a halving/cap is added later by fork); (b) a
  Bitcoin-style halving schedule (predictable scarcity, needs a
  supply cap decision); (c) a decaying pool tied to epochs
  (smooth, needs a decay constant). The simulator supports (a)
  today; (b) and (c) need new simulator scenarios before they
  can be compared. Note the genesis transient: at floor
  difficulty, full power floods ~58,000 puzzle solutions in
  epoch 0 (large-network scenario) — under a fixed pool that
  dilutes early points rather than inflating issuance, but a
  launch must expect it.

### 4. Burn calculation

- **Simulation value:** `burn_per_solution`, default 0;
  scenarios use 100 and 500 units per solution. Burn is
  charged per solution and caps solutions by balance.
- **Recommended mainnet value: UNDECIDED, needs Boss.** Two
  questions, not one: (a) the **rate** — a flat per-solution
  amount, or a rate tied to the reward pool (e.g. burn = x% of
  expected reward per point, so burn scales with issuance
  instead of drifting from it); (b) the **purpose** — burn as
  an anti-spam cost vs. burn as a supply sink are different
  designs with different rates. On-chain, no mining-burn charge
  tied to solving exists yet (the ledgers exist;
  `BurnCategory::Mining` — the charge path does not).

### 5. Minimum work

- **Simulation values:** difficulty floor 8 bits (~256 hashes
  per solution); cap 128 bits; target 10 puzzle solutions per
  epoch; max 4x retarget per epoch (ADR-025/ADR-026).
- **Recommended mainnet value: UNDECIDED, needs Boss — with a
  note.** The floor's job is to rule out zero-cost points, not
  to price them (ADR-026). 8 bits is cheap but not free; a
  higher floor (e.g. 16 bits, ~65k hashes) prices points
  higher and slows the genesis flood. The target rate (10/epoch)
  and the 4x clamp are damping choices that survived the
  simulator's power-jump and contraction scenarios — recommend
  keeping the **shape** (floor + target + 4x clamp) and treating
  the numbers as tunable from simulation evidence, not as
  approved values.

### 6. Concentration limits

- **Simulation value:** none. The collusion scenario quantifies
  the problem — 5 of 50 operators in one self-dealing group
  take the majority of points — and the protocol has no cap.
- **Recommended mainnet value: UNDECIDED, needs Boss.** Options:
  (a) no limit — accept concentration as Bitcoin accepts mining
  concentration (self-solving is legitimate work under
  ADR-021; the protocol cannot tell a requester solving its own
  task from anyone else); (b) a per-operator per-epoch cap
  (blunt, punishes legitimately large operators, needs a cap
  value); (c) diminishing returns per operator (softer, needs a
  curve). Any of (b)/(c) needs a simulator scenario first —
  the current model has no limit to measure against.

### 7. Settlement delay

- **Simulation value:** dispute window 2 epochs (ADR-028);
  rewards for epoch `e` pay at epoch `e + 3`.
- **Recommended mainnet value: UNDECIDED, needs Boss.** The
  window is short because verification is deterministic — a
  dispute can only succeed on a verification that has become
  wrong (spec change, state-machine bug), which is discovered
  fast or not at all. A longer window buys little safety and
  delays every payout (and, per the B2 finding, lengthens the
  bootstrap a first miner needs). Recommend keeping 2 epochs as
  the working value unless Boss wants slower settlement for
  human review.

### Related B5 parameters (same approval)

| Parameter | Simulation value | Mainnet |
|---|---|---|
| Verifier share (ADR-029) | 10% of pool, simulation-only, no on-chain path | Undecided — including whether verifiers are paid at all (the live rule is "node operation is the incentive") |
| Evidence window, unbonding validators (ADR-027) | 2 epochs | Undecided (B5 parameter) |
| Unbonding delay (ADR-009) | 2 epochs, placeholder | Undecided |
| Dispute window (ADR-028) | 2 epochs | Undecided (see §7) |

## What would resolve B5

- Boss decisions on: epoch trigger + duration; total supply;
  pool size; emission schedule shape; burn rate + purpose;
  floor/target numbers; concentration stance; settlement delay.
- Simulator scenarios for any emission schedule or
  concentration limit not yet modelled (halving, decay, caps,
  diminishing returns) before approval.
- A designed (not assumed) mint/payout path — ADR-031 forbids
  real issuance until approval, and no such path exists in the
  codebase today.
