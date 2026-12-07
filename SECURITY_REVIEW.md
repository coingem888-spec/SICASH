# SICASH Security Review — Phase 10 (2026-11-28)

Scope: the security and economic review of the Phase 9 public-
testnet codebase, answering the gating questions Q-15, Q-16(b),
Q-17, Q-18, Q-19, Q-20, Q-21 and B3 (see OPEN_QUESTIONS.md and
DECISIONS.md ADRs 049–056). This document records what was
attacked, what held, what broke, and what is still honestly
open. It is a review of a testnet, not a mainnet audit: no
independent reviewer has looked at this code, and nothing here
authorizes real value.

Method: adversarial tests written against the implementation
(simulated Byzantine scheduling, hostile modules, direct
submission bypassing the trusted path, impersonation), plus
defects found by running the real multi-node testnet during
integration. Every claim below names the test that proves it.

## 1. Equivocation quorums under adversarial scheduling (Q-15, ADR-053)

Claim under test: ADR-013 excludes an equivocating validator's
votes from quorum counts from the moment the evidence is
observed. Question: does that hold when the network is
adversarial, not just randomly delayed?

- **Demonstrated limit (honest):** a victim node that receives
  the conflicting vote 10 steps late finalizes on the
  equivocator's quorum with an EMPTY evidence log while the
  other honest nodes stall — and the late vote can never teach
  it, because its vote tables cleared at `advance_height`. No
  local exclusion rule can extend safety beyond the <1/3
  Byzantine assumption: a node cannot distinguish "the
  evidence does not exist" from "the evidence is delayed".
  (Test: sim, adversarial delay of the conflicting vote.)
- **What holds within <1/3:** two contained hardenings.
  (1) Evidence-priority gossip in the sim network:
  conflicting votes are delivered with minimal delay and never
  duplicated; the race closes across 40 random seeds.
  (2) Batch pre-scan in `SimNode::step`: a conflicting pair is
  detected before ANY vote in the batch is tallied — this
  closes the same-batch race. Naive "process conflicting
  votes first" does NOT close it (tested: the naive order
  still finalizes on the equivocator's quorum).
- **Not implemented:** a finality delay (wait K steps after a
  precommit quorum). It needs a partial-synchrony bound Δ the
  protocol does not currently make (K > Δ), and it changes
  what "final" means to clients. Open follow-up, design
  sketched in ADR-053.
- **Open follow-ups:** evidence as a first-class gossip
  message (both votes bundled, so a late single vote can still
  teach a node); a priority lane in real gossip
  (`sicash-node/src/gossip.rs` has none).

## 2. Evidence pruning (Q-16(b), ADR-052)

- **Rule:** `Engine::prune_evidence` drops a log entry exactly
  when it has been APPLIED (its slash landed from a finalized
  block) AND its offense height is more than N = 100 heights
  old. Evidence not yet applied is NEVER dropped, however old.
  (Tests: `evidence_pruning_drops_applied_old_keeps_unapplied_old`,
  `double_sign_logged_once_per_key`, sim resource-bounds test
  over 150 heights with >100 applied evidences — log stays
  within bound 300.)
- **Why the applied-keys set is kept forever:** dropping a key
  would let a Byzantine proposer re-carry the same evidence
  and slash the same offense a second time (10% of current
  stake per application). Pruning is local bookkeeping, not a
  consensus rule (the log is not in State/state root;
  application is idempotent per key), so nodes with different
  N still agree on every block.
- **Open:** the per-epoch point buckets (`State::epoch_points`)
  also grow unboundedly and ARE committed by the state root —
  pruning them is a consensus change in `sicash-core`, out of
  this phase's scope.

## 3. Transport encryption (Q-17, ADR-049)

- **Design:** mutual TLS (rustls 0.23 + rcgen 0.13, ring
  backend, pure Rust). Self-signed Ed25519 certificates whose
  key IS the node key (generated in memory at `bind`, no cert
  file, no separate keypair); no CA/trust store. The binding
  check authenticates: the TLS cert key must equal the Hello
  key, both directions. NO plaintext fallback (deliberate
  wire break).
- **Adversarial tests (networking suite, 20 tests):** a peer
  presenting a certificate for a different key is rejected;
  a Hello signed under a key that does not derive to the
  claimed PeerId never completes the handshake; a Hello with
  a wrong `protocol_version` is rejected; a plain-TCP peer
  cannot complete the handshake (dies at TLS handshake).
- **Defect found at integration — TLS deadlock (see §8):** the
  first TLS build deadlocked multi-node finalization. Fixed
  at integration; verified by the 3-node bond e2e test (was a
  90 s timeout, now passes in ~12 s) and the 4-node local
  testnet (all phases pass).
- **Residual:** the live public-testnet bootstrap
  (147.5.119.52:9333) still runs the pre-Phase-10 plain-TCP
  binary and was NOT touched — a TLS node cannot dial it
  until it is redeployed. That is a deployment fact, not a
  code gap.

## 4. RPC boundary (Q-18, ADR-050)

- **Design:** Unix-socket binding is an OPTION, not a
  replacement. `rpc_socket` in config or `--rpc-socket` on
  `run`; when a socket is configured the TCP listener is NOT
  started (serving both would keep the weaker boundary
  alive). Socket file mode 0600, set at bind time. Stale
  socket files are reclaimed by probe-connect (a live server
  is never displaced; no answer → unlink + rebind); the file
  is removed on clean shutdown. Same protocol and shared
  dispatch for both listeners.
- **Adversarial tests:** Unix-socket roundtrip through the
  real server; 0600 mode asserted; stale-file reclaim vs
  live-socket refusal (both directions); end-to-end
  `unix_socket_rpc` (real node on a socket, CLI-driven,
  socket file gone after clean shutdown).
- **Token file: NO, twice decided.** A token next to the keys
  adds nothing (stealing the token file usually means the key
  files are readable too) and creates a false sense of
  "authenticated RPC". The socket IS the credential, decided
  by the filesystem, per-user.
- **Blast radius (unchanged):** the RPC never signs and never
  sees a key. An unauthorized local caller can submit
  transactions and read state — not spend from an account it
  does not hold the key for.

## 5. Module isolation (Q-19, ADR-054) — GATE NOT MET

- **Mechanism implemented:** one worker process per
  foreign-module call — the node re-executes itself with the
  hidden subcommand `sicash-node module-worker` (1 request →
  1 response → exit). IPC over stdio pipes, length-prefixed
  frames (`"SICW"` magic + version + u32 BE length, 1 MiB
  cap); the request carries only module id + version, task,
  evidence, resume cursor, budget limit — no state, no key,
  no datadir. The child spawns with a cleared environment
  and cwd `/`. The parent enforces the budget from outside:
  wall-clock timeout (kill) + RSS polling via
  `/proc/<pid>/status` every 5 ms (kill on breach; limit =
  baseline RSS + 2 MiB slack + declared max-memory-bytes).
- **Adversarial tests (core + modules suites):** a spinning
  adapter is killed by timeout and the node survives; a
  greedy allocator is killed on RSS breach; a panicking
  adapter returns `ModuleFailed` and the node survives; a
  malformed frame is rejected without a response frame; the
  isolated path returns EXACTLY the in-process result for
  the same input (determinism — the isolated path is
  node-local only, never consensus). A real defect was found
  and fixed by testing: the first memory enforcement had no
  slack, so normal verification was killed by the worker's
  own page-ins (~0.3 MiB) exceeding the sample module's
  64 KiB budget — fixed with 2 MiB slack, recorded honestly.
- **End-to-end (integration):** the real-binary test
  `module_worker_through_the_real_node_binary_matches_in_process`
  drives `sicash-node module-worker` through `IsolatedRunner`
  and matches the in-process result for right and wrong
  evidence.
- **Verdict — the gate is NOT met.** Third-party modules stay
  NOT accepted until three items land: (1) the node-binary
  wiring — DONE at integration (the `module-worker` match arm
  + the real-binary test above); (2) a code-loading /
  distribution story (the runner executes code but does not
  load it — a foreign module's code must still be compiled
  into the binary; no Wasm runtime, no dynamic loader, no
  on-disk module store); (3) a filesystem sandbox (the
  worker runs as the same uid and can read any file that uid
  can read if it guesses the path — no chroot/namespaces/
  seccomp in std-only Rust). Wasm/wasmtime was rejected for
  this phase (dependency tree + build weight + new audit
  surface, against ADR-005). Do NOT cite ADR-054 as "Q-19
  resolved".

## 6. Bridge light client (Q-20, ADR-055)

- **Design:** a light client lives in `sicash-core::bridge`.
  The destination tracks the source validator set in-state
  (`BridgeLedger.tracked_sets`, committed by the state root).
  A mint/release carries a `FinalityProof` (round +
  precommits); the state machine verifies it in-state (every
  precommit a real Ed25519 signature, by a set member, over a
  precommit for exactly this header; signers' power > 2/3 of
  the set's total; duplicates never double-count).
- **Key adversarial test:** a mint from an unfinalized block
  submitted DIRECTLY to the state machine — bypassing the
  orchestrator entirely — is rejected. The orchestrator is
  no longer the only gate.
- **Set updates:** `BridgeOp::SetUpdate` (tag `0x04`) carries
  the new set + a finalized header whose state root commits
  it + that header's precommit proof, verified against the
  currently tracked set; the update must advance
  `as_of_height`; the first set per pairing is a genesis trust
  anchor. Staleness bound: 100 source heights — a mint from a
  header more than 100 heights newer than the tracked set's
  `as_of_height` is refused as `BridgeStaleValidatorSet`,
  even with a valid proof (fail-closed).
- **Honest limits:** the light client cannot check that the
  claimed new set is the set the attesting header's state
  root commits (needs a `next_validators_hash` header field —
  follow-up); a destination that stops updating its set is
  still exposed to forgery by a rotated-out set within its
  100-height window (update liveness is a B6 relayer-
  incentive problem, not a verification problem);
  equivocation is not tracked by the light client. The bridge
  stays simulation/testnet-only (ADR-045) — no real value
  moves before relayer incentives + independent review (B6).

## 7. Immutable core and recovery (B3, ADR-056)

- **Immutable:** the Phase 2 parameter set (slash 10%, MTP
  11 blocks, future-drift 120 s, unbonding 2 epochs, quorum
  floor(2T/3)+1), the canonical encodings, and the no-owner
  rule itself (no mint, no freeze, no admin, no upgrade key,
  no privileged roles, no founder allocation). A chain is
  identified by its genesis (chain id + genesis hash); there
  is no in-place re-genesis.
- **Versioning (implemented):** `PROTOCOL_VERSION: u32 = 1`
  (`sicash-core`); the block header carries
  `protocol_version: u32` as the FIRST field of the canonical
  encoding (152 → 156 bytes); a node rejects a block with any
  other version in block validation next to the chain-id
  check (test: `proposal_with_wrong_protocol_version_rejected`
  — versions 0, 2, u32::MAX rejected, state untouched;
  canonical version accepted). The Hello carries
  `protocol_version: u32`, covered by the Hello signature
  (ADR-049). The version rule is exact equality; a future
  version 2 must decide its own compatibility rule.
- **Recovery:** community-coordinated fork — no on-chain
  upgrade mechanism, no upgrade key, no auto-update, no
  checkpointing authority — for both a critical consensus bug
  and a compromised cryptographic assumption (SHA-256/Ed25519
  break: fork with a new scheme, balances carried over in
  the fork's genesis). No governance vote for upgrades: rule
  changes happen by fork and by operators choosing which
  binary to run.

## 8. Defect found at integration: TLS deadlock

The most significant finding of this phase was not in any
subagent's scope — it appeared only when real nodes ran
together.

- **Symptom:** two real nodes (TLS build) connected, exchanged
  Hellos, then both main loops blocked forever at height 0
  (CPU ~0, main thread in `futex_do_wait`). Single-node
  finalization worked. The networking unit test
  (`tls_two_nodes_exchange_hellos_and_gossip`) passed. The
  3-node bond e2e test timed out at 90 s.
- **Root cause (verified by reading rustls 0.23.46):** the
  reader thread held the shared TLS-connection mutex across
  its blocking `read_tls` (up to the 100 ms socket timeout)
  and reacquired it in a hot loop; `std::sync::Mutex` is not
  fair, so the main-loop sender waiting on the same mutex
  never won the race — permanent starvation. A second flaw:
  lock-order inversion — `TcpNetwork::send` held the
  connection-map lock across the send (map → connection),
  while the reader's error path took the map lock while
  holding the connection mutex (connection → map).
- **Fix (`crates/sicash-networking/src/lib.rs`):** the reader
  now reads raw bytes from the socket with NO lock held and
  takes the mutex only to feed them (via Cursor), process
  packets, and drain plaintext (microseconds); leftover
  bytes are kept and fed first next iteration. `TcpNetwork::send`
  clones the peer handle under the map lock, releases it, then
  sends. The map lock is never taken while holding a
  connection mutex. (`pump_tls` is unchanged — it is used only
  for handshake paths with a local connection, not a shared
  one.)
- **Verification:** two-node repro reached height 22 in 12 s
  with identical state roots and 121 main-loop ticks per node
  (no stall); the 3-node bond e2e test passes in ~12 s (was a
  90 s timeout); the 4-node local testnet passes all phases;
  networking unit suite 20/20.
- **Note:** recorded as ADR-057 in DECISIONS.md (this ADR
  amends the ADR-049 implementation; the ADR-049 decision
  is unchanged).

## 9. Testnet verification (integration, 2026-11-28)

- `cargo test --workspace`: **403 passed, 0 failed** (Phase 9
  baseline 339; +64 tests: Q-17 +7, Q-19 +17, Q-15/Q-16(b)
  +9, B3 +1, bond e2e + module-worker e2e + unix-socket
  e2e, plus the agents' crate tests).
- `scripts/local-testnet.sh`: **PASS** — 4 nodes, heights to
  59, kill/restart sync, bootstrap-independent finalization,
  agents mined 6 points, CLI transfer settled. One flake on
  the first run (Phase D: the `--until-height` exit raced
  the CLI transfer — nodes exited before the transfer
  settled, so the balance poll read a dead RPC); fixed by
  raising Phase D headroom from +20 to +40 heights, with the
  race documented in the script.
- `scripts/public-testnet-smoke.sh`: **PASS** — 2 nodes on the
  public chain id, faucet dripped 1000 TEST, cooldown
  enforced. Local only; the live bootstrap at 147.5.119.52
  was not touched.
- The `bond` CLI was verified live on one node (`bond 50` →
  `bonded_stake: 150`, finalization continued past height 15)
  and in the 3-node e2e test (a new validator joins the set
  and finalizes).

## 10. What is still open (honest status)

- **Q-09** (RPC/agent permission model) — untouched by this
  phase, still open.
- **Q-19 gate** — two of three items remain (code-loading
  story, filesystem sandbox). Third-party modules NOT
  accepted.
- **Q-15** — finality delay not implemented (needs a
  synchrony bound); evidence as first-class gossip and a
  real-gossip priority lane not implemented.
- **Q-16(b)** — per-epoch point buckets unpruned (consensus
  change, out of scope).
- **Q-20/B6** — light-client follow-ups (`next_validators_hash`
  header field, equivocation tracking); relayer incentives
  unmodelled; bridge stays simulation-only.
- **No independent review.** Everything above was tested by
  the same team that wrote it. A mainnet decision needs an
  outside reviewer, and the bridge needs one before any real
  value moves (B6).
