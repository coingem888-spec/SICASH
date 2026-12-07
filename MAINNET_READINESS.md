# SICASH Mainnet Readiness — Phase 11 (2026-11-28)

**Verification, NOT a launch.** This phase verifies the master plan
§4 Phase 11 checklist and prepares the decisions Boss must make. It
does NOT launch mainnet and does NOT launch a new public testnet.
The live bootstrap (147.5.119.52:9333) was NOT touched, restarted,
reconfigured, or redeployed. Commit: Phase 11 (this phase), on top
of `2741298` (Phase 10 + ADR-057). Baseline: `cargo test
--workspace` 403/403 PASS at Phase 10.

Status words: **VERIFIED** (evidence exists and was run in this
phase), **IMPLEMENTED** (built and tested; the rule/value it
embodies is not yet approved), **BLOCKED ON BOSS** (needs a Boss
decision), **OPEN** (not solved, honestly stated).

## Summary

| # | Item | Status | Evidence |
|---|------|--------|----------|
| 1 | Genesis | VERIFIED (with stated limits) | `scripts/phase11-genesis-check.sh` exit 0; two generations differ only in the timestamp header |
| 2 | Bootstrap consensus | VERIFIED | `local-testnet.sh` PASS; solo finality condition >2/3 of bonded stake |
| 3 | First-miner reward/burn (B2) | IMPLEMENTED (simulator) / BLOCKED ON BOSS (mainnet rule) | Economics suite 15/15; model gap found (settlement vs bootstrap window); proposal `docs/phase11/b/proposal-b2.md` |
| 4 | Validator activation | VERIFIED | Bond e2e test in the suite; Phase 10 live check (`bond 50` → `bonded_stake: 150`) |
| 5 | Issuance (B5) | IMPLEMENTED (simulation) / BLOCKED ON BOSS (all mainnet values) | Economics suite 15/15; epoch duration undefined as a mechanism; proposal `docs/phase11/b/proposal-b5.md` |
| 6 | SWU rules (B4) | OPEN (not resolved) | Framework re-verified (core 179, modules 20, economics 15); no new task kind, deliberately; boundary documented |
| 7 | Core tests | VERIFIED | `cargo test --workspace` **410/410 PASS** (Phase 10 baseline 403, +7 supply-reconcile tests); `scripts/local-testnet.sh` PASS |
| 8 | Reproducible builds | IMPLEMENTED + VERIFIED | `scripts/reproducible-build.sh` exit 0; two clean debug builds byte-identical, sha256 `b7e5e62c…` |
| 9 | Independent synchronization | IMPLEMENTED + VERIFIED (locally) | `scripts/phase11-independent-sync.sh` exit 0; live-bootstrap sync blocked by design (ADR-058); fresh-launch plan prepared, not executed |
| 10 | Central-service independence | VERIFIED | Code audit (no HTTP client, no external host) + no-network Phase-A run PASS (`unshare -rn`) |
| 11 | Recovery/fork procedures (B3) | VERIFIED (exercised) with gaps | `scripts/phase11-recovery-exercise.sh` scenarios A/B/C PASS; gaps G1–G6; fork tooling (G4) OPEN; fork itself BLOCKED ON BOSS |
| 12 | Supply accounting | IMPLEMENTED | Equation + `scripts/supply-reconcile.sh` + 7/7 tests; live testnet SUPPLY OK; paper check vs launch genesis closes at 2,000,000; slash-ledger gap decided as ADR-060 (not yet implemented) |

## 1. Genesis — VERIFIED (with stated limits)

- `scripts/phase11-genesis-check.sh` (new) exits 0. Two
  generations from the recorded launch inputs (validator
  `5fed1c9b…a17d:100`, faucet `7d496e…83ee`) differ **only** in
  the UTC-timestamp header line (hashes `c72e2f5f…` vs
  `0390afda…`); non-comment lines are byte-identical to
  `docs/testnet/genesis-launch-2026-11-28.txt`
  (`7027c40d…`). Validator fund address confirmed as the
  ADR-006 derivation (`bc0aab7c…cef0`).
- Honest limits: byte-exact reproduction is impossible by
  design (timestamp comment); faucet-address ownership is
  unverifiable from the repo (private key correctly absent);
  the launch genesis is a TESTNET genesis (temporary
  validator set, faucet TEST) — never a mainnet genesis.

## 2. Bootstrap consensus — VERIFIED

- `flock /tmp/sicash-testnet.lock ./scripts/local-testnet.sh`
  → exit 0, "LOCAL TESTNET PASS": Phase A 4 nodes to height 6
  (root `7c7ac4fb…`); Phase B kill/restart node 3 syncs to 10;
  Phase C nodes 1–3 finalize to 16 with bootstrap node 0 never
  started; Phase D CLI transfer settles 1000→1005, agents earn
  4 points, final height 56 (root `5d953452…`). Solo finality
  also observed in item 9: a lone validator with 100/100 stake
  finalizes alone. **Condition: >2/3 of bonded stake.**
- Live-bootstrap ~3 blocks/s (28/11) cited as observation
  only, not re-tested.

## 3. First-miner reward/burn (B2) — IMPLEMENTED (simulator) / BLOCKED ON BOSS

- `cargo test -p sicash-economics`: **15/15 PASS**. The
  bootstrap-epoch alternative is modelled and its shape holds:
  epoch 0 suspends burn, a zero-balance miner earns the first
  reward; from epoch 1 burn binds.
- **Gap found IN THE MODEL itself:** simulated rewards never
  credit balances, and settlement is at epoch e+3 under sim
  values — so a 1-epoch bootstrap strands the first miner for
  epochs 1–3 with no way to pay burn. The bootstrap window
  must cover settlement, or rewards must become spendable
  before burn is enforced. The other two alternatives
  (alternative burn funding; protocol-defined initial mining
  transition) are unmodelled.
- B2 **cannot** be exercised on the local testnet: no on-chain
  mint, no mining-burn charge tied to solving, no payout path
  (ADR-031); the testnet genesis just pre-funds a fixed
  4-validator set. The simulation is the only evidence.
- Proposal: `docs/phase11/b/proposal-b2.md` (modelled
  alternative vs unmodelled alternatives, no-hidden-founder-
  allocation constraint stated). Boss decision: approve a
  mainnet rule, and resolve the bootstrap-window vs
  settlement question.

## 4. Validator activation — VERIFIED

- Bond e2e test (`crates/sicash-node/tests/bond_end_to_end.rs`,
  `bond_joins_the_validator_set_and_finalizes`): a node bonds
  through the `bond` CLI, joins the validator set, and
  finalizes. It runs in the workspace suite (item 7). Phase 10
  live verification: `bond 50` → `bonded_stake: 150`; the
  3-node bond e2e test passes in ~12 s.
- Activation rules as implemented (ADR-051): bond is a signed
  `TxBody::Bond` (tag `0x03`); the validator joins at the next
  finalized height.
- Open: the initial validator activation rules for MAINNET go
  in the B1 proposal (Boss decides), not in code.

## 5. Issuance (B5) — IMPLEMENTED (simulation) / BLOCKED ON BOSS

- `cargo test -p sicash-economics`: **15/15 PASS**. The
  simulator's dynamics hold.
- **Structural finding: epoch duration isn't even defined as a
  mechanism yet** — `State::advance_epoch` is a state
  primitive called only in tests; no production trigger, no
  blocks-per-epoch constant, no wall-clock rule exists.
  Concentration limits don't exist at all (measured, not
  solved). Verifier share (10%) has no on-chain path. The
  genesis transient (~58,000 epoch-0 solutions at floor
  difficulty) is real and unpriced.
- Proposal: `docs/phase11/b/proposal-b5.md` — epoch duration,
  reward pool, emission adjustment, burn calculation, minimum
  work, concentration limits, settlement delay, each with the
  simulation value and a recommended mainnet value (or
  "undecided, needs Boss"). **No mainnet value approved.**
  No issuance exists until B1, B2, B4, and B5 are approved.

## 6. SWU rules (B4) — OPEN (not resolved)

- Framework re-verified: sicash-core 179, sicash-modules 20,
  sicash-economics 15 — all pass. 6 awardable kinds, all
  one-hash-against-commitment (ADR-020); relay never awardable;
  1 claim = 1 point; disputes and replay protection intact.
- **No new task kind implemented — deliberate.** Any new
  cheap-verifiable kind would be a 7th instance of the
  already-solved hash-commitment pattern, yet would need a
  consensus-encoding change (TaskKind/TaskParams tag) +
  ADR-037 promotion, and would move none of the four open
  sub-questions (arbitrary AI work, copy-vs-compute,
  resource-differentiated SWU, anti-collusion). ZK proofs —
  the one method that could widen the set — were deferred to
  Phase 10 research in ADR-020 and not built there.
  `modules.rs` untouched. The boundary is documented in
  `docs/phase11/c/evidence.md`.
- **B4 as a whole is NOT resolved.** Do not report it as such.

## 7. Core tests — VERIFIED

- `cargo test --workspace`: **410 passed, 0 failed** (Phase 10
  baseline 403; +7 new supply-reconcile tests, item 12). The
  bond e2e test (`bond_joins_the_validator_set_and_finalizes`)
  passes — that is also the item 4 evidence. Full log:
  `/tmp/phase11-cargo-test.log`.
- `scripts/local-testnet.sh`: **PASS** — 4 nodes, heights to
  57, kill/restart sync, bootstrap-independent finalization,
  agents mined 5 points (agent0=3, agent1=2), CLI transfer
  settled (1000 → 1005). (Points vary run to run with timing;
  the criterion is that agents mine points end-to-end and the
  transfer settles.)

## 8. Reproducible builds — IMPLEMENTED + VERIFIED

- `scripts/reproducible-build.sh` (new) exit 0. Two clean
  debug builds (the deployed artifact) from dedicated target
  dirs are **byte-identical**: sha256
  `b7e5e62cc62b5dbd8b586707fb9e280c4def4a11cb87c0b9e24360a5303007f2`
  (9,866,968 bytes each), commit `2741298`, rustc/cargo
  1.100.0, ~3.5 min for both builds. Manifest:
  `docs/phase11/d/repro-build-manifest.txt`. ADR-059.
- Honest limits: same-path rebuilds only (rustc embeds the
  crate root path in panic locations; `--remap-path-prefix`
  with a canonical prefix is a future decision); release
  profile not checked; a different toolchain version or
  `Cargo.lock` is a different input and is expected to change
  the hash.

## 9. Independent synchronization — IMPLEMENTED + VERIFIED (locally)

- `scripts/phase11-independent-sync.sh` (new, ports
  10333/10443) exit 0. Bootstrap finalized alone to height 5;
  joiner from an empty datadir (fresh keys, only `genesis.txt`
  shared, sha256 `e81c6621…`) synced via the bootstrap peer to
  height 10, then both agreed at snapshot height 27, state
  root `51eb6cf4…` (CLI `status` plain-text cross-check:
  height 27, peers 1, same root). Honest note: the root is
  unchanged across heights because no transactions occurred —
  agreement proves same chain/state, not state transitions
  under load (Phase D covers that).
- Sync against the live bootstrap was **not attempted —
  blocked by design**: grounded in code, `PROTOCOL_VERSION =
  1` with handshake rejection of any other version plus mutual
  TLS (ADR-049); the live bootstrap runs the pre-Phase-10
  binary. **ADR-058: a public testnet on the Phase 10 binary
  requires a fresh chain (new genesis, new bootstrap, new
  chain id).** The forward path is prepared, not executed, as
  `docs/phase11/a/fresh-launch-plan.md` (PROPOSAL). Reusing
  `6001401926297059330` would allow cross-chain replay, so
  suffix `0x03` (`6001401926297059331`) is recommended; Boss
  decides the final value. Boss decisions: approve the launch,
  the chain id, the host, and the old chain's fate.

## 10. Central-service independence — VERIFIED

- **Audit (code search, full workspace):** no HTTP client
  crate, no `http(s)://` string in any `.rs` file, no
  telemetry/update-check, no hard-coded external host (live
  bootstrap `147.5.119.52` appears nowhere in the repo),
  76-entry lockfile is crypto/encoding only. Outbound sockets
  are P2P dial-out only, to operator-supplied addresses
  (`networking/src/lib.rs:955`, `resolve()` — DNS capability
  exists only for operator-supplied hostnames; literal IPs need
  no DNS). Peer sources: config bootstrap (default empty),
  local `peers.txt`, peer exchange — no central registry.
  Defaults loopback-only; RPC non-loopback is *refused* at
  startup (`main.rs:669-671`). Faucet confirmed local-only CLI
  signing a plain Transfer (`faucet.rs:1-49`). Bridge is
  simulation-only. Node reads no env vars at runtime. Only
  build-time external touch: a fresh-machine `cargo build`
  would fetch crates from crates.io.
- **Empirical check (stronger than required):** a Phase-A
  replication (4 nodes, shared genesis, bootstrap off node 0)
  ran inside `unshare -rn` — a namespace whose only interface
  is loopback — under `flock /tmp/sicash-testnet.lock`, using
  the reproducible-build binary. **NONET-PHASE-A PASS:** all 4
  nodes finalized height 6 with identical state root
  `77174c7d…9185`, all exits 0.
- Honest limits: the no-network run covered Phase A only (not
  B–D); hostname bootstrap entries would query the operator's
  resolver (operator choice, not a node dependency); the public
  bootstrap is the operator's own machine for peer discovery,
  not a code dependency.

## 11. Recovery/fork procedures (B3) — VERIFIED (exercised) with gaps

- `scripts/phase11-recovery-exercise.sh` (new, self-locking),
  run twice; run 2 is the full A+B+C evidence
  (`docs/phase11/e/run2-full-A-B-C.log`).
  - **A — wrong chain-id, live: PASS.** NodeX on chain DEV+100
    (DEV+1 avoided — it equals the public testnet chain id),
    genesis differing only in `chain_id`. Main net kept
    finalizing (8→30→40), nodeX stayed at height 0.
  - **B — partition 3+1 + heal: PASS.** Pre-partition snapshot
    height 41, all roots agreed. Isolated node3 (moved to port
    11340, `peers.txt` wiped, no bootstrap — alive, not just
    stopped) showed `peers: 0`, height frozen 41→41 with root
    unchanged, while the majority finalized 41→57→64. On heal
    it synced to 64 with the same state root. **No divergent
    finalized history.**
  - **C — wrong PROTOCOL_VERSION, live: PASS.** A v2 binary was
    built in a git worktree (`~/workspace/sicash-v2-worktree`,
    both `PROTOCOL_VERSION` constants 1→2) and dialed the v1
    net: v2 height stayed 0, v1 net finalized 66→88. Unit
    tests: networking 20/20 incl.
    `wrong_protocol_version_hello_is_rejected`; filtered
    `proposal_with_wrong_protocol_version_rejected` → 1 passed.
- **Gaps found (all in `docs/phase11/e/evidence.md`, with
  proposed fixes):**
  - **G1 — Hello carries no chain id:** the wrong-chain node
    *peered* (`peers: 1` / `peers: 4`) and was only rejected at
    consensus. Draft proposes chain_id in the signed Hello
    (`docs/phase11/e/adr-drafts/draft-hello-chain-id.md`).
  - **G2 — Rejection is silent/misleading:** majority side
    logged 0 lines about the wrong-chain peer; the joiner
    logged 468–584× `sync block rejected: finality proof: bad
    precommit signature` (a chain-id cause wearing a signature
    error). Draft proposes rate-limited reason logging + chain-id
    context (`draft-log-version-and-chain-rejections.md`).
  - **G3 — Version rejection is operator-invisible:** v1 side
    logged nothing; v2 side logged only a generic TLS EOF
    (`bad hello: … peer closed connection without sending TLS
    close_notify`). Same logging draft.
  - **G4 — The fork's core step isn't executable:** "restart
    from an agreed height and state" / "balances carried over
    in the fork's genesis" has no tooling — no state-export, no
    fork-genesis builder, no verify command
    (`make-public-genesis.sh` builds from hand-supplied
    pubkeys, not state). Draft specifies the tooling + a dry-run
    fork exercise, which needs a Boss decision first
    (`draft-fork-tooling-gap.md`).
  - **G5 — Checklist fixes applied** (coordinator): §2 chain-id
    check first + joiner symptom named; §3 partition diagnosis
    + recovery section naming the tooling gap; §5 staleness
    fixed (Q-21 decided 28/11).
  - **G6 — Script bug found and fixed:** `grep | head || echo`
    never printed its fallback (head exits 0); fixed with
    count-based conditionals, re-verified against kept logs.
- **Honestly still open:** the fork itself (Boss decision); fork
  tooling (G4); 2+2 partition and packet-blackhole partitions
  not exercised (this was app-layer isolation, equal stakes);
  diagnosability fixes (G1–G3) undecided; no independent review.

## 12. Supply accounting — IMPLEMENTED

- **Equation established from code:** no issuance exists
  on-chain (no mint tx, no reward payout, points not
  convertible); genesis = Σ balances + Σ bonded + Σ unbonding
  + burns (3 ledgers) + bridge-locked native. Faucet drips are
  plain transfers (no term); wrapped is a separate token
  (excluded).
- **New test** `crates/sicash-node/tests/supply_reconcile.rs`
  — **7/7 pass**, including a full scenario closing exactly
  (balances 1,480,000 + bonded 60,000 + burns 10,000 + locked
  50,000 = 1,600,000) and tamper tests (forged credit →
  excess 1; wrong genesis → missing 1).
- **New script** `scripts/supply-reconcile.sh` — reconciles a
  live node over the plain-text CLI (`account`/`validator`/
  `status`), exit 0 + `SUPPLY OK` or exit 1 + `SUPPLY MISMATCH`
  naming the remainder.
- **Live 4-node testnet under `flock`** (full log in
  `docs/phase11/c/supply-live-run.log`): run 1 full address
  list → **SUPPLY OK** (4,053,600 + 400 bonded = 4,054,000
  genesis, height 11); run 2 recipients omitted → **MISMATCH
  missing 3500**, exit 1; run 3 tampered genesis +1 →
  **MISMATCH missing 1**, exit 1.
- **Paper check vs launch genesis:** validator pubkey derives
  exactly to the funded address `bc0aab7c…acef0`; launch closes
  at 2,000,000; after the one recorded 1,000 drip still closes
  at 2,000,000. (Arithmetic on recorded values only — live
  bootstrap never queried.)
- **Honest gaps (not hidden):**
  1. **Slashes break state-only reconciliation**: slashes
     destroy stake with no cumulative ledger in `State`; the
     test pins the shortfall to exactly the slashed amount
     (15,000 in the test). **Decided as ADR-060** — a
     cumulative `slashed_total` lands with the next genesis /
     protocol version, never back-filled; NOT yet implemented.
     Interim procedure: reconcile slashes from `chain.log`
     receipts.
  2. **Burns have no transaction path yet** — `apply_burn` is
     a primitive only; live-node burn ledgers are always 0.
  3. **Script coverage is address-list-bound** — no
     `list_accounts` RPC, so unlisted addresses are invisible
     (run 2 shows the failure is loud, not silent).

## Boss decisions needed (exact)

1. **B1 — PoW bootstrap** (`docs/phase11/b/proposal-b1.md`):
   the PoW algorithm (SHA-256d vs RandomX vs ChainLat — or
   another); the transition trigger/height; the initial
   validator activation rules. Plus: does "ported from Bitcoin"
   mean SHA-256d specifically, or the Bitcoin codebase with a
   swapped PoW function?
2. **B2 — first-miner rule** (`docs/phase11/b/proposal-b2.md`):
   approve a mainnet rule, and resolve the bootstrap-window vs
   settlement (e+3) gap the model exposes.
3. **B5 — issuance values** (`docs/phase11/b/proposal-b5.md`):
   epoch duration, reward pool, emission adjustment, burn
   calculation, minimum work, concentration limits, settlement
   delay. No value is approved today.
4. **Fresh public launch** (ADR-058,
   `docs/phase11/a/fresh-launch-plan.md`): approve the launch;
   the chain id; the host; the old chain's fate.
5. **Fork tooling (G4):** approve building export-state /
   fork-genesis / verify-fork-genesis commands and a dry-run
   fork exercise.
6. **Diagnosability (G1–G3):** decide whether to put chain_id
   in the signed Hello and to log rejections with reasons
   (drafts in `docs/phase11/e/adr-drafts/`).

ADR-060 (cumulative slash ledger) is decided and lands with the
next genesis — no Boss action needed unless Boss disagrees.

## What is honestly still open

- Q-09 (untouched by this phase).
- B1, B2, B4, B5 all still open (proposals prepared, nothing
  approved). No issuance exists until all four are approved.
- Q-19 gate items (Phase 10); Q-15 finality delay (Phase 10);
  per-epoch point-bucket pruning (Phase 10); bridge light-client
  follow-ups + relayer incentives (B6).
- Fork tooling (G4); diagnosability fixes (G1–G3) undecided;
  slash ledger (ADR-060) decided but not implemented.
- **No independent review.** Everything above was tested by the
  same team that wrote it. Nothing here authorizes mainnet or
  real value.

## Evidence index

- Item 1: `scripts/phase11-genesis-check.sh`,
  `docs/phase11/a/evidence.md`
- Item 2: `scripts/local-testnet.sh` (Phase 11 run),
  `docs/phase11/a/evidence.md`
- Item 3: `docs/phase11/b/evidence.md`,
  `docs/phase11/b/proposal-b2.md`
- Item 4: `crates/sicash-node/tests/bond_end_to_end.rs`,
  `docs/phase11/b/evidence.md` (B1 activation rules)
- Item 5: `docs/phase11/b/evidence.md`,
  `docs/phase11/b/proposal-b5.md`
- Item 6: `docs/phase11/c/evidence.md`
- Item 7: `cargo test --workspace` log
  (`/tmp/phase11-cargo-test.log`), `scripts/local-testnet.sh`
- Item 8: `scripts/reproducible-build.sh`,
  `docs/phase11/d/repro-build-manifest.txt`,
  `docs/phase11/d/evidence.md`, ADR-059
- Item 9: `scripts/phase11-independent-sync.sh`,
  `docs/phase11/a/fresh-launch-plan.md`,
  `docs/phase11/a/evidence.md`, ADR-058
- Item 10: `docs/phase11/d/evidence.md`
- Item 11: `scripts/phase11-recovery-exercise.sh`,
  `docs/phase11/e/evidence.md`,
  `docs/phase11/e/run2-full-A-B-C.log`, ADR-056 (procedure),
  drafts in `docs/phase11/e/adr-drafts/`
- Item 12: `crates/sicash-node/tests/supply_reconcile.rs`,
  `scripts/supply-reconcile.sh`,
  `docs/phase11/c/supply-live-run.log`,
  `docs/phase11/c/evidence.md`, ADR-060
- Proposals: `docs/phase11/b/proposal-b1.md`,
  `docs/phase11/b/proposal-b2.md`,
  `docs/phase11/b/proposal-b5.md`
