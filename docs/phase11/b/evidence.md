# Phase 11 — Worker B evidence: B2 (item 3) and B5 (item 5)

Worker B — economics verification + Boss proposals B1/B2/B5.
Repo HEAD `2741298` (Phase 10), tree clean, local only. No source,
script, or tracked doc was edited. No testnet was run. The live
bootstrap at 147.5.119.52:9333 was not touched.

## Test run (the only suite this worker ran)

```
cargo test -p sicash-economics
15 passed; 0 failed (lib 7 tests + scenarios 8 tests), 2026-11-28
```

Command run with `PATH="$HOME/.cargo/bin:$PATH"`. Full-workspace
suite not run (coordinator's job).

## Item 3 — B2 first-miner reward/burn

**Status: IMPLEMENTED (in the simulator) / OPEN (mainnet rule).**

What was verified:

- The bootstrap-epoch alternative IS modelled in
  `sicash-economics` (`SimParams.bootstrap_epochs`,
  `scenarios::bootstrap_first_miner`, test
  `bootstrap_epoch_lets_the_first_miner_earn_with_zero_balance`):
  epoch 0 suspends the burn (`burn = 0` while
  `epoch < bootstrap_epochs`), a single operator with balance 0
  and power 10,000 solves in epoch 0 (`total_solutions > 0`,
  `burned == 0`), and from epoch 1 burn is required
  (`burn_per_solution = 100`), so the same broke miner solves
  nothing (`epochs[1].total_solutions == 0`). The first reward
  is paid (`total_issued > 0`). Both the scenario test
  (`bootstrap_first_miner_is_paid`) and the lib test pass.
- The mechanism's shape holds: suspending burn for a bounded
  bootstrap window lets a zero-balance miner earn the first
  reward, and re-imposing burn afterwards blocks a miner who
  holds nothing.

What is honestly still open (do not report B2 as resolved):

1. **The simulated reward never becomes spendable balance.**
   `run_sim` tracks rewards in a separate `rewards` vector;
   simulated rewards never credit an operator's `balance`
   (ADR-031: no mint function exists anywhere). So the model
   proves "the first miner earns the first reward" but not "the
   first miner can pay the burn in epoch 1" — in the model the
   miner is still broke in epoch 1 and stops solving. For the
   rule to work on mainnet, either the bootstrap window must
   last until the first reward settles and becomes spendable
   (settlement is at epoch `e + DISPUTE_WINDOW_EPOCHS + 1`, i.e.
   epoch 4 for epoch-0 points under the sim values — so a
   1-epoch bootstrap is too short by construction), or rewards
   must credit balances before burn is enforced. This gap is in
   the model itself, not just in the mainnet decision.
2. **The other two alternatives are unmodelled.** Alternative
   burn funding and a protocol-defined initial mining transition
   exist only as words in OPEN_QUESTIONS.md B2. Nothing in the
   simulator or the core implements or tests them.
3. **It cannot be exercised end-to-end on the local testnet.**
   There is no on-chain mint, no mining-burn charge tied to
   solving, and no reward payout path (ADR-031). The burn
   ledgers exist in state (`BurnCategory::Mining`, separate by
   construction) but nothing charges mining burn when a puzzle
   is solved. The local testnet genesis pre-funds and bonds a
   fixed 4-validator set (`scripts/local-testnet.sh`) — it does
   not and cannot run a first-miner bootstrap. The simulation
   is the only evidence, and it is evidence about the model's
   shape, not about a running chain.
4. **No mainnet rule is approved.** The no-hidden-founder-
   allocation constraint stands: whatever bootstrap mechanism
   is chosen must be visible in the spec.

## Item 5 — B5 reward and difficulty economics

**Status: IMPLEMENTED (simulation dynamics) / OPEN (all mainnet values).**

What was verified (all 15 economics tests pass):

- **Supply accounting reconciles every settled epoch**
  (`supply_accounting_reconciles_every_settled_epoch`,
  `all_scenarios_reconcile_supply`): distributed + unissued ==
  the epoch pool; `rewards_sum == total_issued` in all 10
  scenarios.
- **Burn alone earns nothing** (`burn_alone_earns_nothing`,
  `high_burn_burner_earns_nothing`): a zero-power operator
  burning 5,000/epoch earns 0 points and 0 rewards.
- **Difficulty does not depend on node count (Q-10)**
  (`idle_nodes_do_not_move_difficulty`): 1,000 idle operators
  added to a 5-operator run produce the identical difficulty
  trajectory and point total. The retarget uses the real
  `sicash-core::difficulty::adjust_target` on the real 256-bit
  target, so the validated dynamics are the protocol's dynamics.
- **Difficulty tracks participation** (`difficulty_tracks_a_tenfold_power_jump`,
  `growth_and_contraction_track_participation`,
  `large_network_stays_near_target_rate`): a 10x power jump
  spikes solutions ~10x and the rate returns near target within
  ~5 epochs with difficulty up ≥2 bits; contraction loosens
  back toward the floor; a 500-operator network stays near the
  10-puzzle/epoch target with difficulty ~20 bits, never pegged
  at the cap; top-1 reward share < 5%.
- **Disputes settle honestly** (`dispute_storm_pays_only_settled_points`):
  a 20% revocation rate reduces payouts; rewards pay only
  settled points; the last epochs never settle (settlement
  delay is real in the model).
- **Concentration is quantified, not solved**
  (`collusion_concentrates_but_copies_earn_nothing`): 5 of 50
  operators in one self-dealing group take the majority of
  points; 3,000 copy attempts earn nothing. No concentration
  limit exists in the model.

What is honestly still open:

1. **No mainnet value is approved for any B5 parameter.**
   Simulation values are fixed in code and ADRs (ADR-025–
   ADR-031) and are not mainnet values. Per ADR-031, no
   issuance exists until B1, B2, B4, and B5 are approved.
2. **Epoch duration is not even defined as a mechanism yet.**
   The simulator treats one epoch as one step. On-chain,
   `State::advance_epoch` is a state primitive that is called
   only in tests — no production code path advances epochs, and
   no blocks-per-epoch constant or wall-clock epoch rule
   exists. Before Boss can approve an epoch duration, the
   trigger (blocks vs. time) must be designed. (The consensus
   sim harness uses 100 blocks/epoch, but that is a test
   convention, not a protocol rule.)
3. **Concentration limits do not exist.** The collusion
   scenario measures the problem (majority capture by 5/50)
   and the protocol has no cap, no diminishing return, and no
   per-operator limit — by design so far (self-solving is
   legitimate work under ADR-021). Whether mainnet accepts
   that is a Boss decision, not a verified property.
4. **Verifier share has no on-chain path** (ADR-029): 10% of
   the pool, simulation-only. The split (pro-rata to power in
   the sim vs. round-robin among bonded validators in
   production) is a B5 parameter.
5. **The genesis transient is real and unpriced**: at floor
   difficulty, full power floods points in the first epochs
   (~58,000 puzzle solutions in epoch 0 of the large-network
   scenario, ADR-025). A fixed pool dilutes early points
   rather than inflating issuance — but a production launch
   must expect it and size the target rate accordingly.
6. **Per-epoch point buckets grow unboundedly** (ADR-030 /
   Q-16(b) follow-up): pruning settled epochs' buckets is a
   consensus change, not local bookkeeping, and is still open.

## Scope notes

- No ADR draft is included: B1/B2/B5 are all undecided, and an
  ADR records a decision. The three proposal docs in this
  directory are decision documents for Boss, not decisions.
- `cargo test --workspace` was not run (coordinator's job).
- No file outside `docs/phase11/b/` was created or modified.
