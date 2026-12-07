# ARCHITECTURE.md

## Goals

1. **Deterministic core.** Same input on the same state always yields
   the same output state, the same state root, and the same bytes.
   No floats, no wall-clock dependence, no `HashMap` iteration in any
   consensus-critical path.
2. **Small, honest layers.** Each crate does one job and declares what
   it does not do yet. Interfaces exist before implementations so
   later phases build against stable shapes.
3. **No hidden central control.** No founder keys, no admin mint, no
   central reward approval, no hidden upgrade keys, no
   provider-specific privileges — in code or in docs. Any such
   construct found in review is a defect, not a feature.
4. **Agents operate nodes without holding wallet keys.** Identity,
   signing, and payout are separate concerns with explicit
   authorization (master plan §2.6).

## Crate map

```text
┌─────────────────────────────────────────────────────────┐
│ sicash-node (binary)                                     │
│  CLI: init / run / --version; keys; config; genesis      │
│  drives the engine: propose / vote / finalize / apply    │
│  persists chain.log + status.json + peers.txt            │
│  depends on: core, consensus, networking                 │
└──────────────┬────────────────────────┬─────────────────┘
               │                        │
┌──────────────▼─────────┐  ┌────────────▼──────────────┐
│ sicash-consensus       │  │ sicash-networking         │
│  Stake-Weighted BFT    │  │  std TCP transport        │
│  engine IMPLEMENTED    │  │  (TcpNetwork, framing,    │
│  (Phase 2) + sim       │  │  WireMessage, PeerBook)   │
│  harness + codec       │  │  IMPLEMENTED (Phase 3)    │
│  (Phase 3)             │  │                           │
└──────────────┬─────────┘  └────────────┬──────────────┘
               │                        │
               └──────────┬─────────────┘
                          │
                ┌─────────▼─────────┐
                │ sicash-core       │
                │  canonical types  │
                │  encoding, SHA-256│
                │  Merkle tree      │
                │  staking, epochs  │
                │  state machine    │
                │  deps: sha2,      │
                │  ed25519-dalek    │
                └───────────────────┘
```

Side crates (depend on core, never the other way around):

- `sicash-economics` (Phase 5): the mining/burn/reward
  simulator, std-only + core.
- `sicash-mempool` (Phase 6): the pending-transaction pool,
  std-only + core.
- `sicash-modules` (Phase 7): sample modules, std-only + core.
- `sicash-bridge` (Phase 8): the cross-chain bridge prototype
  — two simulated chains, the finality gate, the relayer stub,
  reconciliation. Depends on core + consensus (+ the same
  `ed25519-dalek` the workspace already uses, for validator /
  relayer keys). Simulation/testnet only; no real value.

Dependency rules (enforced by review, not by tooling, in Phase 0):

- `sicash-core` depends on nothing in this workspace and on exactly
  two external crates (`sha2`, `ed25519-dalek` — the latter added in
  Phase 1 for transaction signature verification, ADR-008). It must
  never import consensus, networking, or node code. **Phase 4:**
  the VCR module (`sicash-core::vcr`) lives inside core, using
  only `sha2` — no new dependency (ADR-019, ADR-005 Phase 4 note).
- `sicash-consensus` and `sicash-networking` depend only on
  `sicash-core`. They contain no implementations in Phase 0.
  (`sicash-consensus` gained one mechanical projection in Phase 1:
  `Validator::from(&ValidatorRecord)`.) **Phase 2:** the consensus
  engine is implemented (`sicash-consensus::Engine`, proposal /
  prevote / precommit / finality, proposer roulette, slashing
  evidence, lock rule) plus a deterministic in-process simulation
  harness (`sicash-consensus::sim`, no real networking — that is
  Phase 3). `sicash-consensus` now also depends directly on
  `ed25519-dalek` (same version as core/node; ADR-005 Phase 2
  note). **Phase 3:** `sicash-consensus` gained the canonical codec
  for consensus types (`codec.rs`: Proposal, evidence,
  FinalizedBlock); `sicash-networking` is implemented (std TCP
  transport, framing, `WireMessage`, `PeerBook`) and depends on
  `sicash-consensus` for the codec types; `sicash-node` drives the
  engine and depends on all three crates.
- `sicash-node` is the only binary. It depends on `sicash-core`,
  `sicash-consensus`, and `sicash-networking`, plus `ed25519-dalek`
  and `getrandom` for key generation (see ADR-005).

## What exists in Phase 0

| Piece | State |
| --- | --- |
| Canonical encoding (big-endian, length-prefixed) | Implemented + tested |
| SHA-256 hashing, hex helpers | Implemented + tested |
| Transaction / block header / block types | Implemented + tested |
| State machine: transfer, burn, state root | Implemented + tested |
| Genesis shape (empty by default, no allocation) | Implemented + tested |
| Consensus traits, quorum function, double-sign check | Interfaces + tested pure functions |
| Networking traits, peer address parsing | Interfaces + tested |
| Node CLI: `init` (keygen + config), `run` (validate + exit) | Implemented + tested |
| P2P transport, gossip, discovery | Not started (Phase 3) |
| Consensus engine (proposal/vote/finality/slashing) | Implemented + tested (Phase 2) |
| VCR / UWM / mining / rewards | VCR + UWM framework implemented + tested (Phase 4); mining/rewards Phase 5 |
| Agent runtime, modules | Agent runtime implemented + tested (Phase 6); modules implemented + tested (Phase 7) |
| Bridge | Implemented + tested as a simulation/testnet prototype (Phase 8); no real-value bridge |

## What Phase 1 added

| Piece | State |
| --- | --- |
| Address derivation from public keys (ADR-006) | Implemented + tested (known vector) |
| Signed transactions (Ed25519, chain-bound payload) | Implemented + tested (valid / tampered / wrong-key / wrong-chain / garbage-key) |
| Merkle transaction root + inclusion proofs (ADR-007) | Implemented + tested (empty / single / odd counts) |
| Staking: bond / unbond / complete-unbond, validator records, epochs (ADR-009) | Implemented + tested |
| Separate burn ledgers (mining / fee / bridge) | Implemented + tested |
| Whole-block validation before application (ADR-008) | Implemented + tested (invalid blocks leave state untouched) |
| Consensus `Validator` projection from staking records | Implemented + tested |

## What Phase 2 added

| Piece | State |
| --- | --- |
| Stake-Weighted BFT engine: proposal / prevote / precommit, finality at >2/3 bonded power (ADR-011–ADR-014) | Implemented + tested (engine unit tests) |
| Proposer selection: stake-weighted hash roulette (ADR-011) | Implemented + tested (determinism, 1:2:3 distribution over 600 draws) |
| Block timestamps: MTP rule + 120s local future bound (ADR-010, Q-12 decided) | Implemented + tested (boundary, slow clock, far-future policy, 100-block MTP fuzz) |
| Double-sign evidence + slashing 10%, floor 1, downtime not slashable (ADR-012, ADR-015) | Implemented + tested (engine + sim) |
| Equivocation-excluded quorums (ADR-013) | Implemented + tested (>1/3 Byzantine stalls, nothing finalizes) |
| Lock rule + validator set transitions at height boundaries (ADR-014) | Implemented + tested (lock hold/release, unbond leaves set) |
| Finality proofs + out-of-band sync (`verify_finality_proof`, `adopt_finalized`) | Implemented + tested (partition heal) |
| Deterministic multi-node simulation harness (`sicash-consensus::sim`, seeded, virtual clock) | Implemented + 13 scenario tests (normal finality, crash, delay/duplicate, 2/2 + 3/1 partitions, malicious proposer, >1/3 Byzantine, slow clock, unbond) |
| `State::slash_validator` (core) | Implemented + tested |

## What Phase 3 added

| Piece | State |
| --- | --- |
| Peer identity + addressing (ADR-016, Q-14 decided): PeerId = SHA-256(pubkey), `host:port`, bootstrap + peer exchange + `peers.txt` | Implemented + tested (local testnet) |
| Transport: std TCP + threads, no async runtime (ADR-017); u32 BE length framing, 4 MiB cap enforced before allocation | Implemented + tested (networking unit tests incl. oversize frame) |
| Wire messages: Hello / Peers / Proposal / Vote / Finalized / SyncRequest / SyncResponse, canonical encoding (ADR-004) | Implemented + tested (codec roundtrips) |
| Gossip: seen-set flood dedup, conflicting votes always forwarded, peer scoring (3 strikes → disconnect + 60 s ban) (ADR-018) | Implemented + tested (local testnet) |
| Sync via `verify_finality_proof` + `adopt_finalized` over real peers (ADR-018) | Implemented + tested (kill/restart in local testnet) |
| Node binary drives the engine: propose / vote / finalize / apply, 100 ms ticks, 2 s round timeout (ADR-018) | Implemented + tested (local testnet) |
| Persistence: append-only `chain.log` + replay, atomic `status.json`, torn-tail truncation (ADR-018) | Implemented + tested (restart resume in local testnet) |
| Engine correction: own precommit completing the quorum finalizes; finality-proof placeholder repair in `record_own_signed_vote` (ADR-018) | Implemented + regression test |
| Multi-node local testnet: `scripts/local-testnet.sh` (4 real processes, kill/restart, bootstrap-independence) | Passing (see ROADMAP.md Phase 3 evidence) |

## What Phase 4 added

| Piece | State |
| --- | --- |
| VCR module (`sicash-core::vcr`): 6 task kinds, task/claim records, hash-commitment adapters, claim-id derivation (ADR-019, ADR-020) | Implemented + tested (14 tests) |
| Transaction body enum: `Transfer` / `Vcr(VcrOp)` — `TaskCreate`, `ClaimSubmit`, `ClaimVerify`, `ClaimDispute` (ADR-019) | Implemented + tested (encoding + VCR txs in blocks) |
| Points ledger in state, committed by the state root; SWU = 1 per verified claim, one task = one point, first-valid-wins (ADR-021) | Implemented + tested (15 state tests) |
| Disputes: re-verification adjudicable (point revoked on upheld dispute), copied-evidence allegation recorded but not adjudicated, no slashing for work claims (ADR-022) | Implemented + tested (incl. white-box upheld dispute) |
| Replay protection: nonce (tx level) + claim-id derivation (claim level), duplicate rejected deterministically | Implemented + tested |
| `State::slash_unbonding` primitive (ADR-023, Q-16(a) state half) | Implemented + tested (engine admission still Phase 5) |
| Submission path (mempool / RPC / CLI submit) | Implemented + tested (Phase 6, ADR-032–036): mempool (13 tests), localhost RPC (ADR-033), agent runtime + external signer (ADR-034), CLI (ADR-035); the on-ramp works end-to-end on the local testnet (Phase D) |
| Point-to-token conversion, difficulty floor, verifier incentives, dispute window, per-epoch point accounting | Difficulty floor, dispute window, per-epoch point accounting implemented (Phase 5); conversion still simulation-only, no on-chain verifier payout |

## What Phase 5 added

| Piece | State |
| --- | --- |
| Difficulty (`sicash-core::difficulty`): target, floor (8 bits), cap (128 bits), retarget at epoch boundaries from the observed hash-puzzle solution rate, 4x clamp (ADR-025, ADR-026) | Implemented + tested (9 tests) |
| Difficulty floor enforced at `TaskCreate` for `HashPuzzle` (`PuzzleTargetTooEasy`) | Implemented + tested |
| Per-epoch point buckets in the state, committed by the state root; settled-points helper (ADR-030) | Implemented + tested |
| Dispute window: 2 epochs after verification, then final (`DisputeWindowClosed`); upheld disputes revoke from the bucket (ADR-028) | Implemented + tested |
| Verifier incentives defined and simulated (verifier share of the epoch pool, pro-rata by verifications); no on-chain payout path (ADR-029) | Simulation only |
| Q-16(a) engine admission: evidence against `Unbonding` validators actionable while the stake is locked and within the window; slash lands on locked unbonding stake (`slash_for_evidence`, ADR-027) | Implemented + tested (3 engine tests, 1 sim test) |
| Economic simulator (`crates/sicash-economics`, std-only + core): 10 scenarios, `economics-report` binary (ADR-031) | Implemented + tested (15 tests) |
| Point-to-token conversion, issuance, minting | **Not built** — simulation only; gated on B1/B2/B4/B5 approval |
| Production values for the B5 parameters (pool, target rate, windows, unbonding delay) | **Not decided** — simulation values only; B5 approval needed |
| Evidence-log pruning (Q-16(b)), per-epoch bucket pruning | **Not built** — Phase 10 node-resource work |

## What Phase 6 added

| Piece | State |
| --- | --- |
| Mempool (`sicash-mempool`, ADR-032): admission (size, signature, validity, duplicate hash, duplicate nonce — first wins, no replacement, no fee market), FIFO order, drain through a scratch state at build time, removal on finalization, prune of provably-dead transactions, `next_nonce_for` gap-filling, capacity 1000 txs / 4 MiB (reject when full, never evict), in-memory only | Implemented + tested (13 tests, incl. the nonce-gap-fill rule) |
| Block building with transactions: proposer drains the pool (max 100/block), includes only txs that apply to the scratch state; `state_root`/`tx_root` computed from the included txs (ADR-032) | Implemented + tested (node tests + testnet Phase D) |
| RPC (`sicash-node::rpc`, ADR-033): hand-rolled JSON over HTTP, `POST /`, 10 methods (`node_status`, `get_account`, `get_points`, `get_task`, `list_tasks`, `get_claim`, `list_claims`, `get_difficulty`, `submit_tx`, `agent_status`); loopback-only bind, no authentication (Q-18); pre-signed txs only; snapshot reads | Implemented + tested (dispatch, loopback check, duplicate/garbage/wrong-chain rejection) |
| CLI (`sicash-node`, ADR-035): `transfer`, `task-create` (all 7 kinds), `claim-submit`, `claim-verify`, `claim-dispute`, `submit-tx`, `status`, `account`, `points`, `task`, `task-list`, `claim`, `agent status`; signs locally, nonce from RPC `next_nonce` | Implemented + tested (parse tests + testnet Phase D) |
| Agent runtime (`sicash-node::agent`, ADR-034): one agent per node, own keypair/address, `agent.toml` (permissions, payout address, hash budget), one action per tick (continue solve → verify others' claims → solve open task → create task when none open), audit log `agent.log`, in-flight tracking (`pending_claims`/`pending_verifies` — the Phase 6 testnet bug fix) | Implemented + tested (8 agent tests, incl. the no-resubmit regression test) |
| External signer (`sicash-node::signer`, ADR-034): `LocalSigner` or a separate signer process over a Unix socket (mode 0600), `sicash-node signer` command; the agent loop holds a `Signer` handle, never key bytes | Implemented + tested (local + socket roundtrip, oversize rejection) |
| No mempool gossip, no mempool persistence (ADR-036) | Deliberately NOT built: resubmission is the recovery path; submitting to a proposing node is the routing path |

## What Phase 8 added

| Piece | State |
| --- | --- |
| Bridge accounting in the core (`sicash-core::bridge`, ADR-040): `BridgeMessage` + id derivation, lock/burn records, `BridgeLedger` in the state (committed by the state root), `TxBody::Bridge` (tag `0x02`) with `Lock` / `Mint` / `Burn` / `Release` ops | Implemented + tested (12 state tests, 7 bridge-module tests, 2 tx tests) |
| Certificate verification in the state machine (ADR-041): source-tx signature under the source chain, field binding to the message, header chain/height match, Merkle inclusion proof against the header's tx root | Implemented + tested (forged amount, bad proof, wrong chain all rejected) |
| Supply invariant enforced in the transition (ADR-041): `minted <= locked_seen`, `released <= ever locked`, `locked == cumulative - released`, `sum(wrapped) == minted` — checked at the end of every bridge op | Implemented + tested (incl. white-box invariant-violation cases) |
| Finality gate in the orchestrator (ADR-041): `BridgePair` verifies the source block's finality proof against the source validator set before submitting any mint/release; unfinalized blocks refused as `Unfinalized` | Implemented + tested (zero-precommit block refused, nothing mints) |
| Simulated chains (`sicash-bridge::SimChain`): real state machine, real blocks, real precommit quorums (4 validators, 100 stake each) — the certificates it produces verify through the real `verify_finality_proof` | Implemented + tested |
| Relayer stub (`sicash-bridge::Relayer`, ADR-042): deterministic in-process queue, FIFO / LIFO / duplicate-each delivery; no network, no fees, no incentives | Implemented + tested (4 relayer tests + pair-level adversarial ordering test) |
| Supply reconciliation (`BridgePair::reconcile`, ADR-041): six conservation checks plus both chains' state invariants, reported not silently assumed | Implemented + tested (every scenario ends balanced, incl. full drain) |
| Merkle proof canonical encoding (`MerkleProof::encode`/`decode`, at most 64 siblings) so proofs can ride in transactions | Implemented + tested (roundtrip, garbage rejection) |
| In-consensus finality verification / light client (Q-20) | **Not built** — the finality gate lives in the orchestrator; a production bridge must verify finality inside destination consensus. No real-value bridge before that and independent review. |
| Relayer incentives, fraud handling, bridge recovery (B6) | **Not built** — the relayer is a stub; no fees, no fraud proofs, no recovery procedure. |
| Real-chain integrations (Ethereum, BNB Chain, Solana) | **Not built** — only two simulated SICASH chains. |

## Data flow (target, Phase 2)

```text
transaction
  -> sign (Ed25519, chain-bound payload)
  -> validate (signature, then semantic rules)
  -> state.apply_signed_transaction (nonce, balance, atomic)
  -> receipt { tx_hash, state_root }
  -> block assembly (Merkle tx_root, state_root in header)
  -> state.apply_block (validate whole block on a scratch copy,
     commit only if every check passes)
  -> consensus (proposal -> prevote -> precommit -> finality)
     [Phase 3: the node binary drives the engine (RealNode) and
      gossip is real TCP between processes; the sim harness
      remains for deterministic scenario tests.]
  -> gossip to peers (Phase 3: real, over TCP)
```

In Phase 2 the consensus engine exists as a library with a
deterministic in-process harness. In Phase 3 the node binary drives
the engine over a real TCP network; the sim harness remains for
deterministic scenario tests.

In Phase 4 the same flow carries VCR transactions (ADR-019): a
`Vcr` body is signed, validated, and applied like a transfer, but
`apply_transaction` dispatches on the body tag — `Transfer` runs
§5.1, `Vcr` runs `apply_vcr_op` (§5.8). The state root commits to
the task registry, the claim registry, and the points ledger, so a
block's `state_root` commits to every verified claim and point
award. Since Phase 6 the node builds blocks with mempool
transactions (ADR-032): the proposer drains the pool, applies each
candidate to a scratch state, and includes only the ones that
apply — so a VCR transaction submitted through the RPC or CLI
reaches a block through the node. Verification is deterministic and
needs no network access: any node re-running the adapter on the
stored evidence reaches the same outcome.

## Determinism rules

- All integers are big-endian fixed-width; variable data is
  length-prefixed with a u32. See PROTOCOL_SPEC.md §2.
- State is a `BTreeMap<Address, Account>`: iteration order is
  address order, so the state root is independent of insertion order.
- No system time in state transitions. Block `timestamp` is
  gated by the MTP rule in the engine's proposal validation
  (ADR-010) and is not trusted by the state machine (which holds
  no ancestor headers and reads no clock). The engine itself
  reads no wall clock: `now` is an explicit input, and the sim
  harness drives it with a virtual clock (+1 per step). A
  validator's local clock enters only through the prevote policy
  (refuse to prevote a proposal >120s ahead of the local clock),
  which is not a consensus validity rule — so two honest nodes
  can never disagree on a block's validity because of their
  clocks.
- No randomness in the state machine. Randomness exists only in
  `sicash-node init` (key generation from OS entropy) and in the
  sim harness's seeded RNG (SplitMix64, fixed seeds per test —
  the harness is deterministic).

## Identities (separate by design)

Master plan §2.6 requires these to stay separate; the code keeps
them as distinct types or files:

- **Node identity**: Ed25519 keypair in the data directory
  (`node_key`, mode 0600). Identifies one node process.
- **Agent identity**: an agent is an execution unit operating a node.
  One machine may host many agents; each agent is an independent
  node with its own node identity. Agent identity is not a protocol
  type in Phase 0.
- **Operator identity**: the human or organization that runs agents.
  Not a protocol type in Phase 0.
- **Validator identity**: a validator is an address plus bonded
  stake (`sicash-consensus::Validator`). Assigned in Phase 2.
- **Wallet / payout address**: an `Address` that receives rewards.
  Payout requires explicit operator authorization; agents never
  hold private keys (see SECURITY_MODEL.md).

## Module boundaries (implemented, Phase 7)

Modules (Phase 7) provide AI task categories, storage, analytics,
and applications. They must not change consensus safety, voting
power, supply accounting, issuance, burn accounting, genesis
identity, or block validity. That boundary is enforced in the core:
adapters receive only the task record and the evidence (never the
state), verification runs through the builtin module registry
under a deterministic sandbox budget, and a module becomes
consensus-visible only by being added to the builtin set in a code
change with an ADR (ADR-037/ADR-038/ADR-039, PROTOCOL_SPEC.md
§13). Node-local registries are for discovery and solving only.
A failed or malicious module cannot corrupt core state (T17,
tested).

## Adjustments during testing

The master plan was sketched by GPT; it is a starting sketch, not a
binding yardstick. Muse (the initial engineering agent) is the
designer and operator and may adjust rules, parameters, and
implementation choices as evidence requires during design and
testing. Every adjustment is recorded in DECISIONS.md with what
changed and why. The Boss's own decisions (master plan §1.1) stand
unless the Boss changes them.
