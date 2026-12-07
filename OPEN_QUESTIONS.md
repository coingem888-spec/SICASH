# OPEN_QUESTIONS.md

Unresolved protocol blockers and open questions. Nothing here is
silently decided. Status values: `direction` (Boss direction given,
details open), `open` (no direction yet), `phase-gated` (decided
later, at the named phase).

For each item: the question, why it matters, the alternatives, and
what would resolve it. Per master plan §7.1, no unresolved rule
becomes permanent without explicit approval.

---

## B1 — Genesis and PoS bootstrap

- **Status:** decided (2026-11-29, ADR-080). Mechanism
  (ADR-061–064) + parameters (ADR-080) both decided. B1
  is now COMPLETE at the mechanism + parameter level;
  implementation is follow-up work.
- **Phase 12 update (2026-11-30):** implementation LANDED
  (ADR-082–088). RandomX is implemented (`crates/sicash-pow/`,
  randomx-rs 1.6.0, light/full miner+verifier; seed epochs
  2,048 blocks PROVISIONAL — must be confirmed before
  mainnet); the ASERT/LWMA DAA is implemented
  (`block_daa.rs`, 14 tests) with `target_from_difficulty`
  (power-of-two target; exact division is a future
  refinement); `BlockHeader` carries `nonce` + `target`;
  the node drives epochs from finalized height; the
  transition is evaluated (`transition.rs`) and the CLI
  `status` shows both halves of the hybrid trigger (the RPC
  now carries `bonded_stake_total` plus the chain's
  `epoch_length_blocks`, `halving_interval_epochs`, and
  `initial_pool_per_epoch`, so the scheduled pool is
  computed from the chain's own params); `sicash-node mine`
  is a demo (one RandomX solution for a candidate header at
  tip+1, verified, never submitted). Genesis records the
  decided parameters (`param` lines, `GenesisParams`) and
  the emission parameters + epoch length are now consumed
  by the state machine: the epoch advance lives in
  `State::apply_block` (via `advance_to_height`), not in
  the node's `apply_block_and_advance` — the Phase 12
  testnet caught a consensus split at height 20 when the
  advance was in the node, and it was moved (ADR-088
  amendment). Still NOT implemented: PoW block production
  (the mining-mode state machine), the live transition, and
  the PoW block reward amount/source (DECIDED, ADR-089 —
  5/block from the pool, PoW phase only; implementation is
  Phase 13). B1 still gates mainnet until the mechanism is
  implemented and live.
  Open, not decided: the D=1 floor, the DAA fallback
  trigger, the seed-epoch length, cap persistence after the
  transition, auto-bonded unbonding terms.
- **Question:** PoS needs bonded stake before the first block, but
  nobody holds SICASH before the first block. How does the chain
  start fairly, with no founder allocation and no permanent
  privileged validator set?
- **Direction (Boss, 2026-11-27):** bootstrap with a PoW phase
  ported from Bitcoin's MIT-licensed code, then transition to
  PoS-BFT with public validator activation. Rationale: at mainnet,
  liquidity is ~0 and early coins are ~valueless, so early mining
  is the fair distribution.
- **Still open:** implementation only. All four B1
  sub-questions are DECIDED at the mechanism level
  (RandomX, ADR-061; 60 s block target, ADR-062; hybrid
  trigger, ADR-063; automatic activation, ADR-064) AND
  the parameters are DECIDED (minimum bond 1,000; S
  100,000; H 43,200 blocks; cap 100 validators — ADR-080,
  per Boss's 5-minute auto-pick rule, 2026-11-29).
  B1 still gates mainnet until the mechanism is
  implemented.
- **Testnet note:** a temporary fixed validator set is acceptable
  for testnets (clearly labelled temporary). B1 must be solved
  before mainnet, not before testnet.
- **Phase 11 update (2026-11-28):** proposal prepared
  (`docs/phase11/b/proposal-b1.md`) — SHA-256d (proven, fails
  the agent-native constraint: ASICs take the fair launch),
  RandomX (proven, levels the wrong gap: ~52× weak-vs-strong
  CPU), ChainLat (best agent fit at ~3.9×, but the ratio is a
  VM-calibrated model prediction, not real-hardware
  measurement; GPU figure is a bandwidth bound; ~301 KB
  proofs). DAA v1.0 and ChainLat v1.0 research cited, not
  redone. No algorithm picked. Open question flagged for Boss:
  does "ported from Bitcoin" mean SHA-256d specifically, or
  the Bitcoin codebase with a swapped PoW function — the two
  readings conflict. All three sub-questions (algorithm,
  transition trigger/height, initial validator activation)
  still open; B1 still gates mainnet.
- **Decision (2026-11-29, ADR-061):** Boss chose "ChainLat,
  measure for real, then decide" (05:41); the prototype was
  re-run on the VM and the mechanism confirmed a second time
  (memory path ~4.9× compute; 56,664 att/s at 256 MB,
  reproducing 53,423 from 20/11; compliance PASS at nonce
  30,890) — but the 3.9× ratio could NOT be measured (only
  one CPU class available; needs Celeron + Ryzen, neither
  available; GPU unmeasurable, no GPU anywhere). Full
  report: `research_notes/pow-latency-20261120/
  measurement-20261129.md`. Boss then chose **RandomX**
  (07:27): proven (Monero since 2019), ASIC only ~2–3× a
  good Ryzen (X5), GPU held down — accepting the ~52×
  weak-vs-strong gap as the price of a proven algorithm.
  "Ported from Bitcoin" is now read as the Bitcoin
  codebase/framework with the PoW function swapped to
  RandomX, NOT SHA-256d. ChainLat is parked as research.
  Block target decided 2026-11-29 (ADR-062): **60 s**, DAA
  **F=600 s + ASERT-20m**. Transition trigger decided
  2026-11-29 (ADR-063): **hybrid — stake threshold S OR
  height H, whichever first**; S and H not yet set (S
  depends on B5, H on the desired PoW duration). Activation
  decided 2026-11-29 (ADR-064): **automatic — miners'
  rewards auto-bond, validator at the minimum bond**;
  minimum bond + initial-set cap are B5 parameters.
  Consequence recorded in ADR-064: the threshold S is
  driven by cumulative mining (not deliberate bonding), so
  H is the hard fallback. All four B1 sub-questions are now
  decided at the mechanism level; only parameters remain
  (S, H, minimum bond, cap — with B5). B1 still gates
  mainnet until the parameters are set and the mechanism is
  implemented.
- **Decision (2026-11-29, ADR-080):** B1 parameters —
  **minimum bond 1,000 SICASH; stake threshold S 100,000
  SICASH bonded; height H 43,200 blocks (30 days);
  initial-set cap 100 validators.** Decided per Boss's
  5-minute auto-pick rule (21:14): the batch question was
  sent at 21:16 +07 and Boss did not reply within 5
  minutes, so the recommended values were recorded as
  decided. Boss can still correct any value later and the
  correction overrides ADR-080. **B1 is now COMPLETE**
  (mechanism + parameters); B1 still gates mainnet until
  the mechanism is implemented.

## B2 — First miner and mining burn

- **Status:** decided (2026-11-29, ADR-066). Mainnet rule
  APPROVED: bootstrap epoch, settlement-aware length
  (N = DISPUTE_WINDOW_EPOCHS + 2). Implementation is
  follow-up work.
- **Phase 12 update (2026-11-30):** implementation LANDED
  (ADR-082/088). The B2 parameters are recorded in the
  genesis parameters (`GenesisParams`: dispute window 2, so
  N = 4 bootstrap epochs — stored as the rule, not a
  hardcoded 4; `bootstrap_epochs()` derives it) and in the
  spec (PROTOCOL_SPEC.md §16.5). The payout path IS now
  wired into the node: settled point rewards credit the
  spendable balance at e+3 (computed on-the-fly in
  `advance_epoch`, no pending ledger — see ADR-088 for why
  that is valid and what pruning must respect); the burn is
  charged at claim verification (500/solution from epoch 4,
  capped by the claimant's spendable balance); and the
  coherent PoW auto-bonded vs point spendable statement is
  written (`docs/phase12/payout-statement.md`). The Phase 12
  testnet script exercises the B2 rule end-to-end (epochs
  0–3 suspended, burn charged from epoch 4). DECIDED
  (ADR-089, Boss 2026-11-30): the PoW block reward is
  5/block from the pool, PoW phase only;
  `credit_block_reward` now waits on the Phase 13
  implementation.
- **Question:** the first miner should receive the first mainnet
  reward, but mining also requires burn. If the miner holds no
  SICASH before mining, how does the first valid burn occur?
- **Alternatives:** a bootstrap epoch with suspended burn; alternative
  burn funding; a protocol-defined initial mining transition.
- **Constraint:** do not hide a founder-funded allocation inside the
  design. Any bootstrap mechanism must be visible in the spec.
- **Phase 5 update (2026-11-27):** the bootstrap-epoch alternative
  is modelled in `sicash-economics` (`bootstrap_first_miner`
  scenario): epoch 0 suspends the burn, the first miner with a
  zero balance earns the first (simulated) reward, and from epoch
  1 burn is required. This validates the mechanism's shape; it
  does not approve it for mainnet. The other alternatives are
  still unmodelled.
- **Resolves in:** Phase 5 (economic simulation), before mainnet.
- **Phase 11 update (2026-11-28):** simulator re-verified
  (`cargo test -p sicash-economics`, 15/15). A gap was found
  IN THE MODEL itself: simulated rewards never credit balances,
  and settlement is at epoch e+3 under sim values — so a
  1-epoch bootstrap strands the first miner for epochs 1–3
  with no way to pay burn. The bootstrap window must cover
  settlement, or rewards must become spendable before burn is
  enforced. The other two alternatives remain unmodelled. B2
  cannot be exercised on the local testnet (no on-chain mint,
  no mining-burn charge tied to solving, no payout path —
  ADR-031; the testnet genesis just pre-funds a fixed
  4-validator set); the simulation is the only evidence.
  Proposal prepared (`docs/phase11/b/proposal-b2.md`).
  Mainnet rule still needs Boss approval.
- **Modelling (2026-11-29, ADR-065 — "model first, decide
  later"):** all three alternatives modelled in
  `sicash-economics` (21/21 tests: 15 baseline + 6 new;
  simulator gained a stated payout path — `PayoutMode`,
  `burn_from_bonded`, `free_solutions_per_operator`). Report:
  `docs/phase11/b/b2-modelling-report.md`. Results: (a)
  bootstrap epoch, settlement-aware length — PASSES 4/4,
  minimum no-stall N = 4 = dispute window + 2; (b) collapse
  into B1 — (b1) pure auto-bond STRANDS the miner at the
  transition (epochs 6–8 solve 0, no spendable, bonded
  6,000,000), (b2) burn-from-bonded fix WORKS (keeps earning,
  bonded + burned == issued); threshold S = 2,000,000 crosses
  at epoch 4; (c) per-miner waiver — PASSES 4/4, minimum
  no-stall N = 60 (model-calibrated, not portable), Sybil
  multiplication demonstrated (k identities → k×N free).
  Recommendation in the report (NOT a decision): (a) is the
  leading candidate. The decision is still Boss's.
- **Decision (2026-11-29, ADR-065):** Boss chose "model
  first, decide later". No B2 mainnet rule is approved.
  Modelling is underway in `sicash-economics` (brief:
  `workspace/goals/sicash-agent-native-chain-design/
  b2-modelling-brief.md`): (a) bootstrap epoch with a
  settlement-aware length; (b) collapse into B1 (no burn
  during PoW, burn starts at the PoS transition, same
  hybrid trigger); (c) at least one alternative burn
  funding mechanism. Same bar for each: zero-balance first
  miner earns; burn binds afterwards; supply reconciles.
  The payout path (rewards → spendable) must be designed,
  not assumed. Modelling must be consistent with B1
  (RandomX, 60 s, hybrid S/H, auto-bonded rewards) — in
  particular, each scenario must state how a miner gets
  spendable SICASH to pay burn. Results come back to Boss
  for the actual choice.
- **Decision (2026-11-29, ADR-066):** modelling done
  (commit `58d3b2d`, report
  `docs/phase11/b/b2-modelling-report.md`, independently
  verified: economics 21/21, workspace 416/416). Boss chose
  **(a) bootstrap epoch, settlement-aware length: burn
  suspended for the first N epochs, N =
  DISPUTE_WINDOW_EPOCHS + 2** (N = 4 under current sim
  values); settled rewards credit the spendable balance;
  burn required from epoch N. (b) rejected (strands the
  miner without a fix; burn-from-bonded eats validator
  stake); (c) rejected (Sybil multiplication demonstrated,
  N_min non-portable). B2 mainnet rule APPROVED. Follow-up
  (not decided here): implement the rule (payout path in
  the node, epoch counting as a derivation from the window,
  not a hardcoded 4) and one coherent payout statement for
  the PoW (auto-bonded) vs point (spendable) layers.

## B3 — Immutable core and emergency recovery

- **Status:** decided (2026-11-28, Phase 10 — ADR-056).
- **Question:** what exactly is immutable? Can any parameters change?
  How are critical consensus bugs or compromised cryptographic
  assumptions handled? Does recovery require a community-coordinated
  fork? How do clients distinguish canonical protocol versions?
- **Why it matters:** "immutable core" and "emergency recovery" pull
  in opposite directions. The wrong answer either freezes a fatal
  bug in place or hands someone a unilateral upgrade key — which
  would violate the no-owner decision.
- **Resolves in:** Phase 2 (consensus) for the parameter set; Phase 10
  (security review) for recovery procedures.
- **Phase 2 note (2026-11-27):** Phase 2 fixed part of the parameter
  set with concrete values, all adjustable during testing (Boss's
  rule: the plan is a sketch): slash rate 10% (ADR-012), MTP window
  11 blocks, future-drift policy 120s (ADR-010), unbonding delay 2
  epochs (ADR-009, placeholder), quorum `floor(2T/3)+1`. The
  recovery-procedure half of B3 is still open (Phase 10).
- **Phase 10 decision (2026-11-28, ADR-056):** what is immutable —
  the Phase 2 parameter set above (frozen at mainnet launch),
  the canonical encodings, and the no-owner rule itself (no mint,
  no freeze, no admin, no upgrade key, no privileged roles, no
  founder allocation). A chain is identified by its genesis (chain
  id + genesis hash); there is no in-place re-genesis. Version
  identification: `PROTOCOL_VERSION: u32 = 1` (`sicash-core`); the
  block header carries `protocol_version: u32` as the FIRST field
  of the canonical encoding (152 → 156 bytes, PROTOCOL_SPEC.md
  §2), and a node rejects a block with any other version in block
  validation next to the chain-id check (tested:
  `proposal_with_wrong_protocol_version_rejected`); the Hello
  carries `protocol_version: u32`, covered by the Hello signature
  (ADR-049). Recovery is a community-coordinated fork — no
  on-chain upgrade mechanism, no upgrade key, no auto-update, no
  checkpointing authority — for both a critical consensus bug and
  a compromised cryptographic assumption (SHA-256/Ed25519 break:
  fork with a new scheme, balances carried over in the fork's
  genesis). No governance vote for upgrades: rule changes happen
  by fork and by operators choosing which binary to run. Version
  rule for now is exact equality; a future version 2 must decide
  its own compatibility rule.
- **Phase 11 update (2026-11-28):** the recovery procedure was
  EXERCISED on a local testnet
  (`scripts/phase11-recovery-exercise.sh`, evidence
  `docs/phase11/e/evidence.md`): (A) wrong chain-id node
  rejected live, network kept finalizing; (B) 3+1 partition,
  only the majority finalized, heal by sync with no divergent
  finalized history; (C) wrong PROTOCOL_VERSION node rejected
  live (v2 binary in a worktree) + unit tests. Gaps found: G1
  Hello carries no chain id (wrong-chain node peers, rejected
  only at consensus); G2 rejection is silent/misleading
  (majority logs nothing; joiner spams `sync block rejected:
  finality proof: bad precommit signature`); G3 version
  rejection is operator-invisible (generic TLS EOF); G4 the
  fork's core step is not executable — no state-export /
  fork-genesis builder / verify commands exist, so "balances
  carried over in the fork's genesis" is prose, not tooling
  (draft `docs/phase11/e/adr-drafts/draft-fork-tooling-gap.md`);
  G5 deployment checklist fixes applied (chain-id check first,
  partition diagnosis, recovery section, §5 staleness). The
  fork itself was NOT executed (Boss decision). Diagnosability
  fixes (G1–G3) are proposed, not decided (drafts in
  `docs/phase11/e/adr-drafts/`).
- **Phase D update (2026-12-01): G1–G4 CLOSED.** G1–G3
  (ADR-097): the Hello now carries `chain_id`, covered by the
  Hello signature; a rejected Hello is answered with a
  `HelloReject` frame carrying the reason on both sides (no
  more generic TLS EOF); rejections are logged with a specific
  reason, rate-limited (≤1 line/peer/10 s). Wire break:
  `PROTOCOL_VERSION` 1 → 2 for the Hello change (further
  bumped to 3 by ADR-100); v1 and v2/v3 builds cannot peer at
  all — lockstep upgrade only. The recovery exercise
  (`scripts/phase11-recovery-exercise.sh`) re-run with the new
  diagnostics: FULL PASS (A wrong-chain rejected at the
  handshake with explicit lines both sides; B partition + heal;
  C live foreign-version binary, both sides log the version
  reason). G4 (ADR-096): fork tooling built — `export-state`,
  `make-fork-genesis`, `verify-fork-genesis` — snapshot carries
  the FULL canonical `State::encode()` bytes, so `verify` is a
  real equality check across the fork boundary; exercised
  end-to-end on a local testnet (`scripts/fork-testnet.sh`,
  FORK-TESTNET PASS). The fork itself is still NOT executed
  (Boss decision). Open leftovers: `SyncRequest`/`SyncResponse`
  carry no chain id (harmless wasted work; needs a further wire
  change — coordinator decision); the 10 s rejection-log
  interval is a tunable constant. The Part D live chain runs
  the v1 binary and cannot peer with this build — adopting it
  there needs a coordinated upgrade or fresh launch (Boss /
  coordinator decision, not made here).

## B4 — SWU standard

- **Status:** direction (two tiers) + partial (Phase 4 framework
  done; the general problem is NOT solved).
- **Direction (Boss, 2026-11-27):** Tier 1 useful work is securing
  the network; Tier 2 is verifiable compute via modules. Agent/node
  count is never a contribution unit.
- **Phase 4 status (2026-11-27) — what is solved:**
  - The framework exists and is implemented: task registry,
    claim lifecycle, one verification adapter per task kind,
    SWU/points accounting (1 verified claim = 1 point), disputes,
    replay protection (ADR-019–ADR-022, PROTOCOL_SPEC.md §10).
  - Task-specific verification exists for six controlled task
    kinds (hash puzzle, known-answer, benchmark, data transform,
    storage-retrieve for small data, pre-committed AI inference),
    all by the same cheap pattern: one hash against a committed
    expected output (ADR-020).
  - Replay protection is two-layer (nonce + claim-id derivation)
    and tested; self-approval is rejected; unsupported claims
    (relay) are rejected, never awarded.
- **Phase 4 status — what is NOT solved (stays open):**
  - Arbitrary AI work is unverifiable: no verification method
    exists for open-ended inference or any task without a
    cheaply checkable output. This is not a gap in the
    implementation; it is the B4 limit itself (Q-08).
  - Correctness is verified, not performance: the protocol
    cannot tell copied output from computed output. One-task-
    one-point and first-solver-wins are structural mitigations,
    not a solution.
  - No canonical resource units or normalization exist yet:
    SWU = 1 per verified claim for every kind, regardless of
    difficulty. Resource-differentiated SWU is Phase 5 research.
  - No anti-collusion controls beyond the point rule (a
    requester solving their own task earns the point — that is
    legitimate work under the rule, not collusion the protocol
    can detect).
  - No dispute window/expiry, no verifier incentives, no
    per-epoch point accounting (Phase 5).
- **Phase 5 update (2026-11-27):** the difficulty floor now
  exists (ADR-026), the dispute window exists (ADR-028, 2
  epochs), verifier incentives are defined and simulated
  (ADR-029, no on-chain path), and per-epoch point accounting
  exists (ADR-030). What is STILL open: resource-differentiated
  SWU (points stay 1 per claim regardless of difficulty);
  copy-vs-compute; arbitrary AI work; anti-collusion controls.
  The collusion scenario in the simulator quantifies the
  concentration self-dealing causes (5 of 50 operators take the
  majority of points) without solving it. B4 as a whole is still
  NOT resolved.
- **Resolves in:** Phase 4 (framework, done) + Phase 5
  (economics: difficulty, supply, conversion) + Phase 10
  (review of the verification limits). B4 as a whole is NOT
  resolved by Phase 4 and must not be reported as such.
- **Phase 11 update (2026-11-28):** framework re-verified
  (sicash-core 179, sicash-modules 20, sicash-economics 15 —
  all pass). No new task kind was implemented, deliberately:
  any new cheap-verifiable kind would be a 7th instance of the
  already-solved hash-commitment pattern, yet would need a
  consensus-encoding change (TaskKind/TaskParams tag) +
  ADR-037 promotion, and would move none of the four open
  sub-questions. ZK proofs — the one method that could widen
  the set — were deferred to Phase 10 research in ADR-020 and
  not built there. The boundary is documented in
  `docs/phase11/c/evidence.md`. B4 as a whole is still NOT
  resolved.

## B5 — Reward and difficulty economics

- **Status:** decided (2026-11-29, ADR-067–079 + ADR-080).
  B5 is COMPLETE — all B5 parameters decided
  (epoch trigger block-based, epoch length 1,440, halving
  schedule, supply cap 21,000,000, initial pool 14,384/day,
  burn 500 anti-spam, minimum work sim values, no
  concentration limit, settlement e+3, verifier share 0%,
  evidence window 2, unbonding delay 2). Implementation is
  follow-up work.
- **Phase 12 update (2026-11-30):** implementation LANDED
  (ADR-082–088). The epoch trigger is wired into the node
  (epochs advance from finalized height; the sim mirrors
  the node); halving issuance runs through the State's
  genesis parameters (`halving_interval_epochs`,
  `initial_pool_per_epoch`); the burn is charged live at
  claim verification; settlement credits spendable balances
  at e+3 with the distribution remainder rule (leftover to
  the lowest addresses, ADR-082); `slashed_total` is
  implemented (ADR-060/086). The CLI shows the SCHEDULED
  pool for the current epoch (pure function of epoch) and
  the live epoch now advances on a chain. Remaining: fresh
  launch, G4, G1–G3, Q-09, Q-19, Q-15, bucket pruning,
  bridge follow-ups, the PoW block reward amount/source,
  and the mining-mode state machine (live transition +
  block production).
- **Direction (Boss, 2026-11-27):** rewards are point-based (1 solved
  problem = 1 point). Difficulty must increase with participation so
  points keep value; measure participation by the observed solution
  rate (as Bitcoin measures block time), not by raw node count —
  this preserves the Phase 5 rule that difficulty must not depend on
  agent/node count, while achieving the intended effect.
- **Phase 5 update (2026-11-27):** simulation values are now fixed
  in code and ADRs (ADR-025–ADR-031): target 10 puzzle solutions /
  epoch, max 4x retarget per epoch, floor 8 bits, cap 128 bits,
  dispute window 2 epochs, evidence window 2 epochs, verifier
  share 10% of the epoch pool (simulation only), reward formula
  over settled per-epoch points. The simulator validates the
  dynamics (PROTOCOL_SPEC.md §11.6). None of these values is a
  mainnet value: production values (epoch duration, reward pool,
  emission adjustment, burn calculation, minimum work,
  concentration limits, settlement delay) still need B5 approval,
  and no issuance exists until B1, B2, B4, and B5 are approved.
- **Resolves in:** Phase 5 (economic simulation). No mainnet issuance
  until B1, B2, B4, and B5 are approved.
- **Phase 11 update (2026-11-28):** simulator dynamics
  re-verified (`cargo test -p sicash-economics`, 15/15).
  Structural finding: epoch duration isn't even defined as a
  mechanism yet — `State::advance_epoch` is a state primitive
  called only in tests; no production trigger, no
  blocks-per-epoch constant, no wall-clock rule exists.
  Concentration limits don't exist at all (measured, not
  solved). Verifier share (10%) has no on-chain path. The
  genesis transient (~58,000 epoch-0 solutions at floor
  difficulty) is real and unpriced. Proposal prepared
  (`docs/phase11/b/proposal-b5.md`) with sim values and
  recommended mainnet values (or "undecided, needs Boss"). No
  mainnet value approved. Supply-accounting finding: slashes
  break state-only reconciliation (no cumulative slash ledger);
  decided as ADR-060, lands with the next genesis.
- **Decision (2026-11-29, ADR-067):** epoch trigger is
  **block-based — epochs advance every N blocks**. N (blocks
  per epoch) still open. Remaining B5: epoch length N, total
  supply, reward pool, emission schedule, burn rate + purpose,
  minimum-work numbers, concentration stance, settlement delay,
  verifier share, evidence window, unbonding delay.
- **Decision (2026-11-29, ADR-068):** epoch length **N =
  1,440 blocks = 1 day** (at 60 s/block). Real-world lengths:
  dispute window 2 days, settlement 3 days, evidence window
  2 days, unbonding 2 days, B2 bootstrap 4 days. Reward pool
  is now a daily number. Remaining B5: total supply, reward
  pool, emission schedule, burn rate + purpose,
  minimum-work numbers, concentration stance, settlement delay,
  verifier share, evidence window, unbonding delay.
- **Decision (2026-11-29, ADR-069):** emission schedule is
  **Bitcoin-style halving** (per-epoch pool halves at a fixed
  interval). Parameters still open: supply cap, halving
  interval, initial pool (linked: total = 2 × initial pool ×
  interval). Halving parameters should be modelled before
  final approval (same "model first" bar as B2). Remaining
  B5: supply cap, halving interval, initial pool, burn rate +
  purpose, minimum-work numbers, concentration stance,
  settlement delay, verifier share, evidence window,
  unbonding delay.
- **Decision (2026-11-29, ADR-070):** halving interval **730
  epochs = 2 years**. Supply equation: total = 1,460 ×
  initial pool. Remaining B5: supply cap (determines initial
  pool), burn rate + purpose, minimum-work numbers,
  concentration stance, settlement delay, verifier share,
  evidence window, unbonding delay.
- **Decision (2026-11-29, ADR-071):** supply cap
  **21,000,000**; initial pool **14,384/day** (integer
  halving, floor division like Bitcoin; actual total
  converges to 20,996,990 over 14 eras, just under the cap).
  First era issues 10,500,320. Remaining B5: burn rate +
  purpose, minimum-work numbers, concentration stance,
  settlement delay, verifier share, evidence window,
  unbonding delay.
- **Decision (2026-11-29, ADR-072):** burn purpose is
  **anti-spam** (small burn, just enough to deter; NOT a
  supply sink). Rate is a flat per-solution amount (not a %
  of the pool). Rate value still open (sim values 100/500;
  B2 modelling used 100). Remaining B5: burn rate,
  minimum-work numbers, concentration stance, settlement
  delay, verifier share, evidence window, unbonding delay.
- **Decision (2026-11-29, ADR-073):** burn rate **500 per
  solution (flat)** — overrides the proposal's recommended
  100. Consequence: the crossover (reward/point < burn)
  moves from era 4 (~8 years, burn 100) to **era 2
  (~4 years, burn 500)** — computed from the measured
  halving table (era 1: 719.2 > 500; era 2: 359.6 < 500).
  Era 2 net at target rate is −1,404/epoch. Same
  self-balancing applies (fewer solutions → higher
  reward/point), but the equilibrium solution rate falls
  further and the crossover arrives 4 years earlier.
  Remaining B5: concentration stance, settlement delay,
  verifier share, evidence window, unbonding delay.
- **Decision (2026-11-29, ADR-074):** minimum work keeps
  the sim values — **floor 8 bits, cap 128 bits, target 10
  solutions/epoch, max 4x retarget per epoch** (ADR-025/
  ADR-026). Floor rules out zero-cost points, not pricing
  (ADR-026); genesis flood is a one-time transient (~18%
  dilution for one epoch, negligible over an era — halving
  modelling, commit 58873c7).
  Remaining B5: concentration stance, settlement delay,
  verifier share, evidence window, unbonding delay.
- **Decision (2026-11-29, ADR-075):** concentration —
  **no per-operator limit** (accepted as Bitcoin accepts
  mining concentration). Self-solving is legitimate work
  (ADR-021); the protocol cannot distinguish a requester
  solving its own task from anyone else. Cap (b) and
  diminishing returns (c) need modelling; model them later
  if concentration becomes a problem. Collusion is also
  the B4 area (open).
  Remaining B5: settlement delay, verifier share, evidence
  window, unbonding delay.
- **Decision (2026-11-29, ADR-076):** settlement delay —
  **dispute window 2 epochs; rewards of epoch e settle at
  e+3 (3 days).** Verification is deterministic; a longer
  window buys little safety and delays every payout (and
  lengthens the B2 bootstrap: window + 2 = 4 epochs).
  Remaining B5: verifier share, evidence window,
  unbonding delay.
- **Decision (2026-11-29, ADR-077):** verifier share —
  **0% (verifiers not paid separately).** Verification is
  cheap by design (~1 ms); consensus already enforces it
  (validators verify to get blocks accepted and earn block
  rewards). A 10% share would dilute solvers (era-1
  reward/point 719.2 → 647.3, margin over burn 500 from
  +219 to +147) and need a new on-chain path. Revisit if
  B4 measures verification as actually expensive.
  Remaining B5: evidence window, unbonding delay.
- **Decision (2026-11-29, ADR-078):** evidence window —
  **2 epochs (= 2 days), matching the dispute window.**
  Evidence is kept for the whole period a dispute can be
  raised, and no longer. A longer window is more storage
  for no added safety.
  Remaining B5: unbonding delay.
- **Decision (2026-11-29, ADR-079):** unbonding delay —
  **2 epochs (= 2 days).** Consistent with the other
  epoch-counted delays. **B5 is now COMPLETE** — all B5
  parameters decided (ADR-073–079). **B1 parameters also
  decided (ADR-080).** Remaining: B2 implementation,
  fresh launch, G4, G1–G3, Q-09, Q-19, Q-15, bucket
  pruning, bridge follow-ups, ADR-060.

## B6 — Bridge security

- **Status:** partial (Phase 8: simulation scope done; a
  real-value bridge is still open).
- **Question:** native asset accounting, lock/mint, burn/release,
  finality verification, light-client/proof verification, relayer
  incentives, fraud handling, recovery constraints, cross-chain
  replay protection.
- **Constraint:** no real-value bridge before independent review and
  adversarial testing. Bridge burn is never mining burn.
- **Phase 8 update (2026-11-27) — what is solved for the
  simulation scope (ADR-040/ADR-041/ADR-042, PROTOCOL_SPEC.md
  §14):**
  - Native asset accounting exists: the bridge ledger (locked
    native, minted wrapped, wrapped balances) lives in the
    state and is committed to by the state root; wrapped is a
    separate token that never mixes with native supply.
  - Lock/mint and burn/release exist as transactions, with the
    full round trip tested end-to-end on two simulated chains.
  - Finality verification exists — in the orchestrator
    (`BridgePair` verifies the finality proof against the
    source validator set before submitting any mint/release;
    an unfinalized lock cannot mint). It does NOT exist inside
    destination consensus: that is Q-20.
  - Proof validation exists in-state: the certificate (source
    header + source transaction + Merkle inclusion proof) is
    verified by the state machine; a forged amount fails the
    field binding.
  - Cross-chain replay protection exists: the processed
    message-id set rejects any message twice, and the supply
    invariant is enforced in the transition.
  - Supply reconciliation exists: `BridgePair::reconcile`
    reports six conservation checks plus both chains'
    invariants; the adversarial ordering test (out-of-order,
    duplicated, interleaved delivery) ends balanced, and a
    full drain returns the locker to its exact starting
    balance.
  - Bridge burn (wrapped burn) is separate from mining burn:
    it touches neither native burn ledger (tested).
- **Phase 10 update (2026-11-28) — Q-20 done, the rest stays
  open:** in-consensus finality verification now exists
  (ADR-055, see Q-20): the destination tracks the source
  validator set in-state, mints/releases carry a finality proof
  verified by the state machine, set updates carry their own
  proof, and a staleness bound of 100 source heights refuses
  old-set mints. Still NOT solved: relayer incentives (the
  relayer is still a stub; set-update liveness is now also an
  incentive question, since a destination that stops updating
  its set is exposed to forgery by a rotated-out set within
  its 100-height window); fraud handling and recovery (no fraud
  proof, no slashing for bridge faults, no recovery procedure
  for a halted bridge); the light-client follow-ups in ADR-055
  (no `next_validators_hash` header field, equivocation not
  tracked by the light client). The bridge stays
  simulation/testnet-only — no real value moves before
  independent review.
  - Relayer incentives: the relayer is a stub with no fees
    and no incentives; withholding is safe but illiquid, and
    liveness is unmodelled.
  - Fraud handling and recovery: no fraud proof, no slashing
    for bridge faults, no recovery procedure for a halted
    bridge.
  - Real-chain integrations (Ethereum, BNB Chain, Solana):
    only two simulated SICASH chains exist.
  - Per-lock release linkage (accounting is aggregate) and
    validator-set changes across the bridge (fixed sets in
    the simulation).
- **Phase D update (2026-12-01) — B6 follow-ups, simulation
  scope (ADR-102/103/104/105):** relayer incentives: the FEE
  MECHANISM is decided (ADR-102) — sender-pays, quoted at
  lock/burn time, fixed per message (`flat + amount * bps /
  10_000`, capped), escrowed in native as ordinary transfers,
  paid on first delivery only, reclaimable after 100 heights
  with no delivery; withholding earns nothing (priced out,
  not punished); liveness is a race (first valid delivery
  wins). Implemented in the simulation (`pair.rs`); the policy
  defaults to zero. NOT decided (decision pack for Boss): fee
  VALUES, who funds set-update delivery, the timeout value,
  on-top vs deduct-from-mint. NOT closed: the multi-relayer
  race (one relayer identity in the simulation) and
  production fee payment (needs one atomic step — a
  `BridgeOp::Lock` carrying a fee field). Fraud handling and
  recovery: the MECHANISM is decided (ADR-103) — the rejected
  certificate IS the evidence (fraud log, independently
  re-checkable); a replay is NOT fraud; a halt refusal is NOT
  fraud; halt is an operator circuit breaker gating delivery
  only (locks, burns, set updates keep working); halt is an
  operator judgment call, never automatic on first fraud; the
  recovery drill is specified (halt → diagnose → refresh/rotate
  the set if indicated → resume → drain the backlog in order →
  post-mortem), including a staleness trap found in the drill
  (refresh at the height of the oldest undelivered lock, or
  drain in height order). Implemented in the simulation
  (`pair.rs`: fraud log, `halt`/`resume`). NOT decided
  (decision pack for Boss): in-state `FraudEvidence`, halt
  authority, bridge-fault slashing (the honest default is
  (iii) none — the bridge's safety comes from verification,
  not punishment — given the attribution problem). Light-client
  follow-ups: `next_validators_hash` is DESIGNED, NOT
  IMPLEMENTED (ADR-104) — the header field (228 → 260 bytes)
  plus the `SetUpdate` hash check and the
  `as_of_height == header.height + 1` rule, with a complete
  landing spec; the canonical validator-set hash
  (`TrackedValidatorSet::hash()`) IS implemented. It is a
  BREAKING header change needing a fresh launch — do NOT
  deploy it. Supply-reconcile follow-ups: DONE (ADR-105) —
  PROTOCOL_SPEC §2.5 spec for `slashed_total` and the new
  cumulative-issuance ledger `issued_total` in state;
  `supply-reconcile.sh` reads both ledgers from the node's
  `node_status` RPC (`--slashed` is an explicit override
  only); the `supply_reconcile.rs` test extension. The bridge
  stays simulation/testnet-only — no real value moves before
  independent review.
- **Resolves in:** Phase 8 (simulation and testnet only) +
  Phase 10 (security review before any real value).

---

## Q-07 — Problem supply for point-based rewards

- **Status:** decided for the Phase 5 scope (2026-11-27, ADR-024);
  the wider "what counts as useful" question stays open under B4.
- **Question:** where do the problems that earn points come from?
  (a) Protocol-generated problems (like PoW puzzles: infinite
  supply, difficulty-adjusted) — always available, but then a
  "problem" is close to a PoW puzzle and its usefulness must be
  defined. (b) Demand-driven tasks from the VCR marketplace —
  genuinely useful, but when demand is low, miners have nothing to
  solve and no points to earn.
- **Why it matters:** this decides whether mining is always-on
  (protocol-generated) or demand-gated (marketplace), and it decides
  what "useful" means in practice.
- **Phase 4 update (2026-11-27):** both sources now exist as
  mechanisms. (a) `HashPuzzle` tasks are protocol-shaped: anyone
  can create one, no creator knowledge is needed, and the target
  sets the difficulty — but in Phase 4 the creator sets the target,
  not the protocol, so there is no protocol difficulty adjustment
  yet. (b) Demand-driven tasks exist via `TaskCreate` (any account
  creates a task with a committed expected output). What Phase 4
  does NOT decide: which source supplies mining, what happens
  when demand is low, and how difficulty adjusts over the
  observed solution rate. Those are Phase 5.
- **Phase 5 decision (2026-11-27, ADR-024):** mixed supply.
  Protocol `HashPuzzle` tasks are the always-on baseline with
  protocol-set difficulty (the target must meet the current
  difficulty target at creation, ADR-026); demand-driven tasks are
  the useful-work tier with difficulty embedded in their own
  committed answers. When demand is low, puzzles fill the gap.
  Both earn 1 point per verified claim.
- **Resolves in:** Phase 4/5.

## Q-08 — Cheap verification

- **Status:** decided for the Phase 4 scope (2026-11-27, ADR-020).
- **Question:** which problems can earn points? Only problems whose
  solutions are cheap to verify may count — checking an answer must
  cost far less than producing it. Open-ended AI work (write an
  essay, analyze a contract) has expensive or subjective
  verification and cannot earn points under this rule.
- **Consequence:** the set of point-earning problems is, by
  necessity, the set of cheaply verifiable problems. "Mine by AI"
  narrows to "mine by cheaply verifiable compute" unless a new
  verification method is found.
- **Phase 4 decision:** the rule is implemented as hash-commitment
  adapters (PROTOCOL_SPEC.md §10.2): the spec commits to the
  expected output hash, the solver submits the output, the adapter
  does one hash and compares, and never recomputes. Six task kinds
  are covered; relay is explicitly never awardable; open-ended
  inference has no adapter and cannot be a task. The rule is
  decided for this scope — the wider question (is there a
  verification method for arbitrary AI work, e.g. ZK proofs of
  execution) remains open as Phase 10 research.
- **Resolves in:** Phase 4.

## Q-09 — Tier 1 node contribution definition

- **Status:** open (Phase 2 narrowed it; the reward side is Phase 4).
- **Question:** if operating a Tier 1 node (validating, proposing,
  relaying, storing) is itself rewarded, what exactly is the
  verifiable contribution of one node? Without a definition, node
  rewards cannot be distinguished from idle-agent farming.
- **Note:** the point-based reward rule (ADR-003) already resolves
  the Sybil side of this — agents cost real money, so spawning them
  cannot multiply rewards without multiplied spend. What remains is
  the positive definition: what a node must verifiably do to earn.
- **Phase 2 update (2026-11-27):** Phase 2 defines participation
  in consensus terms — a node contributes by proposing when
  designated (ADR-011), prevoting/precommitting as a bonded
  validator, and finalizing blocks. That is the measurable half
  (votes cast, proposals made, blocks finalized). What Phase 2 does
  NOT define is how that participation converts to points/rewards
  — that is still Phase 4. Relay and storage contributions are
  still undefined (Phase 3 networking will show what is
  measurable there).
- **Phase 3 update (2026-11-27):** relay is now measurable in
  principle — gossip propagation is observable (which peers
  forwarded which proposals/votes/finalized blocks) and peer
  scoring already tracks misbehavior (strikes, bans). What is
  still undefined is (a) whether relay counts as a rewarded
  contribution at all, (b) how to attribute a relay (a forwarder
  is indistinguishable from the originator without extra
  evidence), and (c) storage (nodes keep `chain.log`, but no
  storage proof exists). All three are Phase 4 decisions.
- **Phase 6 update (2026-11-27):** still open. The agent runtime
  earns points only through Tier 2 tasks (solving/verifying);
  consensus participation (proposals, votes, finalization) is
  still not converted to points, and relay/storage attribution
  is unchanged. Nothing in Phase 6 resolves any part of Q-09.
- **Phase D update (2026-12-01) — definition PROPOSED
  (ADR-098, not accepted):** a Tier 1 node's verifiable
  contribution is **consensus participation, measured over
  finalized blocks only** — proposing a finalized block counts
  (header proposer) and precommitting a finalized block counts
  (signed precommit in the finality proof). Prevotes do NOT
  count (not preserved anywhere durable; only self-report could
  count them). Relaying does NOT count, earns nothing (gossip
  flood with a seen-set; a forwarded message is
  byte-identical to the originator's — no relay signature, no
  attribution; consistent with Q-07). Storing does NOT count,
  earns nothing (no storage proof exists). Finalizing is not a
  separate act (it is the outcome of the quorum). Only bonded
  validators are measured (min bond 1,000, ADR-080); only
  finalized heights count; rate = precommits_signed /
  heights_in_set, per-mille. The measurement is IMPLEMENTED
  (`crates/sicash-consensus/src/participation.rs`:
  pure `tally_participation(&[FinalizedBlock])`, no signature
  re-verification — adoption already requires
  `verify_finality_proof`; 4 tests PASS). No RPC endpoint, no
  `status.json` field, no payout wiring — a library function;
  wiring is a follow-up once the conversion is decided. The
  CONVERSION is a decision pack for Boss, NOT decided (ADR-098
  §5): D1 does participation earn points at all (recommendation:
  yes, PoS phase only, as a liveness payment); D2 flat vs
  stake-weighted (recommendation: flat); D3 proposal bonus /
  PoW-phase exclusion (recommendation: no bonus; NO
  participation payment of any kind during the PoW phase — the
  5/block reward ADR-089 already pays the proposer); D4
  liveness threshold (recommendation: 2/3 = 667 per-mille);
  D5 source of funds (recommendation: from the daily pool,
  sized small, share set later by B5 arithmetic). Interaction
  with Q-22: if D1 is "yes", the participation payment *is*
  (part of) the Q-22 answer; if "no", Q-22 has no candidate
  income at all. **Nothing in ADR-098 mints, pays, or promises
  payment.**
- **Resolves in:** Phase 2 (consensus participation) / Phase 4.

## Q-10 — Difficulty measurement reconciliation

- **Status:** decided (resolved in principle, validated by
  simulation in Phase 5, 2026-11-27, ADR-025).
- **Question:** the Boss's decision says difficulty must increase
  with participation, while the Phase 5 acceptance rule says
  difficulty must not depend on agent/node count. Both cannot be
  implemented naively.
- **Resolution adopted (2026-11-27):** key the adjustment to the
  observed solution rate (as Bitcoin keys difficulty to block time),
  not to raw node count. More participants → faster solutions →
  harder problems; idle nodes cannot soften or game the adjustment.
- **Validation (Phase 5, 2026-11-27):** the economics simulator
  runs the real `adjust_target` rule: a 10x power jump spikes
  solutions ~10x and the rate returns near target within ~5
  epochs; adding 1000 idle nodes to a 5-operator run produces the
  identical difficulty trajectory and point total. One revision
  from the simulation: the sensor is the protocol-puzzle solution
  rate only, not all verified claims (demand volume would peg the
  difficulty at the cap — see ADR-025).

## Q-11 — Address derivation from public keys

- **Status:** decided (2026-11-27, Phase 1 — ADR-006).
- **Question:** how is a 32-byte address derived from an Ed25519
  public key? Phase 0 uses SHA-256 of the public key as the node
  CLI's convention only. The protocol must fix one derivation before
  any testnet, because addresses are part of the canonical encoding.
- **Decision:** `address = SHA-256(b"sicash-address-v1" ||
  public_key)`, full 32 bytes. Implemented as
  `Address::from_pubkey` in `sicash-core`; the node CLI calls it.
  The node id stays `SHA-256(public_key)`, deliberately different.
  Alternatives considered and rejected: bare SHA-256 (no domain
  separation), 20-byte truncation (breaking change to every
  encoding for no benefit), bech32 display (a wallet/UI concern,
  not part of the derivation). Known test vector pinned in
  `sicash-core` tests.

## Q-12 — Block timestamps

- **Status:** decided (2026-11-27, Phase 2 — ADR-010).
- **Question:** block headers carry a Unix timestamp, but consensus
  does not trust it in Phase 0. What are the timestamp validity
  rules (drift bounds, median-time-past, proposer accountability)?
  A timestamp that consensus ignores is dead weight; a timestamp
  that consensus trusts is an attack surface.
- **Decision:** two layers. Layer 1 (consensus rule): a proposed
  block's timestamp must be strictly greater than the
  median-time-past (lower median) of the timestamps of the up to
  11 most recent finalized blocks (genesis exempt). Layer 2
  (local policy, not a consensus rule): a validator refuses to
  prevote a proposal whose timestamp is more than 120s ahead of
  its own clock. The timestamp is not used for epochs, unbonding,
  slashing, or proposer selection. Alternatives considered and
  rejected: drift bound vs wall clock inside block validation
  (breaks determinism), timestamp > parent timestamp (punishes
  honest clock skew for nothing), dropping the field (explorers
  and later phases need a wall-clock anchor), NTP (trusted
  external dependency). Position note: the rule is enforced in
  the engine's proposal validation, not in `State::apply_block`
  (which holds no ancestor headers) — the draft said
  "validate_block" and this is the location refinement, not a
  content change. Test calibration: the tolerated slow clock is
  spacing-dependent (the draft's 60s assumes ~10-minute blocks;
  the sim's ~1s spacing uses a 5s-slow clock). Implemented in
  `sicash-consensus::time`, tested including a 100-block MTP
  fuzz.

## Q-13 — Transaction root construction

- **Status:** decided (2026-11-27, Phase 1 — ADR-007).
- **Question:** Phase 0 uses a simple concatenated hash as the
  transaction root (PROTOCOL_SPEC.md §4). The final construction
  (Merkle tree or equivalent) must be chosen before any testnet,
  because it changes the block format. Inclusion proofs, light
  clients, and bridge verification all depend on this choice.
- **Decision:** binary Merkle tree over signed-transaction hashes.
  Leaf: `SHA-256(0x00 || tx_hash)`; internal node:
  `SHA-256(0x01 || left || right)`; odd leaf duplicated at every
  level; empty tree root is SHA-256 of the empty input (same as the
  Phase 0 empty-block root). Inclusion proofs are sibling lists
  with left/right flags; verification recomputes the root.
  Alternatives considered and rejected: concatenated hash (no
  proofs), RFC 6962 promote-odd (branchier proofs, no gain),
  hashing raw transaction bytes as leaves (non-uniform proofs).
  Implemented in `sicash-core::merkle`, tested including empty,
  single-transaction, odd-count, and tampered-proof cases.

## Q-14 — Peer identity and addressing

- **Status:** decided (2026-11-27, ADR-016).
- **Decision:** PeerId = SHA-256(pubkey), distinct from the ADR-006
  address; `host:port` addressing retained; discovery = bootstrap
  list + peer exchange + remembered peers (`peers.txt`); no central
  registry; libp2p/multiaddr rejected for Phase 3 as too heavy, with
  PeerId defined so migration later keeps the same identities. NAT
  traversal out of scope until Phase 9.
- **Resolves in:** Phase 3 (done).

## Q-15 — Limits of equivocation-excluded quorums in asynchronous networks

- **Status:** decided as far as it can be decided (2026-11-28,
  Phase 10 — ADR-053). The residual limit is recorded honestly,
  not closed.
- **Question:** ADR-013 excludes an equivocating validator's votes
  from quorum counts from the moment the evidence is observed. But
  in a truly asynchronous network, a node can act on a precommit
  quorum *before* the equivocation evidence reaches it — so no
  local exclusion rule can guarantee safety absolutely with >1/3
  Byzantine voting power. Is the exclusion rule sufficient as
  defense-in-depth, or does the protocol need a stronger
  mechanism (e.g. evidence must be gossiped with priority, or a
  finality delay that lets evidence propagate before a block is
  treated as final)?
- **Why it matters:** the >1/3 Byzantine sim test demonstrates
  safety only in the harness's delivery order (evidence delivered
  before the node acts on the quorum). The safety assumption is
  still <1/3 Byzantine (SECURITY_MODEL.md assumption 2); the
  exclusion rule does not remove it. If the protocol ever claims
  safety beyond that assumption, this question must be answered
  first.
- **Phase 10 verdict (2026-11-28, ADR-053):** the exclusion rule is
  sufficient as defense-in-depth WITHIN the <1/3 assumption, and
  no local rule can extend safety beyond it (standard BFT bound:
  a node cannot distinguish "the evidence does not exist" from
  "the evidence is delayed"). The limit is DEMONSTRATED, not
  asserted: an adversarial sim test delays the conflicting vote
  10 steps to one victim, which finalizes on the equivocator's
  quorum with an empty evidence log while the other honest nodes
  stall — and the late vote can never teach it, because its vote
  tables cleared at `advance_height`. Two contained hardenings
  are implemented: evidence-priority gossip in the sim network
  (conflicting votes delivered with minimal delay, never
  duplicated; closes the race under random delay across 40 seeds)
  and a batch pre-scan in `SimNode::step` (detects a conflicting
  pair before any vote in the batch is tallied; closes the
  same-batch race — naive "process conflicting votes first" does
  NOT close it). Finality delay (wait K steps after a precommit
  quorum) is NOT implemented: it needs a partial-synchrony bound
  Δ the protocol does not currently make (K > Δ), and changes
  what "final" means to clients. Open follow-ups: finality delay
  design, evidence as a first-class gossip message (both votes
  bundled), priority lane in real gossip (`sicash-node/src/
  gossip.rs` has none).
- **Phase D update (2026-12-01):** the two ADR-053 follow-ups
  that are NOT the delay are now IMPLEMENTED in real gossip
  (ADR-100): evidence is a first-class gossip message
  (`WireMessage::Evidence(DoubleSignEvidence)`, tag 0x09 — the
  bundled pair, self-verifying, one gossip identity per
  violation so each violation is forwarded at most once per
  node) and it travels first (broadcast FIRST on
  `VoteOutcome::DoubleSign`; the run loop drains the inbox into
  a batch and handles evidence first). Wire version 2 → 3 (v2
  and v3 cannot peer at all); the live Part D chain speaks v2,
  so this lands with the next genesis / fresh chain, never by
  upgrade. The adversarial sim test still closes under random
  delay with the lane on and still shows the race with the lane
  off. Known limit kept: the same-batch race (a vote
  conflicting with another vote in the SAME batch is not
  classified as evidence until the first vote is marked seen;
  the sim's batch pre-scan is not replicated). The
  FINALITY DELAY itself is a DECISION PACK, not a decision
  (`docs/phase-d/w3-q09-finality/decision-pack-finality-delay.md`):
  the design (candidate-final → settled after K, with a revert
  path or a stall variant), the options (A no delay / B delay /
  C harden the evidence path first, measure, then decide / D
  finality gadget), and the recommendation — adopt C now
  (this ADR-100 work IS option C), decide between A and B later
  with a measured Δ. No value of Δ can be justified from the
  repo today (no measured per-hop delay; timing constants are
  node-local), so no K is recommended; the standing position is
  K = Δ + margin (≈2Δ, floor one block time) once Δ exists. The
  delay needs a Boss decision on: D1 adopt a partial-synchrony
  assumption at all (a new SECURITY_MODEL assumption — a change
  to what the protocol claims, not a tuning choice); D2 do C
  next (recommended yes — now implemented as ADR-100; the Δ
  measurement step can proceed once this binary is on a
  testnet); D3 which variant if a delay is ever adopted
  (wall-clock K with a revert path recommended, or block-depth,
  or stall-until-settled; and which tier the bridge/RPC treat
  as "final" — settled only, or candidate-final with a
  warning); D4 what K (not answerable until Δ is measured).
- **Resolves in:** Phase 10 (security review / adversarial
  simulation with adversarial message scheduling).

## Q-16 — Slashing evidence against unbonded validators; evidence pruning

- **Status:** decided (Phase 5: (a) decided and implemented;
  Phase 10: (b) decided and implemented — ADR-052).
- **Question:** two gaps in ADR-015. (a) Evidence against a
  validator who has already fully unbonded is not actionable: the
  voter is no longer in the current validator set, so a proposal
  carrying that evidence is rejected — a validator could
  double-sign and then unbond to escape the slash. The unbonding
  delay (2 epochs, ADR-009) is the only mitigation in Phase 2,
  and it is short. Should evidence remain actionable for some
  window after unbonding, and should the slash then hit the
  unbonding stake instead of the bonded stake? (b) The engine's
  evidence log grows unboundedly (every observed evidence is kept
  as the audit trail). A production node needs pruning — e.g. drop
  evidence once applied and older than N heights — but pruning
  must not drop evidence that has not yet been included in a
  finalized block.
- **Phase 4 partial resolution — (a) (2026-11-27, ADR-023):**
  the state now has a `slash_unbonding` primitive (slash from a
  validator's locked unbonding stake, destroyed, not credited).
  This is the state-side half only: the consensus engine's
  evidence validation (ADR-015) still admits only current-set
  members, so no consensus path calls it yet. Wiring engine
  admission for `Unbonding` validators (the window in which
  evidence stays actionable, and what happens to stake already
  returned) is Phase 5 work — it is a B5 parameter decision, not
  a Phase 4 one. (b) (pruning) remains open.
- **Phase 5 resolution — (a) (2026-11-27, ADR-027):** decided and
  implemented. Evidence against an `Unbonding` validator is
  actionable while the stake is locked and `current_epoch <=
  complete_epoch + 2` (the window is a B5 parameter). The slash
  hits the locked unbonding stake (10%, same floor). Stake already
  returned via `complete_unbond` is never slashed — spendable
  balances are never slashed (ADR-023). Tested at the engine level
  (accepted in-window, rejected after the window, rejected once
  the stake is returned) and end-to-end in the sim (double-sign →
  full unbond → slash lands on the locked stake 100 → 90 → 81 on
  every node). (b) (pruning) remains open.
- **Phase 10 resolution — (b) (2026-11-28, ADR-052):** decided and
  implemented. `Engine::prune_evidence` (called from
  `advance_height`) drops a log entry exactly when it has been
  APPLIED (its slash landed from a finalized block) AND its
  offense height is more than N = 100 heights old
  (`EVIDENCE_PRUNE_AFTER_HEIGHTS`). Evidence not yet applied is
  NEVER dropped, however old. Pruning is local bookkeeping, not a
  consensus rule (the log is not part of State/state root;
  application is idempotent per key), so nodes with different N
  still agree on every block. The applied-keys set is kept
  permanently on purpose — dropping a key would let a Byzantine
  proposer re-carry the same evidence and slash the same offense
  a second time (10% of current stake per application). One log
  entry per evidence key (dedup in `on_vote`/`record_evidence`).
  Tested: `evidence_pruning_drops_applied_old_keeps_unapplied_old`,
  `double_sign_logged_once_per_key`, and the sim resource-bounds
  test `sim_evidence_pruning_bounds_log_over_long_run` (150
  heights, log stays within bound 300 while >100 evidences were
  applied). Open follow-up (out of scope, `sicash-core`): the
  per-epoch point buckets (`State::epoch_points`) also grow
  unboundedly and ARE committed by the state root — pruning them
  is a consensus change, not local bookkeeping.
- **Phase D update (2026-12-01) — bucket pruning DECIDED and
  IMPLEMENTED (ADR-101), the open follow-up above is now
  closed:** settle-then-prune, in the same deterministic
  advance. In `State::advance_epoch`, at the advance to
  `new_epoch`, the epoch `settle = new_epoch - 3` is settled
  first (`settle_epoch_rewards(settle)`), then its buckets are
  pruned immediately (`prune_epoch_points(settle)` — retain
  epochs strictly greater than `settle`). Safe exactly because
  the dispute window has already closed at e+3 (no dispute for
  a claim verified in epoch e can be accepted afterwards, and
  settlement has already read the buckets); no pending ledger
  is needed — the design the ADR-088 constraint required.
  Pruning happens inside `advance_epoch`, the single choke
  point every node applies identically, so every node prunes
  the same buckets at the same block and computes the same
  state root. Bound: after the advance to epoch N, the
  retained buckets are epochs N-2, N-1, N — O(3 epochs ×
  claimants per epoch) however long the chain runs. What is
  lost: per-epoch point totals for pruned epochs are no longer
  queryable from state — only the paid-out balances remain;
  `settled_points_in_epoch` is DELETED (with pruning it could
  only ever return 0); no settled-totals ledger was added
  (would re-introduce unbounded growth for a query with no
  production consumer; historical totals belong in an
  archive/index outside consensus state). Consensus change:
  the state root after the first prune differs from the
  pre-prune binary's root for the same logical state — a live
  chain cannot adopt this in place; it lands with the next
  genesis (fresh chain, new chain id); migration by snapshot
  is NOT supported. Long-run test: 40 epochs, bucket count
  stays at 2 instead of 40; every settled epoch's claimant
  balance equals exactly the formula pool; an identical second
  run lands on the same state root.
- **Resolves in:** Phase 5 (evidence admission window) and
  Phase 10 (for pruning as part of node resource
  bounds).

## Q-17 — Transport-level encryption and authentication

- **Status:** decided (2026-11-28, Phase 10 — ADR-049). Both
  halves are now implemented.
- **Question:** Phase 3 transport is plain TCP with no encryption
  and no peer authentication (ADR-017). Authentication lives at
  the message layer — votes and proposals are signed, finality
  proofs are verified — so an attacker on the path can drop or
  delay messages but cannot forge them. Is that enough for a
  public testnet, or does the transport need encryption (e.g. TLS
  with peer-id-bound certificates, or Noise) and a handshake that
  proves the dialing peer holds the key for its PeerId, before
  Phase 9? Note the failure mode is not forgery but eclipse and
  traffic analysis: without transport auth, any peer can claim any
  PeerId in its Hello (it just cannot vote as that peer), and
  without encryption, an observer sees the full gossip graph.
- **Phase 9 decision (2026-11-27, ADR-043):** the authentication
  half is implemented — Hellos are signed (`b"sicash-hello-v1"
  || peer_id || listen_addr`), the receiver verifies the key
  derives to the claimed PeerId and the signature verifies, and
  an unverifiable Hello never completes the handshake. A peer can
  no longer claim a PeerId it does not hold the key for. The
  encryption half is **deferred to Phase 10** with mitigations
  documented (multiple independent bootstraps + remembered
  peers; firewall with only the P2P port open, or a
  VPN/Tailscale overlay; bootstrap PeerIds published with the
  launch announcement). A hand-rolled encrypted transport is a
  new crypto protocol to get wrong, and the audited options
  (TLS/Noise) each pull in a dependency tree against ADR-005.
  The gossip content is public by design; what encryption
  would hide is the gossip graph from an on-path observer.
- **Phase 10 decision (2026-11-28, ADR-049):** mutual TLS
  (rustls 0.23 + rcgen 0.13, ring backend, pure Rust, no C
  bindings). Self-signed Ed25519 certificates whose key IS the
  node key (generated in memory at `bind`, no cert file, no
  separate keypair); no CA/trust store; the binding check is what
  authenticates (TLS cert key must equal the Hello key, both
  directions). NO plaintext fallback — a deliberate wire break:
  old plain-TCP peers cannot connect. Hello gains
  `protocol_version: u32`, covered by the Hello signature (B3
  handshake half). Dependency cost: Cargo.lock 48 → 76 packages.
  **Integration note (2026-11-28):** the first TLS build
  deadlocked multi-node finalization — the reader thread held
  the shared TLS-connection mutex across its blocking `read_tls`
  (up to the 100 ms socket timeout) and reacquired it in a hot
  loop, starving the main-loop sender on the unfair `std` mutex
  (both nodes connected, exchanged Hellos, then both main loops
  blocked forever in `send`; the 3-node bond e2e test timed out
  at 90 s). Fixed at integration: the reader now reads raw bytes
  from the socket with NO lock held and takes the mutex only to
  feed them (via Cursor), process packets, and drain plaintext
  (microseconds); `TcpNetwork::send` no longer holds the
  connection-map lock across the send (clones the peer handle
  first); the old lock-order inversion (reader taking the map
  lock while holding the connection mutex) is removed. After the
  fix the 3-node bond e2e test passes in ~12 s and the 4-node
  local testnet passes. The live public-testnet bootstrap
  (147.5.119.52:9333) still runs the old plain-TCP binary and was
  NOT touched — a TLS node cannot dial it until it is redeployed
  with the TLS build.
- **Resolves in:** Phase 9 (authentication — done) / Phase 10
  (encryption — done).

## Q-19 — Untrusted-code sandboxing for modules

- **Status:** partial (2026-11-28, Phase 10 — ADR-054). The
  execution mechanism is decided and implemented; the GATE is
  NOT met — third-party modules are still NOT accepted.
- **Question:** the Phase 7 sandbox meters adapters
  cooperatively (a `Budget` handle the adapter consumes as it
  works) and isolates them by construction (they receive only
  the task and the evidence, never state or I/O). But an
  adapter that ignores the budget handle and spins forever can
  only be stopped by the node-local wall-clock timeout — never
  on the consensus path, where a timeout would break
  determinism. In-process adapters are therefore trusted
  compiled code: the builtin set is reviewed code. Is that
  enough for a public testnet, where anyone may propose a
  module, or does the framework need true isolation of foreign
  code — a Wasm runtime with metered execution, or a separate
  process per module with IPC — before third-party modules are
  accepted? Note the memory limit has the same shape: it is a
  declaration the host may enforce for solvers, not something
  the in-process sandbox can measure.
- **Phase 9 decision (2026-11-27):** third-party modules are
  NOT accepted on the public testnet. Only the builtin
  adapters are consensus-visible (ADR-037 promotion rule: a
  module becomes consensus-visible only by code change + ADR
  + review). The question itself stays open for Phase 10.
- **Phase 10 decision (2026-11-28, ADR-054):** one worker
  process per foreign-module call — the node re-executes itself
  with the hidden subcommand `sicash-node module-worker`
  (wired at integration; the end-to-end test
  `module_worker_through_the_real_node_binary_matches_in_process`
  drives the real binary and matches the in-process result for
  right and wrong evidence). IPC over stdio pipes,
  length-prefixed frames (`"SICW"` magic + version + u32 BE
  length, 1 MiB cap); the request carries only module id +
  version, task, evidence, resume cursor, budget limit — no
  state, no key, no datadir. The child spawns with a cleared
  environment and cwd `/`. The parent enforces the budget from
  outside: wall-clock timeout (kill) + RSS polling via
  `/proc/<pid>/status` every 5 ms (kill on breach; limit =
  baseline RSS + 2 MiB slack + declared max-memory-bytes).
  Determinism: the isolated path returns exactly the same result
  as the in-process path for the same input (tested). The
  isolated path is node-local only, never consensus. Wasm /
  wasmtime was rejected for this phase (dependency tree + build
  weight + new audit surface, against ADR-005; the process
  boundary already meets the execution need).
- **Verdict — the gate is NOT fully met (ADR-054, honest):**
  third-party modules stay NOT accepted until three items land:
  (1) the node-binary wiring — DONE at integration (the
  `module-worker` match arm + the real-binary end-to-end test);
  (2) a code-loading / distribution story (the runner executes
  code but does not load it — a foreign module's code must
  still be compiled into the binary; no Wasm runtime, no dynamic
  loader, no on-disk module store); (3) a filesystem sandbox
  (the worker runs as the same uid and can read any file that
  uid can read if it guesses the path — no chroot/namespaces/
  seccomp in std-only Rust). Until those land, the isolated path
  is available for node-local solving and offline verification of
  registered non-builtin modules only. This ADR must not be
  cited as "Q-19 resolved" until the three items are closed.
- **Phase D update (2026-12-01) — items (2) and (3) CLOSED as
  mechanisms (ADR-099); the gate is STILL NOT fully met.**
  (2) Code loading: a foreign module is a hash-pinned worker
  executable in an on-disk store
  (`<dir>/<namespace>/<name>/<version>/` with `manifest.txt` +
  `worker`); the manifest gains an optional `code-sha256` pin,
  verified at load AND re-verified by the runner at spawn
  (under Full sandboxing the runner executes a copy of the
  verified bytes — no load→spawn TOCTOU); registry-first
  resolution always, so a store module can never shadow a
  builtin; the store is deliberately dumb (the operator places
  a reviewed package after checking the manifest against the
  review that approved it); no network fetch, no signature
  scheme, no Wasm (ADR-054 rejection stands), no dlopen.
  (3) Filesystem sandbox: three levels, attempted in order,
  achieved level recorded on the runner. Default Auto: try
  Full every call, fall back to Standard for that call when
  the kernel refuses (never silent). Full: unprivileged
  user+mount+net namespaces, chroot into a fresh per-call
  0700 scratch dir with read-only bind mounts of `/lib`,
  `/lib64`, `/usr/lib`, `/usr/bin`, `/etc/ld.so.cache`; no
  `/proc`, no host files, no network; `RLIMIT_FSIZE=0`,
  `RLIMIT_NOFILE=64`, `RLIMIT_CORE=0`, `RLIMIT_AS=2 GiB`,
  CPU backstop, `no_new_privs`, a seccomp filter blocking
  `kill`/`tkill`/`tgkill`/`pidfd_send_signal`/`ptrace`/
  `process_vm_readv`/`writev`/`pidfd_getfd`, fds ≥3 closed.
  Standard: same rlimits/seccomp/no_new_privs/fd closing in a
  fresh empty cwd, but host files still readable by absolute
  path (documented). Minimal: ADR-054 behaviour. Adversarial
  probes: Full blocks host-read, network, kill, file creation
  (mask 0); Standard blocks kill+write but NOT host read
  (proving the level distinction is real); Minimal blocks
  nothing. Residual limits recorded in ADR-099: fork bombs
  uncapped (no `RLIMIT_NPROC` by design); orphaned children
  can outlive a dead node; user-namespace kernel bugs;
  seccomp x86_64-only; Full needs workers on system libraries
  only. **The remaining gap is a NODE INTEGRATION step, not a
  mechanism gap:** the node does not yet load
  `<datadir>/modules/` at startup or hand the store to the
  agent loop's runner, and the agent loop currently solves
  in-process from `builtin_registry()` — it does not use
  `IsolatedRunner` at all. That wiring touches `main.rs`
  (`run`) and `agent.rs`, and switching the agent loop to
  isolated solving changes its timing behaviour, so it is a
  deliberate follow-up task. Until it lands, a foreign module
  runs through the runner only in tests / library use, not on
  a live node — and **third-party modules stay NOT accepted**
  (the Phase 9 position stands, per ADR-054). Also open: the
  review-gate process for store packages (process, not code).
- **Resolves in:** Phase 10 (security review — decide before
  third-party modules are accepted) or Phase 7 of a later
  iteration if Wasm is adopted earlier.

## Q-20 — In-consensus finality verification for the bridge (light client)

- **Status:** decided as a mechanism (2026-11-28, Phase 10 —
  ADR-055). The bridge stays simulation/testnet-only (ADR-045);
  no real value moves until this design plus relayer incentives
  plus independent review (B6).
- **Question:** the Phase 8 bridge verifies finality in the
  orchestrator (`BridgePair` holds both chains' validator sets
  and calls `verify_finality_proof` before submitting a
  mint/release), not inside destination consensus. The state
  machine verifies inclusion, field binding, replay, and
  supply — but not finality. A node that bypassed the
  orchestrator and submitted a mint directly could therefore
  mint from a source block that never finalized. Is the
  orchestrator gate enough for a public testnet (where the
  relayer/orchestrator is still trusted, in-process code), or
  must the destination chain verify finality itself — a light
  client of the source chain, with the source validator set
  tracked in the destination state — before any real value
  moves? The light-client design must answer: how the
  destination learns validator-set changes on the source chain
  (set updates need their own finality), how stale a set may
  be before a mint is refused, and what proof format the
  mint transaction carries.
- **Why it matters:** without it, the bridge's safety rests on
  the relayer/orchestrator behaving, which is exactly the
  trusted-third-party the chain is built to avoid. With it,
  a mint is provably backed by a finalized lock no matter who
  submits it.
- **Resolves in:** Phase 9/10 (design + review before any
  real-value bridge; no mainnet bridge without it).
- **Phase 9 decision (2026-11-27, ADR-045):** the bridge stays
  simulation/testnet-only. No bridge to any real chain runs on
  the public testnet; the relayer remains a stub with no
  incentives. A light client in destination consensus is
  required before any real value moves. The question itself
  stays open for Phase 10.
- **Phase 10 decision (2026-11-28, ADR-055):** a light client
  lives in `sicash-core::bridge`. The destination state tracks
  the source validator set (`BridgeLedger.tracked_sets`, keyed
  by source chain id, committed by the state root). A
  mint/release carries a `FinalityProof` (round + precommits);
  the state machine verifies it in-state (every precommit a
  real Ed25519 signature, by a set member, over a precommit for
  exactly this header; signers' power > 2/3 of the set's total;
  duplicates never double-count). A mint from an unfinalized
  block submitted DIRECTLY to the state machine is rejected
  (tested). Set updates: `BridgeOp::SetUpdate` (tag `0x04`)
  carries the new set + a finalized header whose state root
  commits it + that header's precommit proof, verified against
  the currently tracked set; the update must advance
  `as_of_height`; the first set per pairing is a genesis trust
  anchor (written at `BridgePair::new`, never proven by a
  transaction). Staleness bound: 100 source heights
  (`BRIDGE_SET_MAX_AGE_HEIGHTS`) — a mint from a header more
  than 100 heights newer than the tracked set's `as_of_height`
  is refused as `BridgeStaleValidatorSet`, even with a valid
  proof (fail-closed). Honest limits: the light client cannot
  check that the claimed new set is the set the attesting
  header's state root commits (needs a `next_validators_hash`
  header field — follow-up); a destination that stops updating
  its set is still exposed to forgery by a rotated-out set
  within its 100-height window (update liveness is a B6
  relayer-incentive problem, not a verification problem);
  equivocation is not tracked by the light client (a precommit
  quorum is counted as-is). The bridge stays simulation-only.

## Q-18 — RPC authentication

- **Status:** decided (2026-11-28, Phase 10 — ADR-050).
  Loopback TCP stays the default; the Unix socket is an option.
- **Question:** the Phase 6 RPC binds loopback only and has no
  authentication (ADR-033): anyone who can run code on the
  machine can submit transactions and read state through it.
  The machine boundary is the access control, and the trust
  model is documented — but is that enough for a public
  testnet, where operators may run nodes on shared or
  remotely-managed machines? The options are (a) keep
  loopback-only and document the boundary (the Phase 6
  position), (b) add a token (e.g. a bearer token in a file
  next to the keys — but anyone who can read the token file
  can usually read the key files, so the gain is small),
  (c) bind the RPC to a Unix socket and use filesystem
  permissions as the boundary (structural, per-user), or
  (d) full per-method authorization tied to the agent
  permissions (ADR-034). Note the RPC never signs and never
  sees a key, so the blast radius of an unauthorized caller
  is submitting transactions and reading state — not spending
  from an account it does not hold the key for.
- **Phase 9 decision (2026-11-27, ADR-044):** (a) — keep
  loopback-only, document the boundary. (b) rejected: the
  gain is small (token file sits next to the key files) and
  it would create a false sense of "authenticated RPC".
  (c) is the named Phase 10 follow-up (structural, per-user
  boundary). (d) needs the agent permission model wired into
  the RPC — a design change, not a hardening tweak.
- **Phase 10 decision (2026-11-28, ADR-050):** (c) is now
  implemented as an OPTION, not a replacement. `rpc_socket`
  in the config or `--rpc-socket <path>` on `run` binds the RPC
  to a Unix socket; loopback TCP stays the default, and when a
  socket is configured the TCP listener is NOT started at all
  (serving both would keep the weaker boundary alive). Same
  protocol and shared dispatch for both listeners. Socket file
  mode 0600, set at bind time. Stale socket files are reclaimed
  (probe-connect: a live server is never displaced; no answer →
  unlink + rebind); the file is removed on clean shutdown. Every
  `--rpc` CLI command also accepts `--rpc-socket`. Token file:
  NO (decided again — a token next to the keys adds nothing and
  creates a false sense of "authenticated RPC"; the socket IS
  the credential, decided by the filesystem, per-user). Tested:
  Unix-socket roundtrip through the real server, 0600 mode,
  stale-file reclaim vs live-socket refusal, and the end-to-end
  test `unix_socket_rpc` (real node on a socket, CLI-driven,
  socket file gone after clean shutdown).
- **Resolves in:** Phase 9 (decision — done) / Phase 10
  (Unix-socket follow-up — done).

## Q-21 — Where the public bootstrap node lives

- **Status:** decided (Boss, 2026-11-28). The public bootstrap
  runs on an Oracle Cloud Always Free E2.1.Micro in Toronto.
- **Question:** the public testnet needs at least one bootstrap
  node — a stable, reachable peer that new joiners dial first
  (`docs/testnet/bootstrap.txt`). Where does it run?
- **Decision (Boss, 2026-11-28):** Oracle Cloud Always Free,
  region ca-toronto-1 (Toronto). The A1 Flex shape was out of
  capacity in AD-1 (tried repeatedly 28/11, never available;
  the tenancy has AD-1 only, and adding Montreal/Ashburn needs
  a paid upgrade + card, which Boss declined). Boss first
  pivoted to reusing a vietlot-micro, then dropped vietlot
  entirely (terminated both micros + boot volumes 28/11
  ~17:24), and decided to create a fresh micro: **E2.1.Micro,
  1 OCPU, 1 GB RAM, Ubuntu 24.04, 50 GB boot, AD-1/FD-1**,
  instance `sicash-bootstrap` (OCID
  `ocid1.instance.oc1.ca-toronto-1.an2g6ljrcheirmqcigarqtzz36uptt2gp3z4f4dosx7bjpgktl5m33ufub3q`),
  private 10.0.0.107, **reserved public IP 147.5.119.52**,
  SSH key = the VM Muse's key, TCP 22 + 9333 open on
  sl-hermes. The node is LIVE since 28/11 ~18:42 (finalizing,
  P2P 9333 open from the internet, faucet drip 1000 TEST
  settled). Node id
  `52c2841116d1141c4e6ba406ef1a73ae57c2563225a45f7a5d75cbeb1f7814fe`,
  validator pubkey
  `5fed1c9baa00883d88575b4ebe340d2cfe0ddb6c182a6c408b2598baa8e9a17d`,
  faucet address
  `7d496ed84c0c17b56d7e36c81768d1ef1392d824f3fd1e746e34d422402283ee`.
  The node runs the pre-Phase-10 binary (plain TCP, version-less
  headers) and was NOT touched in Phase 10 — a redeploy with the
  Phase 10 TLS build is a fresh launch, not an in-place upgrade.
  SSH from the VM Muse works via the proxy CONNECT
  (`ProxyCommand='nc -X connect -x 198.19.0.1:3128 %h %p'`).
  Deploy scripts + brief: `~/workspace/sicash-deploy/`.
- **Resolves in:** Phase 9 (launch — Boss's decision, decided
  2026-11-28).
- **Why it mattered:** until this was decided, the public
  testnet could not open — the launch announcement had no
  bootstrap addresses to publish. The code was ready (ADR-047);
  the testnet was meanwhile exercised locally and between
  machines on a private network.

## Q-22 — Validator incentive after the PoS transition

- **Status:** open (raised 2026-11-30, when ADR-089 decided
  the PoW block reward).
- **Question:** ADR-089 stops block rewards at the PoS
  transition. After that, validators produce blocks but no
  block reward is defined for PoS block production. What
  pays validators to keep validating — or is validation
  simply the duty of bonded stake, with validators earning
  only via point rewards (useful work) if they also do
  work?
- **Why it matters:** if nothing pays for validation
  post-transition, the validator set may shrink to the
  operators willing to validate for free (or for
  governance power alone), which is a liveness risk. If a
  PoS block reward is added, it needs a source (the pool
  again — diluting point rewards permanently — or
  something else) and an amount.
- **Needs:** a Boss decision (ADR, not code). Phase 13
  (mining-mode state machine + live transition) does not
  decide it.
- **Phase D note (2026-12-01, ADR-098):** Q-09-D1 constrains
  Q-22. If Boss answers D1 "yes" (Tier 1 participation earns a
  liveness payment from the daily pool, PoS phase only), that
  payment *is* (part of) the Q-22 answer — but Q-22 may also
  involve other income (e.g. a share of point rewards for
  verifying — ADR-077 set the verifier share to 0% — or future
  fee revenue, of which there is currently none). If D1 is
  answered "no", Q-22 has no candidate income at all, which
  should be understood as a decision to have validators run at
  a loss in PoS phase until Q-22 is answered some other way.
  Q-22 itself is still NOT decided here.

## Phase 12 open items (2026-11-30, ADR-082–088)

Implementation landed; these are the items Phase 12
deliberately left open (each is a decision for Boss, a
design question, or follow-up work — none is a hidden
implementation gap in the landed code).

- **PoW block reward amount and source — DECIDED (ADR-089,
  Boss, 2026-11-30) and IMPLEMENTED in Phase 13
  (ADR-090/092/094).** 5 SICASH/block, from the daily pool,
  PoW phase only; stops at the transition. The mining loop
  passes 5 while in PoW mode, 0 after, and the per-epoch
  point pool is `daily_pool(e) − 5 × pow_blocks_in_epoch(e)`
  (saturating at 0). See ADR-089/090/092/094,
  PROTOCOL_SPEC.md §16.5, `docs/phase12/payout-statement.md`
  (Phase 13 note).
- **Mining-mode state machine (B1) — IMPLEMENTED in Phase 13
  (ADR-090/093/094).** The node now has a PoW
  block-production path (background RandomX miner, `run`
  mines by default, `--no-mine` disables) and a live
  transition: `State.transition_height` (first PoS height,
  one-way latch, evaluated from the pre-block state), the
  engine PoW proposal rule (any proposer with a valid PoW
  solution), and the capped top-100 initial set at the
  transition height. `transition.rs` (ADR-085) stays the
  normative trigger rule; the core mirrors it with a
  cross-crate consistency test. See ADR-085/087/088/090/
  093/094.
- **Auto-bonded unbonding terms (B1, ADR-085) — ASSUMPTION
  in Phase 13, NOT a decision.** Phase 13 implements
  against default (a): auto-bonded stake unbonds through
  the EXISTING `State::unbond` path (2-epoch delay,
  ADR-079), no special lockup — recorded PROMINENTLY in
  DECISIONS.md as an ASSUMPTION (not a decision), with what
  (b) (locked until the transition) and (c) (penalty /
  longer delay) would change. (a) can slow or stall the S
  trigger; (b)/(c) strengthen S but reduce flexibility.
  Needs a Boss decision (ADR, not code).
- **Cap persistence after the transition (B1, ADR-085).**
  Does the 100-validator cap still apply after the
  transition, or does it only select the initial set? The
  LANDED implementation returns the capped top-100 at
  EVERY height `>= transition_height`
  (`validator_set_for_height` — identical to `from_state`
  while at most 100 validators are bonded, so the
  difference only shows past 100 bonded validators).
  Whether the cap should persist long-term or later
  heights should re-admit via `from_state` is undecided.
  Needs a decision.
- **D=1 floor for the DAA (B1, ADR-084).** ASERT can take
  the difficulty below the genesis difficulty (no floor).
  Whether a floor is wanted is undecided: a floor protects
  against a difficulty collapse but changes the DAA's
  response to a hashrate drop. Needs a decision.
- **DAA fallback trigger (B1, ADR-084).** When the chain
  uses LWMA instead of ASERT (and when it switches back)
  is undecided. Both functions exist and are tested;
  neither runs live yet.
- **RandomX seed-epoch length (B1, ADR-087).**
  `SEED_EPOCH_BLOCKS = 2048` is PROVISIONAL (mirrors
  Monero) and must be confirmed before mainnet. Not a
  decision.
- **Exact-division target (B1, ADR-083).** The
  `target_from_difficulty` power-of-two target is up to 2x
  looser than the exact `(2^256 - 1) / D_real` target at the
  same difficulty. Acceptable for a bootstrap DAA; revisit
  before mainnet.
- **Bucket pruning vs settlement (B2/Q-16(b), ADR-088).**
  Settlement is computed on-the-fly from the point buckets
  at e+3 with no pending ledger. If bucket pruning ever
  lands, it must settle an epoch before pruning it, or a
  pending ledger becomes necessary. Design constraint, not
  a bug. **DECIDED and IMPLEMENTED in Phase D (ADR-101,
  2026-12-01): settle-then-prune** — `advance_epoch` settles
  epoch e at the advance to e+3, then prunes its buckets in
  the same call; retained buckets are epochs N-2, N-1, N.
  Consensus change: lands with the next genesis, never by
  upgrade; migration by snapshot is NOT supported. See Q-16.
- **Supply-reconcile follow-ups (ADR-060/086).**
  PROTOCOL_SPEC §2.5 encoding spec for `slashed_total`;
  `scripts/supply-reconcile.sh --slashed` (take the value
  from state instead of the operator); the
  `supply_reconcile.rs` test extension (the current test
  still pins the pre-field shortfall of 15,000 — it is now
  a regression test for pre-field behaviour). Phase 13
  evidence: `scripts/phase13-testnet.sh` asserts the
  reconcile excess equals `settled_mints +
  block_rewards_total` exactly (57,536 == 57,476 + 60 in
  the passing run) — but the equation itself still does
  NOT close as-is; a cumulative-issuance ledger in state
  remains the follow-up. **DONE in Phase D (ADR-105,
  2026-12-01):** PROTOCOL_SPEC §2.5 now specs the full
  encoding tail from `slashed_total` onward, the field
  positions (`slashed_total` at `len-80..len-64`,
  `issued_total` trailing 16 bytes), and the closed supply
  equation (`genesis_total + issued_total = balances +
  bonded + unbonding + burns + bridge locked +
  slashed_total`); the cumulative-issuance ledger
  `issued_total` is in state (appended last in
  `State::encode`, updated by `credit_block_reward` and
  `settle_epoch_rewards`); `supply-reconcile.sh` reads
  `slashed_total` and `issued_total` from the node's
  `node_status` RPC (`--slashed` is an explicit override
  only, and the script dies loudly instead of assuming 0 if
  the node does not expose it); the `supply_reconcile.rs`
  test extension landed.
- **No `State::decode` (ADR-086).** Deliberate: state is
  rebuilt by replaying blocks, never by loading serialized
  state. Do not invent a decode function; tooling reads
  fields from their documented positions in the encoding.
- **Live transition and halving at protocol values (partly
  exercisable).** The live transition now exists (Phase 13,
  ADR-090/093/094) and the Phase 13 testnet exercises it
  with short test params (S = 100, H = 200, epoch 60
  blocks — 60, not 20: a 20-block epoch lasts only ~17 s
  wall, so the agent pipeline's ~21 s create→solve→submit
  →verify let the first point land in epoch 1 about half
  the time and M3 passed only 1/2 runs; a 60-block epoch
  lasts ~50 s); halving at the protocol values (epoch 730 =
  height 1,051,200) is not reachable in a test run. The
  Phase 12 testnet script exercises the same code paths
  with short test params (epoch 20 blocks, halving
  interval 5 epochs) — the mechanism, not the values.
  These items are open, not implemented.
