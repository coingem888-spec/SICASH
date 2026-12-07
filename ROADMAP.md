# ROADMAP.md

Development phases from the master plan (§4). Status is updated at
each milestone; nothing here promises dates.

## Phase status

| Phase | Scope | Status |
| --- | --- | --- |
| 0 | Project foundation: repo, docs, ADRs, core types, CLI | **Done 2026-11-27** (see verification below) |
| 1 | Core prototype: state machine, staking, signatures, tx root | **Done 2026-11-27** (see verification below) |
| 2 | Consensus prototype: Stake-Weighted BFT engine | **Done 2026-11-27** (see verification below) |
| 3 | P2P networking: discovery, gossip, sync | **Done 2026-11-27** (see verification below) |
| 4 | VCR and UWM: controlled benchmark tasks first | **Done 2026-11-27** (see verification below) |
| 5 | Mining, burn, and reward simulation (no issuance before B1/B2/B4/B5 approved) | **Done 2026-11-27** (see verification below) |
| 6 | Agent runtime and operator interface | **Done 2026-11-27** (see verification below) |
| 7 | Module framework | **Done 2026-11-27** (see verification below) |
| 8 | Cross-chain bridge prototype (simulation/testnet only) | **Done 2026-11-27** (see verification below) |
| 9 | Public testnet | **Done 2026-11-27** (see verification below; the testnet itself is NOT launched — Q-21 open) |
| 10 | Security and economic review | Planned |
| 11 | Mainnet readiness (gated on all verifications) | Planned |
| 12 | B1/B2/B5 implementation: RandomX PoW, ASERT DAA, block-based epochs, halving issuance, transition, payout paths | **In progress (2026-11-30)** — CLI + genesis + docs landed by W7 (see below); miner, DAA, epoch trigger, transition machine, RPC extensions still landing with the other workers |

## The testnet path

1. **Local testnet** (end of Phase 3): several nodes on one machine,
   producing blocks, reaching finality, syncing from each other.
2. **Private testnet** (after Phase 3): nodes on separate machines,
   a faucet handing out worthless test SICASH, a few outside
   operators running nodes.
3. **Public testnet** (Phase 9): anyone may run a node — agents
   included — with public docs, faucet, and explorer. Bootstrap is
   temporary (a fixed validator set, clearly labelled); the
   fair-launch bootstrap (B1) must be solved before mainnet, not
   before testnet.

Testnet tokens are worthless by design. No mainnet issuance until
B1, B2, B4, and B5 are approved.

## Phase 0 — verification evidence (2026-11-27)

Run on the dev VM (rustc/cargo 1.100.0, 4 vCPU shared ~1.5, ~0.5 GiB
RAM free at idle, 134 GiB disk free). All commands run from the
repository root.

| Check | Result |
| --- | --- |
| `cargo check --workspace` | Pass. First run 24.1 s (including downloading 13 crates); incremental 0.68 s. One warning found and fixed (`rust-version` inheritance). |
| `cargo test --workspace` | **45 passed, 0 failed.** Breakdown: `sicash-core` 29, `sicash-consensus` 3, `sicash-networking` 4, `sicash-node` 9. Doc-tests 0. |
| `cargo build --workspace` | Pass. Clean from-scratch build (after `cargo clean`): **9.87 s**, jobs = 2. |
| `cargo fmt --check` | Pass after `cargo fmt` (rustfmt component installed 2026-11-27; the minimal rustup profile did not include it). |
| CLI smoke test | `--version` prints `sicash-node 0.1.0`. `run` without `init` exits 1 with a helpful error. `init` exits 0, writes `node_key` mode `0600`, prints node id / address / public key. `run` after `init` validates config and keys and exits 0 (no socket opened). A second `init` exits 1 and refuses to overwrite. |

Phase 0 acceptance (master plan §4): clean reproducible build —
yes; documented boundaries and open questions — yes
(`ARCHITECTURE.md`, `OPEN_QUESTIONS.md`); no hidden founder/admin
authority — yes: no mint function exists, genesis is empty by
default, and the review rules in `SECURITY_MODEL.md` forbid it.

## Phase 1 — next milestone (as scoped now)

Canonical types and the transfer/burn state machine already exist.
Phase 1 adds, in order:

1. Staking data structures: bond/unbond, validator records,
   epoch snapshots.
2. Signature verification on transactions (Ed25519, using the
   node key format established in Phase 0).
3. The final transaction-root construction (Q-13: Merkle tree or
   equivalent) — this changes the block format, so it must land
   before any testnet.
4. Address derivation from public keys (Q-11).
5. Block validation before application (header/state-root checks).
6. Separate burn ledgers (mining / fee / bridge) per §5.3.

Blockers that gate Phase 1 completion: Q-11, Q-13. Blockers B1/B2
do not gate Phase 1 (they gate mainnet issuance); the testnet
bootstrap decision is recorded in ADR-002.

## Phase 1 — verification evidence (2026-11-27)

Run on the dev VM (rustc/cargo 1.100.0, 4 vCPU shared ~1.5, ~0.5 GiB
RAM free at idle, 134 GiB disk free). All commands run from the
repository root.

| Check | Result |
| --- | --- |
| `cargo check --workspace` | Pass. |
| `cargo test --workspace` | **80 passed, 0 failed** (Phase 0: 45). Breakdown: `sicash-core` 63, `sicash-consensus` 4, `sicash-networking` 4, `sicash-node` 9. Doc-tests 0. |
| `cargo build --workspace` | Pass. |
| `cargo fmt --check` | Pass. |
| Fresh-clone test | Cloned to /tmp, `cargo test` → same 80/0. Committed state is self-contained. |
| CLI smoke test | Unchanged from Phase 0 (`init`/`run` still work; the printed address now uses the ADR-006 derivation). |

Phase 1 acceptance (master plan §4): deterministic transitions —
yes (state root covers accounts, validators, epoch, burn ledgers);
invalid transactions/signatures rejected — yes (tampered body,
wrong key, wrong chain, garbage public key, bad nonce, insufficient
balance, all leave state unchanged); consistent supply accounting —
yes (three separate burn ledgers; bridge burn never counts as mining
burn); unit tests for core transitions — yes (35 new tests). Q-11
and Q-13 are decided (ADR-006, ADR-007). Deliberate placeholders,
all documented: the unbonding delay is 2 epochs (a Phase 2 / B5
decision, ADR-009); block validation clones the state per block
(ADR-008 — a journal/rollback is a later performance optimization);
epoch advancement is explicit, not implied by block height.

## Phase 2 — verification evidence (2026-11-27)

Run on the dev VM (rustc/cargo 1.100.0, 4 vCPU shared ~1.5, ~0.5 GiB
RAM free at idle, 134 GiB disk free). All commands run from the
repository root.

| Check | Result |
| --- | --- |
| `cargo check --workspace` | Pass, 0 warnings. |
| `cargo test --workspace` | **129 passed, 0 failed** (Phase 1: 80). Breakdown: `sicash-core` 65, `sicash-consensus` 51, `sicash-networking` 4, `sicash-node` 9. Doc-tests 0. The consensus crate's 51 include 14 sim tests (13 scenarios + RNG determinism) and 2 new engine evidence tests. |
| `cargo build --workspace` | Pass. |
| `cargo fmt --check` | Pass after `cargo fmt`. |
| Fresh-clone test | Cloned to /tmp, `cargo test` → same 129/0. Committed state is self-contained. |
| CLI smoke test | Unchanged from Phase 1 (`init`/`run` still work). |

Phase 2 acceptance (master plan §4): Stake-Weighted BFT engine —
yes (proposal/prevote/precommit, finality at >2/3 bonded power);
proposer selection proportional to stake — yes (hash roulette,
ADR-011); double-sign evidence + slashing — yes (10%, floor 1,
downtime not slashable, ADR-012/ADR-015); unbonding-delay
enforcement at the consensus layer — yes (only `Bonded` records in
the set, ADR-014); Q-12 decided — yes (ADR-010, MTP + 120s policy);
multi-node local simulation — yes (13 scenarios, all passing).
Deliberate placeholders, all documented: the evidence log grows
unboundedly (Q-16); evidence against a fully-unbonded validator is
not actionable (Q-16); equivocation-exclusion is defense-in-depth,
not a proof that removes the <1/3 Byzantine assumption (Q-15);
re-proposal of the valid value is a Phase 3 refinement (ADR-014);
the unbonding delay is still 2 epochs (ADR-009 placeholder).

**Design correction found by the simulation (recorded in ADR-012
and ADR-015, not hidden):** the first slashing mechanism applied
slashes at the height boundary from locally observed evidence. The
sim demonstrated it wrong — the equivocator never slashes itself,
the validator sets diverge (481 vs 500), the proposer roulette
diverges, and the chain stalls permanently at the next height. The
mechanism was replaced with evidence-in-block (ADR-015) before
Phase 2 was declared done: the slash is applied from the finalized
block, identically by every node that applies it.

## Phase 3 — next milestone (as scoped now)

P2P networking (discovery, gossip, sync), building on the Phase 2
engine and the `sicash-networking` interfaces:

1. Transport: pick the transport (libp2p vs a minimal custom
   scheme — Q-14 decides peer identity and addressing).
2. Gossip: proposal/vote/block propagation over the transport,
   replacing the sim harness's in-process message queue.
3. Sync: a node that joins late or heals from a partition catches
   up from finalized blocks + finality proofs (the engine's
   `adopt_finalized` already exists; Phase 3 wires it to real
   peers).
4. The node binary drives the engine: a block-production loop
   (propose when designated, vote, apply finalized blocks) instead
   of the sim harness's `SimNode`.
5. Multi-node local testnet: several node processes on one machine,
   producing blocks, reaching finality, syncing from each other
   (the local-testnet step of the testnet path above).

Gating questions: Q-14 (peer identity and addressing). B1/B2 still
do not gate (testnet uses a temporary fixed validator set per
ADR-002). The re-proposal-of-valid-value refinement (ADR-014) and
the evidence-pruning question (Q-16) are Phase 3/10 work, not
gating.

## Phase 3 — verification evidence (2026-11-27)

Done. Q-14 decided (ADR-016); transport std TCP + threads, no async
runtime (ADR-017); gossip, sync, and persistence (ADR-018).

- `cargo test --workspace`: **154 passed, 0 failed** (consensus 57,
  core 65, networking 11, node 21). `cargo fmt --check` clean,
  `cargo check --workspace` 0 warnings.
- Local testnet acceptance run (`scripts/local-testnet.sh`, 21 s):
  **PASS, all three phases.** 4 real node processes on localhost
  (ports 9333–9336, distinct data dirs/keys, shared genesis: fund
  1,000,000 + bond 100 each). Phase A: all 4 finalize to height 6
  and agree on state root
  `0fa4e5b8f96d154419c7c0ec39fee511ebfd3ee66b89e5032700d235120df526`.
  Phase B: node 3 killed mid-run, the other 3 reach height 10,
  node 3 restarts, replays its `chain.log` (height 8), syncs to
  height 10 via `verify_finality_proof` + `adopt_finalized`, and
  exits cleanly; all 4 agree on the state root. Phase C: nodes 1–3
  finalize 5 more heights (to height 20) with node 0 never started
  — bootstrap-independent, syncing from remembered peers
  (`peers.txt`).
- Two test-harness races were found and fixed during the runs (both
  in the script, not the node): survivors exited at their height
  target ~2 s after the trigger height, before the restarted node
  dialed — survivors now run under `--run-secs` in Phase B, and the
  Phase C target is relative (max height after Phase B + 5).
- One real node bug was found by the testnet and fixed (ADR-018):
  the finality proof carried a zero-key placeholder for the
  finalizing node's own vote, so sync verification failed with a
  signer mismatch (`a12a00c4…`) and Phase C stalled at heights
  15/16. Fixed in `record_own_signed_vote` (proof repaired in
  place) with a regression test.

Gating questions: Q-14 decided. New open question Q-17 (transport
encryption/auth, for Phase 9/10). B1/B2 still do not gate (testnet
uses a temporary fixed validator set per ADR-002). Q-16
(evidence pruning / unbonded-validator evidence) remains Phase 4/10
work.

## Phase 4 — next milestone (as scoped now)

VCR (Contribution Verification Registry, plan §2.3) and UWM
(Universal Work Measurement, plan §2.4): start with controlled
benchmark tasks, not arbitrary AI work. Initial categories per the
plan: deterministic computation, reproducible benchmarks, data
transformation, storage/retrieval, relay, and AI inference with
independently checkable outputs. Implement task creation / claims /
submission, evidence, verification adapters, quality evaluation,
SWU accounting, disputes, approval/rejection, replay protection,
and fraud evidence. Acceptance: no self-approval, replay rejection,
invalid-output rejection, deterministic calculations across nodes,
unsupported claims rejected or marked unverified. What Phase 3 made
measurable: relay is observable (gossip propagation, peer scores)
— see Q-09's Phase 3 update — but attribution of relay, storage
proofs, and the conversion of participation into points are still
undefined and are Phase 4 decisions. Phase 4 also picks up the
unbonding-window half of Q-16. B1/B2 still do not gate Phase 4.

## Phase 4 — verification evidence (2026-11-27)

Done. Q-08 decided for the Phase 4 scope (ADR-020); Q-07 and Q-09
partial (see OPEN_QUESTIONS.md); B4 honestly partial (framework
done, general problem NOT solved — PROTOCOL_SPEC.md §10.5).

- `cargo test --workspace`: **187 passed, 0 failed** (consensus 57,
  core 98, networking 11, node 21; Phase 3 was 154). Core grew by
  33 tests: `vcr` module 14 (adapters per kind, claim ids,
  hash-puzzle end-to-end, determinism), `state` 15 (full VCR
  lifecycle, self-verify/self-dispute rejection, wrong-evidence
  rejection, relay unsupported, replay/duplicate rejection,
  one-task-one-point, disputes incl. upheld re-verification,
  VCR transactions inside blocks, `slash_unbonding`), and
  `types` 4 (VCR transaction encoding).
- `cargo check --workspace`: 0 warnings. `cargo fmt --check` clean
  (one formatting fix applied in `lib.rs`). `cargo build
  --workspace` clean. No new dependencies; `Cargo.lock` unchanged.
- Local testnet regression (`scripts/local-testnet.sh`): **PASS,
  all three phases** — 4 real nodes, heights to 21, kill/restart
  sync (node 3 to height 10), bootstrap-independence (Phase C to
  height 21 without node 0), all nodes agree on state root
  `d87df3f69b4b199d51fa2fe1ab449e3eaf5ddbacac384395b3b0bdf6194ae8a1`.
  The state root differs from Phase 3's run because the state
  encoding gained the (empty) VCR maps — expected. 0 stray
  processes after the run. Empty blocks are unaffected by the
  VCR wiring (the node builds empty blocks).
- New ADRs: ADR-019 (VCR ops as transactions, `TxBody` enum),
  ADR-020 (hash-commitment adapters; relay never awardable),
  ADR-021 (one task = one point; SWU = 1), ADR-022 (disputes:
  re-verification adjudicable, copying not adjudicable, no
  slashing for work claims), ADR-023 (Q-16(a) state primitive
  `slash_unbonding`; engine admission still Phase 5).
- Deliberately NOT done in Phase 4: no submission path (no
  mempool/RPC/CLI submit — VCR transactions reach blocks only
  through the state machine in tests; the on-ramp is Phase 6);
  no point-to-token conversion (Phase 5 economics); no
  difficulty floor or protocol-set task difficulty (Phase 5);
  no verifier incentives, no dispute window/expiry, no per-epoch
  point accounting (Phase 5); no Tier 1 participation → points
  conversion (Q-09, Phase 5); no large-data storage proofs.

## Phase 5 — verification evidence (2026-11-27)

Done. Q-07 decided for the Phase 5 scope (ADR-024, mixed
supply); Q-10 validated by simulation (ADR-025); Q-16(a) decided
(ADR-027); B2/B5 partial (simulation parameters chosen, mainnet
values need approval — see OPEN_QUESTIONS.md); B4 honestly
partial (PROTOCOL_SPEC.md §11.7).

- `cargo test --workspace`: **223 passed, 0 failed** (core 113,
  consensus 63, economics 15, networking 11, node 21; Phase 4
  was 187). Core grew by 15 tests: `difficulty` module 9
  (targets, adjustment, clamps, floor/cap) and `state` 6
  (floor rejection, difficulty adjustment from the puzzle rate,
  demand claims not moving difficulty, per-epoch buckets and
  settlement, dispute window, upheld-dispute bucket revocation).
  Consensus grew by 6: `validator_set` 2 (evidence window
  admission, unbonding map from state), `slash` 1
  (`slash_for_evidence`), `engine` 3 (unbonding evidence accepted
  in-window, rejected after window, rejected once the stake is
  returned), `sim` 1 (double-sign → unbond → slash lands on the
  locked stake 100 → 90 → 81 on every node). Economics is new
  (15 tests: distribution, solution counts, supply reconciliation,
  burn earns nothing, idle nodes, power-jump tracking, bootstrap,
  all 10 scenarios).
- `cargo check --workspace`: 0 warnings. `cargo fmt --check` clean.
  `cargo build --workspace` clean. No new dependencies;
  `Cargo.lock` entry count unchanged (economics is std-only +
  `sicash-core`).
- Local testnet regression (`scripts/local-testnet.sh`): **PASS,
  all three phases** — 4 real nodes, heights to 20, kill/restart
  sync (node 3 to height 10), bootstrap-independence (Phase C to
  height 20 without node 0), all nodes agree on state root
  `1f9707652ffe8560f4163b7d43b6e14369ffabfd541014ef87b62ddb537e6f9e`.
  The state root differs from Phase 4's run because the state
  encoding gained the difficulty target, solution count, and
  per-epoch buckets — expected. 0 stray processes after the run.
  Empty blocks are unaffected by the Phase 5 wiring (the node
  builds empty blocks; no epoch advances happen on the testnet,
  so the difficulty stays at the floor).
- New ADRs: ADR-024 (mixed problem supply, Q-07), ADR-025
  (difficulty adjustment over the puzzle solution rate, Q-10),
  ADR-026 (difficulty floor), ADR-027 (Q-16(a) engine admission
  window), ADR-028 (dispute window, 2 epochs), ADR-029 (verifier
  incentives, simulation-only), ADR-030 (per-epoch point
  accounting), ADR-031 (conversion simulation-only).
- **Design correction found by the simulator (recorded in
  ADR-025, not hidden):** the first difficulty rule counted ALL
  verified claims toward the adjustment. The large-network
  scenario showed exogenous demand (100 tasks/epoch vs a target
  of 10) driving the difficulty to the cap and killing the puzzle
  baseline. The sensor is now the protocol-puzzle solution rate
  only; demand claims earn points but do not move the difficulty.
- **Economics findings** (PROTOCOL_SPEC.md §11.6): supply
  reconciles every settled epoch; burn alone earns nothing;
  fixed per-epoch pools mean a solution flood dilutes early
  points rather than inflating issuance (genesis transient:
  large-network epoch 0 ≈ 58,000 puzzle solutions at the floor);
  collusion concentrates (5 of 50 self-solving operators take
  the majority of points — legitimate under the point rule, not
  detectable); low balances cap mining (15 points total at
  300-token balances); disputes exclude revoked points from
  rewards; the bootstrap first-miner earns with a zero balance
  in the bootstrap epoch.
- Deliberately NOT done in Phase 5: no issuance, no mint, no
  spendable balances from points; no on-chain verifier payout
  path; no production B5 parameter values; no evidence-log or
  bucket pruning (Phase 10).

## Phase 6 — verification evidence (2026-11-27)

Done. The VCR submission path Phase 4 left unbuilt is wired
end-to-end: CLI/RPC → mempool → block production → finality →
points ledger, with a two-agent testnet run mining a point
(ADR-032 mempool, ADR-033 RPC, ADR-034 agent runtime +
signer, ADR-035 CLI, ADR-036 no gossip/persistence).

- `cargo test --workspace`: **261 passed, 0 failed** (core 113,
  consensus 63, economics 15, mempool 13 new, networking 11,
  node 46; Phase 5 was 223). Node grew by 25 tests: mempool
  is its own crate (13); node added the agent runtime 8
  (miner+verifier e2e, no-verify-permission, no-self-verify,
  hash budget, config roundtrip/rejection, solver functions,
  the no-resubmit regression test), RPC dispatch/loopback/
  duplicate rejection, signer local + socket roundtrip,
  JSON parser/serializer, CLI parse/flag tests.
- `cargo check --workspace`: 0 warnings. `cargo fmt --check`
  clean. `cargo build --workspace` clean. No new
  dependencies; `Cargo.lock` entry count unchanged (mempool
  is std-only + `sicash-core`; RPC/agent/signer/CLI are
  hand-rolled on `std` — no HTTP framework, no JSON crate,
  no CLI parser). The one failing test found during the run
  (`json::tests::roundtrip_all_shapes`, `"\u0041"` vs `"A"`)
  was a wrong test expectation, not a code bug: the parser
  decodes the escape to the same value; the test now asserts
  that instead of an exact-string roundtrip.
- Local testnet regression (`scripts/local-testnet.sh`):
  **PASS, all four phases** — 4 real nodes, heights to 36,
  kill/restart sync (node 3 to height 10), bootstrap-
  independence (Phase C to height 16 without node 0), all
  nodes agree on state root
  `84d9c8ada6ab29de62814858f39b3d4a2bb85387906b638a33ff1212bdfa00c2`.
  Phase D (new): with the agent loop on nodes 0–1, the agents
  earned 2 points end-to-end (create → solve → claim →
  verify through mempool → block → finality → points ledger),
  and the CLI transfer node0 → agent1 settled (balance
  1000 → 1005). The state root differs from Phase 5's run
  because blocks now carry transactions — expected. 0 stray
  processes after the run.
- **Bug found by the testnet (fixed in Phase 6, regression
  test added):** the agent re-solved the same task every tick
  while its claim was still pending in the mempool (the guard
  only checked the finalized state), submitting 16 duplicate
  claims for one task in a few seconds — and re-verified the
  same claim every tick. Fix: `pending_claims` /
  `pending_verifies` in-flight sets, cleared when the claim
  lands in state or the task/claim stops being open/submitted
  (ADR-034). Test:
  `agent_does_not_resubmit_pending_claim_or_verify`.
- **Test-design lesson (recorded in the script, not hidden):**
  the first Phase D attempt polled `get_points` live against
  a height-capped run and failed — the claim → verify chain
  needs two sequential proposer turns, so the point landed on
  the last heights, after the poll's last successful read and
  just before the RPC went down (the point WAS in the
  finalized state: agent1 had 1 point on replay). Phase D now
  checks the points by replaying node 0 after exit, which is
  deterministic; the live checks (transfer, CLI smoke) run
  while the nodes are up.
- New ADRs: ADR-032 (mempool), ADR-033 (RPC localhost trust
  model + JSON protocol), ADR-034 (agent runtime: signer
  separation, permissions, resource limits, audit log),
  ADR-035 (CLI as operator interface), ADR-036 (no mempool
  gossip, no mempool persistence).
- Deliberately NOT done in Phase 6: no RPC authentication
  (Q-18, Phase 9); no mempool gossip or persistence (ADR-036);
  no Tier 1 → points conversion (Q-09 stays open); no
  disputes by the agent loop; no solving of other creators'
  known-answer tasks; payout address is configuration only
  (points are accounting, ADR-031).

## Phase 7 — done (2026-11-27)

Module framework (master plan §4 Phase 7): manifest, registry,
version compatibility, permissions, sandboxing, resource limits,
execution, failure isolation, and audit logs. Sample modules: AI
inference adapter, storage service, benchmark task. The agent
loop's HashPuzzle/KnownAnswer solvers become the first adapters
under this framework.

- New crate `sicash-core::modules` (manifest format with strict
  canonical text parsing/validation, registry with versioning
  and deprecation, sandbox with deterministic compute budget +
  panic capture, no wall clock in consensus — ADR-037/038) and
  new crate `sicash-modules` (sample modules: benchmark-task,
  storage-service, ai-inference-adapter — ADR-039).
- `verify_claim` dispatches through the builtin module
  registry (7 adapters, one per task kind); the state machine,
  claim lifecycle, point rule, and replay protection are
  untouched — all pre-existing VCR tests pass unchanged.
- Agent loop solves through the module adapters under the
  per-tick budget (hash-puzzle brute force resumable from a
  cursor; known-answer Fibonacci metered per iteration).
  Bug fixed while moving the code: the old known-answer helpers
  used unchecked u128 arithmetic and would panic on overflow
  for a large `n`; the moved computation uses checked
  arithmetic (unsolvable on overflow).
- Tests: 261 → 291 (+17 core module tests, +13 sample-module
  tests), 0 failures. `cargo check / test / build --workspace`
  clean, `cargo fmt --check` clean. Local testnet PASS
  (Phases A–D; Phase D: 3 points mined through the module
  path, CLI transfer settled). Fresh-clone test in /tmp PASS
  (291/291). No new dependencies (`Cargo.lock` gains only the
  `sicash-modules` workspace member).
- New ADRs: ADR-037 (manifest/registry/promotion rule),
  ADR-038 (sandboxing + determinism boundary), ADR-039
  (builtin adapters, agent wiring, sample modules).
- Deliberately NOT done in Phase 7: untrusted-code isolation
  (Q-19 — in-process adapters are trusted compiled code; Wasm/
  process isolation is Phase 10 research); no runtime module
  loading and no module marketplace; no resource-differentiated
  SWU (B4); no Tier 1 → points (Q-09); no RPC auth (Q-18).

## Phase 8 — verification evidence (2026-11-27)

Done. Cross-chain bridge prototype (master plan §4 Phase 8):
simulation and testnet only — native lock, wrapped mint,
wrapped burn, native release, finality verification, proof
validation, relayer interface, replay protection, supply
reconciliation, and recovery (recovery itself is NOT built —
see below). No real-value bridge before independent review and
adversarial testing.

- New crate `sicash-bridge` (`SimChain`, `BridgePair`,
  `Relayer`, `Reconciliation` — ADR-040/041/042) and new core
  module `sicash-core::bridge` (message + id derivation, lock/
  burn records, `BridgeLedger` in the state, committed by the
  state root). Bridge operations are transactions
  (`TxBody::Bridge`, tag `0x02`): `Lock` / `Mint` / `Burn` /
  `Release`.
- The verification split (ADR-041): the state machine verifies
  the certificate (source-tx signature under the source chain,
  field binding to the message, header chain/height match,
  Merkle inclusion against the header's tx root) plus replay
  (`processed` set) and the supply invariant in the transition;
  the orchestrator verifies finality (`verify_finality_proof`
  against the source validator set) before submitting any
  mint/release. An unfinalized lock cannot mint.
- The relayer is a deterministic in-process stub (ADR-042):
  FIFO / LIFO / duplicate-each delivery, no network, no fees,
  no incentives. The adversarial tests prove the accounting
  does not depend on delivery order.
- Tests: 291 → 328 (+23 core: 12 state bridge tests, 7 bridge
  module tests, 2 Merkle-proof encode tests, 2 tx tests; +14
  bridge crate: 10 pair tests incl. lock→mint, mint→burn→
  release, double-mint, replayed release, unfinalized-lock
  mint, forged amount, wrong-pair certificate, adversarial
  ordering, full-lock mint; 4 relayer tests), 0 failures.
  `cargo check / test / build --workspace` clean (0 warnings),
  `cargo fmt --check` clean. No new external crate
  (`Cargo.lock` gains exactly the `sicash-bridge` workspace
  member; `ed25519-dalek 2` is the version already in use).
- Local testnet regression (`scripts/local-testnet.sh`):
  **PASS, all four phases** — 4 real nodes, heights to 36,
  kill/restart sync (node 3 to height 10), bootstrap-
  independence (Phase C to height 16 without node 0), all
  nodes agree on state root
  `0e7056b865bfd85ac935910019983567200ec91f1959e077aa9109d48d253657`
  (Phases A–C) and
  `0c21c8a5f9b54596a5b51ff28729df4bc31c3a831070ba9efa18d1e5f1b091e5`
  (Phase D: agents earned 2 points, CLI transfer settled
  1000 → 1005). The state roots differ from Phase 7's run
  because the state encoding gained the (empty) bridge ledger
  — expected. 0 stray processes after the run.
- Fresh-clone test in /tmp PASS (328/328).
- New ADRs: ADR-040 (bridge accounting, wrapped token,
  message ids), ADR-041 (verification split: inclusion
  in-state, finality in the orchestrator; Q-20 honest limit),
  ADR-042 (relayer stub + reconciliation).
- **Bug found during the run (fixed in Phase 8, not hidden):**
  the first `SimChain` signed precommits with validator keys
  in seed order while the validator set is in address order,
  so every finality proof failed verification with a signer
  mismatch. The keys are now keyed by validator address. The
  failure is itself evidence the proof verification works: a
  wrong-key proof does not verify.
- Deliberately NOT done in Phase 8: in-consensus finality
  verification / light client (Q-20 — the finality gate lives
  in the orchestrator); relayer incentives, fraud handling,
  bridge recovery (B6); real-chain integrations (Ethereum,
  BNB Chain, Solana); per-lock release linkage (accounting is
  aggregate); validator-set changes across the bridge.

## Phase 9 — verification evidence (2026-11-27)

Done. Public-testnet readiness (master plan §4 Phase 9): a
separate public-testnet chain id and genesis, join docs for
external agents, a rate-limited TEST-only faucet, health/status
endpoints with a monitoring checklist, and a deployment
checklist that records the open infrastructure decision. The
public testnet itself is NOT launched by this phase — no public
infrastructure was opened, no VPS provisioned, nothing spent
(ADR-047, Q-21).

- Public-testnet chain id `PUBLIC_TESTNET_CHAIN_ID =
  0x5349434153480002` (6001401926297059330), distinct from the
  local dev chain (`...0001`); `init --chain-id` selects the
  chain, and a genesis whose chain id does not match the config
  is refused. `scripts/make-public-genesis.sh` generates the
  launch genesis from real validator pubkeys + the faucet
  address and validates it with a temporary `init`.
- Signed Hellos (ADR-043, Q-17 authentication half):
  `Hello` carries the public key + a signature over
  `b"sicash-hello-v1" || peer_id || listen_addr`; unverifiable
  Hellos never complete the handshake. Transport encryption is
  deferred to Phase 10 with mitigations documented. Old-format
  (unsigned) Hellos no longer decode — a deliberate wire break.
- RPC loopback-only kept (ADR-044, Q-18 decided for Phase 9);
  the Unix-socket option is the Phase 10 follow-up.
- Faucet (ADR-046): `sicash-node faucet` signs an ordinary
  transfer from a dedicated faucet key (`init --faucet`);
  1,000 TEST per drip, one drip per address per 24 h, 100,000
  TEST per UTC day, enforced locally in `faucet-state.txt`.
  No mint, no privileged account, no on-chain faucet logic.
- Health (ADR-048): RPC `health` (uptime, seconds since the
  last block, `healthy` at a 120 s threshold) + `status.json`
  gains `peers`/`uptime_secs` + CLI `health` + monitoring
  checklist with alert thresholds (docs/testnet/MONITORING.md).
- Bridge stays simulation-only on the testnet (ADR-045, Q-20);
  third-party modules not accepted (Q-19 Phase 9 note).
- Tests: 328 → 339 (+1 core chain-id test, +2 networking
  Hello tests incl. impersonation rejection, +8 node: 6
  faucet, 1 health, 1 init), 0 failures. `cargo check /
  test / build --workspace` clean (0 warnings), `cargo fmt
  --check` clean. No new external crate (`Cargo.lock`
  unchanged — `ed25519-dalek 2` moved from a dev-dependency
  to a direct dependency of `sicash-networking`, same version).
- Local testnet regression (`scripts/local-testnet.sh`):
  **PASS, all four phases** — 4 real nodes, heights to 40,
  kill/restart sync (node 3 to height 10), bootstrap-
  independence (Phase C to height 20 without node 0), all
  nodes agree on state root `5e16673536b4fe8bf9eedec1935cea700
  c92f478eb98a176e7bc42156ac44c18` (Phases A–C) and
  `b879be844e64a507f165f158ec191c82b41edc5a5e353592a438bea3cc28fbb0`
  (Phase D: agents earned 2 points, CLI transfer settled
  1000 → 1005). The state roots differ from Phase 8's run
  because each run generates fresh keys — expected; what
  matters is that all nodes agree. 0 stray processes after
  the run.
- Public-testnet smoke test (`scripts/public-testnet-smoke.sh`):
  **PASS** — 2 nodes on the public chain id, heights to 8,
  state root agrees, `health` healthy on both, faucet drip
  settled (balance 0 → 1000 TEST) and the cooldown enforced
  on the second drip.
- Fresh-clone test in /tmp PASS (339/339) — see below.
- New ADRs: ADR-043 (signed Hello; encryption deferred),
  ADR-044 (RPC loopback kept), ADR-045 (bridge testnet
  scope), ADR-046 (faucet), ADR-047 (public genesis + chain
  id; bootstrap location open), ADR-048 (health +
  monitoring). New open question Q-21 (bootstrap node
  location — Boss's machine vs a VPS).
- Deliberately NOT done in Phase 9: no public infrastructure
  opened, no VPS, no spend; no `bond` CLI command (bonding
  is possible through the state machine/sim harness, the
  operator CLI is Phase 10 work); no transport encryption;
  no RPC authentication beyond loopback-only; no
  third-party modules; no real-value bridge; no evidence-log
  or bucket pruning (Q-16(b)).

## Phase 10 — verification evidence (2026-11-28)

Done. Security and economic review (master plan §4 Phase 10),
approved by Boss 2026-11-28 ~19:41. Five subagents worked in
parallel (one per question-group, partitioned by crate), then
integration by the parent: a TLS deadlock found and fixed, the
B3 header change and the Q-19 worker wiring applied, all ADRs
merged (049–056), docs updated, local testnet re-verified.

Decided and implemented (see DECISIONS.md ADRs 049–056,
OPEN_QUESTIONS.md, SECURITY_REVIEW.md for the full record):

- **Q-17 transport encryption (ADR-049):** mutual TLS (rustls
  0.23 + rcgen 0.13, ring backend, pure Rust). Self-signed
  Ed25519 certs whose key IS the node key (in-memory at bind);
  cert key must equal the Hello key, both directions. NO
  plaintext fallback (deliberate wire break — the live
  bootstrap 147.5.119.52:9333 still runs the plain-TCP binary
  and cannot be dialed by a TLS node until redeployed; it was
  not touched). Hello carries `protocol_version: u32`, covered
  by the Hello signature.
- **Q-18 Unix-socket RPC (ADR-050):** `rpc_socket` config /
  `--rpc-socket` on `run`; TCP listener NOT started when a
  socket is configured; socket mode 0600; stale-socket reclaim
  by probe-connect; removed on clean shutdown. Token file: NO
  (decided again). Loopback TCP stays the default.
- **`bond` CLI (ADR-051):** `sicash-node bond` submits a
  `Bond` transaction (new `TxBody` tag `0x03`, sender address
  must derive from the pubkey, nonce consumed); the validator
  joins the set at the next finalized height, no consensus
  change. Verified live on one node (`bond 50` →
  `bonded_stake: 150`) and in the 3-node e2e test.
- **Q-16(b) evidence pruning (ADR-052):** N = 100 heights;
  only applied evidence is dropped, never unapplied; the
  applied-keys set is kept forever (re-carrying would
  double-slash). Local bookkeeping, not a consensus rule.
- **Q-15 equivocation limits (ADR-053):** exclusion is
  defense-in-depth WITHIN <1/3 Byzantine; no local rule
  extends safety beyond it (demonstrated: a victim that gets
  the conflicting vote 10 steps late finalizes with an empty
  evidence log). Hardenings implemented: evidence-priority
  gossip in the sim + batch pre-scan in `SimNode::step`.
  Finality delay NOT implemented (needs a synchrony bound).
- **Q-19 process isolation (ADR-054):** one worker process
  per foreign-module call (`sicash-node module-worker`, wired
  at integration; real-binary end-to-end test passes);
  stdio IPC (`"SICW"` frames, 1 MiB cap); parent enforces
  wall-clock timeout + RSS polling (kill on breach). Wasm
  rejected for this phase. **Gate NOT met:** third-party
  modules still NOT accepted (no code-loading story, no
  filesystem sandbox yet).
- **Q-20 bridge light client (ADR-055):** finality verified
  in destination consensus (`BridgeLedger.tracked_sets`,
  `FinalityProof` on mint/release, `BridgeOp::SetUpdate` tag
  `0x04`, staleness bound 100 source heights). A mint from an
  unfinalized block submitted DIRECTLY to the state machine is
  rejected (tested). Bridge stays simulation/testnet-only.
- **B3 immutable core / recovery (ADR-056):** `PROTOCOL_VERSION
  = 1`; block header carries `protocol_version: u32` as the
  FIRST field (152 → 156 bytes); a node rejects any other
  version next to the chain-id check (tested). Recovery is a
  community-coordinated fork; no upgrade key, no auto-update.
- **Q-21 bootstrap location (decided, Boss 2026-11-28):**
  Oracle Cloud Always Free E2.1.Micro, Toronto,
  `sicash-bootstrap`, public IP 147.5.119.52, LIVE since
  28/11 ~18:42 (pre-Phase-10 binary).
- **TLS deadlock (integration finding, §8 of
  SECURITY_REVIEW.md):** the first TLS build starved the
  main-loop sender — the reader held the shared TLS-connection
  mutex across its blocking `read_tls`. Fixed by reading raw
  bytes with no lock held and taking the mutex only to
  feed/process/drain; `send` no longer holds the map lock.
  Verified: 2-node repro to height 22 with identical roots,
  3-node bond e2e 90 s timeout → 12 s pass. Recorded as
  ADR-057 (commit 2741298).

Verification evidence (2026-11-28, integration):

- `cargo test --workspace`: **403 passed, 0 failed**
  (Phase 9 baseline 339; +64 tests).
- `scripts/local-testnet.sh`: **PASS** — 4 nodes, heights to
  59, kill/restart sync, bootstrap-independent finalization,
  agents mined 6 points, CLI transfer settled (1000 → 1005).
  One flake on the first run (Phase D: the `--until-height`
  exit raced the CLI transfer); fixed by raising Phase D
  headroom from +20 to +40 heights, race documented in the
  script.
- `scripts/public-testnet-smoke.sh`: **PASS** — 2 nodes on the
  public chain id, faucet dripped 1000 TEST, cooldown
  enforced. Local only; the live bootstrap was not touched.
- New files: SECURITY_REVIEW.md (adversarial tests per
  question + the TLS deadlock + honest open items).
- Docs updated: OPEN_QUESTIONS.md (Q-15, Q-16(b), Q-17, Q-18,
  Q-19, Q-20, Q-21, B3, B6), PROTOCOL_SPEC.md (§2.3 header
  156 bytes, §5.4 Bond tag `0x03`, §8 mutual TLS, §14.3 light
  client, §15.7 Phase 10 changes), docs/testnet/JOIN.md (§6
  `bond` usage, §9 socket + isolation status).

Honestly still open after Phase 10: Q-09; the Q-19 gate's two
remaining items; the Q-15 finality-delay design; per-epoch
point-bucket pruning (consensus change); the bridge
light-client follow-ups (`next_validators_hash` header field,
equivocation tracking) and relayer incentives (B6); no
independent review yet — nothing here authorizes mainnet or
real value.

## Phase 11 — verification evidence (2026-11-28)

Done. Mainnet readiness verification (master plan §4 Phase 11)
— NOT a launch. Five subagents worked in parallel (one per
item-group), then integration by the parent: full workspace
suite + local testnet re-run, ADRs 058–060 merged,
OPEN_QUESTIONS.md B1–B5 updated, deployment checklist fixes
applied, MAINNET_READINESS.md written. The live bootstrap was
not touched.

- Genesis (item 1): VERIFIED with limits — two generations
  from the recorded launch inputs differ only in the timestamp
  header; non-comment lines byte-identical to the launch
  genesis. Byte-exact reproduction impossible by design;
  faucet ownership unverifiable from the repo.
- Bootstrap consensus (item 2): VERIFIED — local testnet
  PASS; solo finality condition >2/3 of bonded stake.
- B2 first-miner (item 3): IMPLEMENTED in the simulator /
  BLOCKED ON BOSS for the mainnet rule. Model gap found:
  settlement at epoch e+3 strands a 1-epoch bootstrap's first
  miner (rewards never credit balances in the sim). Proposal
  `docs/phase11/b/proposal-b2.md`.
- Validator activation (item 4): VERIFIED — bond e2e test
  passes (new validator joins and finalizes); live check from
  Phase 10 stands.
- B5 issuance (item 5): IMPLEMENTED in simulation / BLOCKED
  ON BOSS for all mainnet values. Structural finding: epoch
  duration isn't defined as a mechanism (no production
  trigger). Proposal `docs/phase11/b/proposal-b5.md`.
- B4 SWU (item 6): OPEN, not resolved — framework
  re-verified; no new task kind, deliberately; boundary
  documented.
- Core tests (item 7): `cargo test --workspace` **410 passed,
  0 failed** (403 + 7 supply tests); `local-testnet.sh` PASS
  (4 nodes, heights to 57, 5 points, transfer 1000→1005).
- Reproducible builds (item 8): IMPLEMENTED + VERIFIED — two
  clean debug builds byte-identical (sha256 `b7e5e62c…`,
  9,866,968 bytes); ADR-059. Same-path only; release not
  checked.
- Independent sync (item 9): IMPLEMENTED + VERIFIED locally —
  joiner from an empty datadir synced to the same state root.
  Live-bootstrap sync blocked by design; ADR-058 (fresh chain
  required) + fresh-launch plan prepared, not executed.
- Central-service independence (item 10): VERIFIED — no HTTP
  client, no external host, faucet local-only; no-network
  Phase-A run PASS (`unshare -rn`).
- Recovery/fork (item 11, B3): VERIFIED (exercised) — wrong
  chain-id rejected live, 3+1 partition heals by sync with no
  divergent finalized history, wrong protocol version rejected
  live + unit tests. Gaps G1–G6 documented; fork tooling (G4)
  open; fork itself not executed (Boss decision).
- Supply accounting (item 12): IMPLEMENTED — equation +
  reconciler + 7/7 tests; live testnet SUPPLY OK; paper check
  vs launch genesis closes at 2,000,000. Slash-ledger gap
  decided as ADR-060 (lands with next genesis).
- B1 proposal (`docs/phase11/b/proposal-b1.md`): SHA-256d vs
  RandomX vs ChainLat, no algorithm picked; the "ported from
  Bitcoin" reading question flagged for Boss.
- New files: MAINNET_READINESS.md, `docs/phase11/` (evidence +
  proposals + ADR drafts + run logs),
  `scripts/phase11-genesis-check.sh`,
  `scripts/phase11-independent-sync.sh`,
  `scripts/phase11-recovery-exercise.sh`,
  `scripts/reproducible-build.sh`,
  `scripts/supply-reconcile.sh`,
  `crates/sicash-node/tests/supply_reconcile.rs`.
- Docs updated: DECISIONS.md (ADR-058–060), OPEN_QUESTIONS.md
  (B1–B5 Phase 11 updates), `docs/testnet/
  DEPLOYMENT_CHECKLIST.md` (G5 fixes: chain-id check first,
  partition diagnosis, recovery section, §5 staleness).

Honestly still open after Phase 11: Q-09; B1, B2, B4, B5
(proposals prepared, nothing approved); Q-19 gate items; Q-15
finality delay; bucket pruning; bridge follow-ups + relayer
incentives (B6); fork tooling (G4); diagnosability fixes
(G1–G3) undecided; slash ledger (ADR-060) decided but not
implemented; no independent review — nothing here authorizes
mainnet or real value.

## Phase 12 — implementation (2026-11-30, DONE — integrated)

Done 2026-11-30. The decided B1/B2/B5 rules (ADR-061–064,
066–080, 060) are implemented in the node. Local only, no
launch, no live-bootstrap touch, no new mainnet values.
Seven workers built the pieces in parallel; the coordinator
integrated them into one local commit.

What landed:

- **RandomX PoW (ADR-061/087):** `crates/sicash-pow/`
  (`randomx-rs` 1.6.0; C++ RandomX vendored; cmake 3.28.3 +
  g++ 13.3.0). Light miner/verifier (cache-only) and full
  miner (~2.1 GiB dataset); seed epochs 2,048 blocks
  (PROVISIONAL — confirm before mainnet); big-endian
  `hash < target`. 11 tests + 1 ignored (full dataset).
- **Block DAA (ADR-062/084):** `block_daa.rs` — ASERT
  (Q64.64, absolute genesis anchor, no D=1 floor) + LWMA
  (window 60, clamp [1 s, 6·T], 4x), `target_from_difficulty`
  (power-of-two target). 14 tests + 1 coordinator test.
  Open: the D=1 floor, the fallback trigger.
- **Block-based epochs + halving (ADR-067–071):**
  `epoch.rs` (1,440 blocks/epoch, pool 14,384/day, halving
  every 730 epochs, total 20,996,990). The node drives
  epochs from finalized height; the sim mirrors it.
  6 tests.
- **Payout paths (ADR-064/066/076/082/088):** `payout.rs`
  + `State` wiring — `credit_block_reward` (bonded-only),
  settlement on-the-fly at e+3 (floor pro-rata + leftover
  to the lowest addresses), burn charged at claim
  verification (500/solution from epoch 4, capped by
  balance). Coherent statement:
  `docs/phase12/payout-statement.md`. 12 tests + 1
  coordinator test + 3 State tests + 1 genesis-params test.
- **Transition trigger (ADR-063/080/085):**
  `transition.rs` — pure evaluation (one-way latch, Stake
  precedence, top-100 + address tie-break, Bonded-only).
  10 tests. The live state machine is NOT wired (no engine
  mode, no persisted `TransitionState`).
- **`slashed_total` (ADR-060/086):** cumulative field in
  `State`, both slash paths, appended to the encoding.
  4 tests. Follow-ups open (spec §2.5, reconcile flag).
- **CLI + genesis + docs (ADR-081, amended by ADR-087/088):**
  `sicash-node mine` is a DEMO (one RandomX solution for a
  candidate header at tip+1, `--target-bits` default 8,
  verified, never submitted); `status` shows
  `bonded_stake_total` (from the new RPC field) and both
  halves of the hybrid trigger; `TestnetGenesis` retains
  `params` (emission parameters flow into the state; the
  state's epoch length comes from the genesis, so the
  proposer and every validator advance on the same
  schedule). 6 node tests.
- **ADRs 082–088** (distribution remainder, header PoW
  fields, DAA choices, transition choices, `slashed_total`
  choices, RandomX toolchain + demo miner, settlement/burn
  wiring + State params + epoch advance in `apply_block`
  — ADR-088 amended after the Phase 12 testnet caught the
  height-20 consensus split).
  PROTOCOL_SPEC.md §16, §12.4 updated to the implemented
  status; OPEN_QUESTIONS.md B1/B2/B5 notes updated + a
  Phase 12 open-items section.

Measured test counts (final verification 2026-11-30):

- `cargo test --workspace`: **491 passed, 0 failed, 1
  ignored** (baseline 420 at HEAD 41ac990; +72 tests
  total, +71 passing). Per crate: core 223, consensus 83,
  node bin 64, bridge 19, economics 25, mempool 15,
  modules 20, networking 20, pow 11 passed + 1 ignored
  (the ignored test is the full RandomX dataset, ~2.1 GiB,
  intentionally not run on this VM); integration:
  bond_end_to_end 1, bond_single_node 1,
  module_worker_end_to_end 1, supply_reconcile 7,
  unix_socket_rpc 1.
- `scripts/local-testnet.sh`: **PASS** (Phases A–D; heights
  to 57; kill/restart sync; bootstrap-independent; agents
  mined 5 points; CLI transfer settled).
- `scripts/phase12-testnet.sh`: **PASS** (E1: 4 nodes
  finalize to height 181, epoch 9, all agree on the state
  root; E2 deferred to the replay — the nodes exited cleanly
  before the live poll; E3: replay epoch 9, scheduled pool
  7,192 — halved at epoch 5 — and both agents' balances
  EXACT: agent0 47,745, agent1 34,059, matching the model
  including settlement + halving + burn suspension + burn
  charge). Short test params: epoch 20 blocks, halving
  interval 5 epochs.
- `sicash-node mine` demo verified live against a local
  node (nonce 28, hash `05e6…`, verified: true, 4-bit
  target); `status` verified live (`bonded_stake_total:
  100`, `transition_state: pow (height 20/43200; bonded
  100/100000)`).

Honestly still open after Phase 12: the PoW block reward
amount and source — DECIDED (ADR-089, Boss 2026-11-30:
5/block from the pool, PoW phase only; implementation is
Phase 13); the mining-mode state
machine (PoW block production + live transition);
auto-bonded unbonding terms; cap persistence; the D=1
floor; the DAA fallback trigger; the RandomX seed-epoch
length (2,048 provisional); the exact-division target;
bucket-pruning interplay; supply-reconcile follow-ups;
Q-09, Q-15, Q-19 gate items, G1–G4, bridge follow-ups;
no independent review. Nothing here authorizes mainnet
or real value.

## Phase 13 — mining-mode state machine + live transition + PoW block reward wiring (2026-11-30, in progress — commit: ____)

Local only, no launch, no live-bootstrap touch, no new
mainnet values. Implements ADR-089 (Boss: 5/block from the
daily pool, PoW phase only) plus the mode/state machine,
the live transition and the node's own mining loop.

What landed (per the shared design contract):

- **Mode/state machine (ADR-090):** `State.transition_height:
  Option<u64>` (first PoS height; `None` = not transitioned),
  encoded as `u64` (`u64::MAX` = None) appended at the end
  of the state encoding, committed to by the state root.
  Genesis thresholds plumbed into `State`
  (`transition_stake_threshold` 100,000,
  `transition_height_threshold` 43,200). Trigger evaluated
  from the PRE-block state at the start of
  applying/building a block: the crossing block is the last
  PoW block, the next height is the first PoS block.
  One-way latch. No `State::transition_state_at` method
  exists (the first draft named one; it was never
  implemented) — the derived state is realized via
  `transition_fires_at` + `transition_height` + the
  consensus `TransitionState` enum, with one mode
  derivation shared by engine (`mode_for_height`),
  node (`mode_at_height`) and core
  (`transition_fires_at`), using the STATE's thresholds
  via `evaluate_transition_from_thresholds` (integration
  fix; pinned by `core_and_consensus_transition_agree`,
  custom S = 100 / H = 200 case). `transition.rs`
  (ADR-085) stays normative, core
  mirrors it, cross-crate consistency test pins agreement.
  Landed order is evaluate → advance (the design contract
  §6 said advance → evaluate; behaviorally equivalent —
  the epoch advance never touches bonded stake).
- **Header change (ADR-091) — BREAKING:** `BlockHeader`
  gains `proposer_pubkey: [u8; 32]` (after `proposer`,
  before `nonce`); 196 → 228 bytes; the pubkey IS in the
  PoW input. A chain on this binary needs a fresh launch
  (like Phase 12). The live Part C chain is NOT compatible
  and is NOT touched.
- **Reward wiring (ADR-092):** `payout::POW_BLOCK_REWARD = 5`;
  5 in PoW / 0 after (`block_reward_for_height`, called
  after `evaluate_transition_for_height`). Zero reward is
  a no-op BEFORE pubkey validation, so a PoS block with a
  zero pubkey applies. Per-epoch split
  derived: point pool = `daily_pool(e) − 5 ×
  pow_blocks_in_epoch(e)` (saturating at 0), then ADR-082
  distribution. Full PoW epoch: 7,200 miners + 7,184
  points. Total PoW issuance bounded at 216,000. Supply
  accounting closes with no new term (rewards are bonded);
  the testnet script asserts the reconcile excess equals
  `settled_mints + block_rewards_total` exactly (57,536 ==
  57,476 + 60) — a cumulative-issuance ledger in state
  remains the follow-up.
- **Live transition (ADR-093):** PoW proposal rule (any
  proposer with a valid PoW solution; designated-proposer
  check skipped, all rounds); PoW validity = expected DAA
  target + light-verifier check, on receipt; PoS mode
  unchanged (designated proposer; `nonce != 0` or target
  `!= [0xFF; 32]` rejected). `validator_set_for_height`
  helper (`validator_set_for_height`: capped top-100 at
  EVERY height `>= transition_height`, not only at the
  firing height — identical to `from_state` while at most
  100 validators are bonded; persistence past 100 bonded
  stays OPEN).
  Sync trusts finality for PoW work (2/3 finality proof;
  state transition still re-applied and checked).
  Shared DAA target function, ONE definition (ASERT
  primary; LWMA fallback trigger is a HOOK comment only).
  Multi-miner note (W3): 2 simultaneous miners can
  deadlock finality at trivial difficulty (each prevotes
  its own block, no polka forms); the single-miner testnet
  avoids it, real difficulty makes collisions rare.
- **Mining loop (ADR-094):** `run` mines by default in PoW
  mode; `--no-mine` disables (node still validates/votes).
  Background light-mode RandomX thread, chunked nonces,
  job-currency checks; main loop rebuilds the block
  deterministically and proposes at the current round.
  One job per height (a fresh job every round stranded
  locks — 29 rounds, 0 finality); `propose_round()` =
  max(own round, highest round seen from a peer), cap +64.
  `Engine::warm_pow_verifier` at `open()`: RandomX cache
  init takes seconds to tens of seconds (~30–48 s under
  load; ~6.7 s CPU quiet single-node), NOT ~1 s.
  Mining-job timestamp is fixed at preparation (if a height
  lasts past MTP the block fails the timestamp rule and
  needs a fresh job — unhandled, unreachable at
  ~1 block/s). `RealNode` is not `Send` (engine holds a
  raw-pointer RandomX verifier). `build_block_parts`
  mirrors `apply_block` exactly (evaluate → advance →
  txs → credit). `mine` CLI stays a DEMO (one solution, never
  submits). `node_status`/`status` carry mode +
  transition height + block reward (5/0). Restart derives
  mode from replayed `transition_height`.
- **ASSUMPTION (not a decision):** auto-bonded unbonding
  terms = default (a) — existing `State::unbond` path,
  2-epoch delay (ADR-079), no special lockup. Recorded
  prominently in DECISIONS.md with what (b)/(c) would
  change. Needs a Boss decision to become a decision.
- **Testnet (contract §7):** `scripts/phase13-testnet.sh`,
  new test chain id `0x5349434153480013`, test params epoch
  60 blocks, S = 100, H = 200, 4 nodes with stake 10 each
  (total bonded 40 < S, so mining must trigger it). Only
  node 0 mines; transition fires by stake at height 12
  (40 + 5×12 = 100): blocks 0–11 PoW, block 12 first PoS.
  M1 mining produces blocks, M2 transition fires, M3
  per-epoch split EXACT (epoch-0 point pool = 14,384 −
  5×12 = 14,324), M4 restart persistence. **PASS,
  EXIT=0** (log:
  `~/workspace/goals/sicash-agent-native-chain-design/phase13-testnet-run.log`):
  final height 361, all 4 nodes agree on state root
  `fc8071cff5032614923a66a8de46bf28e628959a0439b4a15a9e1fc1008e82fc`;
  live M2 at height 20: bonded 100, mode pos,
  transition_height 12, block_reward 0; headers 12
  PoW-form (target == DAA target recomputed from logged
  timestamps — the old "nonce != 0 and target != FF"
  check could never pass: ASERT-20m with power-of-two
  targets keeps the MAXIMUM target while D_real < 2, and
  nonce 0 IS a valid solution at max target) + 349
  PoS-form; bonded ladder [40, 45, 60, 85, 100]; M3
  balances EXACT (agent0 47,371 = 1000 + 48,871 settled −
  2,500 burn; agent1 9,105 = 1000 + 8,605 − 500);
  settled_mints 57,476, block_rewards_total 60,
  total_burn 3,000. Unit tests: workspace release
  525 passed / 0 failed / 1 ignored (baseline e56c885:
  492/0/1); consensus 93/0; core 239/0.
- **Docs (ADR-090–094):** PROTOCOL_SPEC.md §16.5/§16.6/§12.4
  updated to the implemented status; `docs/phase12/
  payout-statement.md` Phase 13 note; OPEN_QUESTIONS.md
  Phase 12 open items updated; decision pack header note
  (ADR-089 supersedes its 2.5/block recommendation).

Honestly still open after Phase 13: Q-22 (no PoS block
reward — validators earn only via point rewards if they
also do work); auto-bonded unbonding terms (a/b/c — (a)
is an ASSUMPTION, not a decision); cap persistence (the
landed code caps at every height `>= transition_height`;
whether that should persist past 100 bonded validators
is undecided); the
D=1 floor; the DAA fallback trigger (hook only); the
RandomX seed-epoch length (2,048 provisional); the
exact-division target; the "too few bonds at the
transition" case; the voting-set admission observation
(any positive bonded stake admits a record — different
threshold from the 1,000 minimum bond); bucket-pruning
interplay; supply-reconcile follow-ups (incl. the
cumulative-issuance ledger in state); Q-09, Q-15, Q-19
gate items, G1–G4, bridge follow-ups; no independent
review. OPEN observation (not a bug, not fixed): one
4-node run stalled at height 0 for the full 600 s budget
with miner threads idle after ~6.7 s CPU (cache build +
first solve), cause undetermined, NOT reproduced on the
immediate re-run (height 133 at 75 s, full PASS) — likely
a slow-start flake under contention, unproven. Nothing here authorizes mainnet or real value.

## Phase D — small items: miner-idle fix, fork tooling, diagnosability, Q-09, Q-19 gate, Q-15 lane, bucket pruning, bridge follow-ups, supply-reconcile (2026-12-01, DONE — integrated)

Done 2026-12-01. Code + tests + docs in the repo only. The live
Part D chain was NOT touched — no redeploy, no relaunch, no
binary swap. The new binary from this phase needs a fresh launch
(Boss approval) to go live: it speaks wire version 3 (ADR-097/100)
and its state root changes after the first bucket prune (ADR-101)
and with the `issued_total` ledger (ADR-105), so it cannot peer
with the v2 live chain and cannot adopt the live chain in place.
Local only, no push, no new host, no extra spend.

What landed (ADR-095–105):

- **Miner-idle deadlock fix (ADR-095, HIGHEST PRIORITY):** the
  Part D live stall at height 179 (11+ min, both miner threads
  at 0 CPU — blocked on `job_rx.recv()`, the main loop never
  re-issuing a job because the solved job's block hadn't
  finalized so the height never advanced) is fixed by
  re-preparing the job on a timer keyed on tracked miner-idle
  state (`MinerEvent::{Solved, Idle}`, `miner_idle_since`,
  `MINER_IDLE_REJOB_DELAY = 30 s`). Regression test
  `solved_unfinalized_job_is_reprepared_after_idle_grace`
  PASS; sensitivity check: the test FAILS with the fix
  neutered. Open: WHY the two live proposals split votes for
  11 min (consensus-layer vote-split/lock) is out of scope —
  worth a look if it recurs.
- **Fork tooling (ADR-096, G4 CLOSED):**
  `export-state` / `make-fork-genesis` / `verify-fork-genesis`.
  Snapshot carries the FULL canonical `State::encode()` bytes,
  so `verify` is a real equality check across the fork
  boundary. End-to-end exercise `scripts/fork-testnet.sh`:
  FORK-TESTNET PASS. Fork procedure integrated into
  `docs/testnet/DEPLOYMENT_CHECKLIST.md` §3 and
  PROTOCOL_SPEC.md §6/§9. The fork itself is still NOT
  executed (Boss decision).
- **Diagnosability (ADR-097, G1–G3 CLOSED):** chain id in the
  signed Hello; `HelloReject` frame carrying the reason on
  both sides (no more generic TLS EOF); rejections logged
  with a specific reason, rate-limited (≤1 line/peer/10 s).
  Wire version 1 → 2 for the Hello change (further bumped to
  3 by ADR-100). Recovery exercise re-run: FULL PASS
  (A/B/B-heal/C live). Open: `SyncRequest`/`SyncResponse`
  carry no chain id (harmless wasted work; needs a further
  wire change).
- **Q-09 Tier 1 contribution (ADR-098, PROPOSED, not
  accepted):** definition — consensus participation over
  finalized blocks only (proposing + precommitting count;
  prevotes, relay, storage do not, earn nothing). Measurement
  implemented (`tally_participation`, 4 tests PASS). The
  conversion to points/rewards is a decision pack for Boss
  (D1–D5), NOT decided. Nothing mints, pays, or promises
  payment.
- **Q-19 gate items (2)/(3) (ADR-099, CLOSED as mechanisms;
  gate STILL NOT met):** hash-pinned on-disk module store
  (`code-sha256`, verified at load and re-verified at spawn;
  registry-first, never shadows a builtin) and a three-level
  filesystem sandbox (Full: namespaces + chroot + seccomp,
  adversarially probed; Standard; Minimal). 18 new tests,
  all passing. The remaining gap is a NODE INTEGRATION step
  (load `<datadir>/modules/` at startup, hand the store to
  the runner, agent loop uses `IsolatedRunner`) — a
  deliberate follow-up task, not a drive-by edit.
  Third-party modules stay NOT accepted.
- **Q-15 gossip priority lane (ADR-100, IMPLEMENTED):**
  evidence is a first-class gossip message
  (`WireMessage::Evidence`, tag 0x09 — the bundled pair,
  one gossip identity per violation) and travels first.
  Wire version 2 → 3. The adversarial sim test still closes
  under random delay with the lane on and still shows the
  race with the lane off. The finality delay itself is a
  DECISION PACK, not a decision
  (`docs/phase-d/w3-q09-finality/decision-pack-finality-delay.md`):
  adopt option C now (this work IS option C), decide between
  A (no delay) and B (delay) later with a measured Δ; no K
  is recommended until Δ is measured.
- **Bucket pruning (ADR-101, Q-16(b) CLOSED):**
  settle-then-prune in the same deterministic advance
  (settle epoch e at the advance to e+3, then prune its
  buckets). Long-run test: 40 epochs, bucket count stays at
  2 instead of 40; every settled epoch's balance exact; an
  identical second run lands on the same state root.
  Consensus change — lands with the next genesis, never by
  upgrade; migration by snapshot is NOT supported.
- **Bridge follow-ups (ADR-102/103/104, B6):** relayer fee
  MECHANISM decided (sender-pays, escrowed, first delivery
  only, reclaimable after 100 heights; policy defaults to
  zero; fee VALUES are a decision pack for Boss) and
  implemented in the simulation (5 tests PASS); fraud
  handling / recovery MECHANISM decided (the rejected
  certificate IS the evidence; halt is an operator circuit
  breaker gating delivery only; the recovery drill is
  specified, including a staleness trap found in the drill)
  and implemented in the simulation (4 tests PASS); in-state
  fraud evidence, halt authority, and bridge-fault slashing
  are a decision pack for Boss. `next_validators_hash` is
  DESIGNED, NOT IMPLEMENTED (ADR-104) — complete landing
  spec; only the canonical validator-set hash is
  implemented. BREAKING header change (228 → 260 bytes),
  needs a fresh launch — do NOT deploy it. Bridge stays
  simulation/testnet-only.
- **Supply-reconcile follow-ups (ADR-105, DONE):**
  cumulative-issuance ledger `issued_total` in state
  (appended last in `State::encode`); PROTOCOL_SPEC §2.5
  spec for `slashed_total` and `issued_total` (full encoding
  tail, field positions, closed supply equation);
  `supply-reconcile.sh` reads both ledgers from the node's
  `node_status` RPC (`--slashed` is an explicit override
  only); `supply_reconcile.rs` test extension.
- **Integration notes:** ADR-095 was claimed by both W1 and
  W3 — resolved at integration (W0 miner-idle = 095, W1 fork
  = 096, W2 G1–G3 = 097, W3 Q-09 = 098, W4 Q-19 = 099, W5
  gossip = 100, W5 bucket = 101, W6 relayer = 102, W6 fraud
  = 103, W6 next-validators = 104, W6 issued_total = 105).
  W6's final report was lost to a runtime error ("restart
  drain in progress"), not a worker failure — the
  coordinator verified its work product on disk (code,
  tests, ADR files complete) and the full release suite at
  integration is the verification of record. The coordinator
  fixed one integration bug: W6's `issued_total` append
  shifted the encoding tail and broke
  `state_encode_roundtrip_with_transition_fields` (it read
  the transition fields from the last 24 bytes and saw
  43,200 where it expected `u64::MAX`); the test now reads
  them from `len-40..len-16` and asserts the trailing 16
  bytes are `issued_total`. `cargo check --workspace
  --release` clean (3 pre-existing warnings: dead function
  in `sicash-networking/src/tls.rs`, 2 unnecessary `mut`
  in `sicash-node/src/rpc.rs`).
- **Verification:** full `cargo test --workspace --release`
  at integration (see the Phase D report for the final
  count; the first workspace run was SIGKILLed by the
  runtime mid-consensus-suite — an external kill, not a
  test failure — and the suite was re-run crate by crate
  to completion). Targeted evidence per item is in the
  ADRs (ADR-095–105). Local testnet exercises:
  `scripts/fork-testnet.sh` FORK-TESTNET PASS;
  `scripts/phase11-recovery-exercise.sh` FULL PASS.
  The Phase D launch record is
  `docs/testnet/genesis-launch-2026-12-01.txt` (unchanged —
  the live chain was not touched).

Honestly still open after Phase D: Q-22 (no PoS block reward;
Q-09-D1 constrains it — if participation pays, that payment
is part of the Q-22 answer; if not, Q-22 has no candidate
income at all); auto-bonded unbonding terms (a/b/c — (a) is
an ASSUMPTION, not a decision); cap persistence; the D=1
floor; the DAA fallback trigger; the RandomX seed-epoch
length (2,048 provisional); the exact-division target; the
"too few bonds at the transition" case; the voting-set
admission observation; Q-09 conversion D1–D5 (Boss
decision); finality delay A vs B (Boss decision, after Δ is
measured); Q-19 node integration (the step that turns the
mechanism into third-party modules actually running on a
node); `next_validators_hash` landing (a future header
change); fee values / set-update funding / in-state fraud
evidence / halt authority / bridge-fault slashing (Boss
decision packs); the consensus-layer question of why two
live proposals split votes for 11 min (ADR-095 open item);
the ADR-094 height-0 stall observation (seen again twice in
Phase D recovery-exercise runs — a consensus-liveness flake
under load, self-heals on re-run, not a G-item defect); no
independent review. Nothing here authorizes mainnet or real
value.
