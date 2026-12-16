# DECISIONS.md

Architecture decision records. Each ADR records a decision, its
context, the alternatives considered, and its status. The Boss's own
decisions (master plan §1.1) are binding and are marked as such;
other ADRs record the implementer's choices and may be revised during
testing, with the change recorded here (see the status note in the
master plan: the plan was sketched by GPT and is a starting sketch,
not a binding yardstick).

Status values: `accepted` (in force), `direction` (Boss direction,
details open), `open` (undecided, see OPEN_QUESTIONS.md),
`superseded` (replaced; kept for history).

---

## ADR-001 — Implementation language: Rust

- **Status:** accepted (2026-11-27, Boss chose Rust).
- **Context:** Phase 0 task 2 requires choosing a language through a
  documented ADR. The implementation must be memory-safe (consensus
  code must not have buffer overflows), deterministic, and able to
  run a P2P node on modest hardware.
- **Decision:** Rust, stable 1.100.0, edition 2021.
- **Alternatives considered:**
  - *Go*: faster to write and simpler networking, but no memory
    safety at the language level; easier to introduce the exact
    class of bug (use-after-free, data race) that consensus code
    must not have.
  - *TypeScript/Node*: fastest to prototype, but weak for
    long-running consensus/P2P processes and for deterministic
    low-level encoding.
  - *C/C++*: full control, but manual memory management in
    consensus-critical code is an unacceptable risk for a small team.
- **Consequences:**
  - Build times are the main cost: the dev VM has ~0.5 GiB free at
    idle, so builds use `jobs = 2` (see `.cargo/config.toml`) and
    dependencies are kept minimal.
  - Rust's ownership model forces the state machine to be explicit
    about mutation, which is what we want for deterministic
    transitions.
  - The ecosystem for chains is strongest in Rust (tokio, libp2p
    available for later phases), but those are NOT dependencies yet.

## ADR-002 — Bootstrap direction: PoW phase, then PoS-BFT

- **Status:** direction (Boss decision 2026-11-27, master plan §1.1;
  details open under B1).
- **Context:** PoS needs bonded stake before the first block, but
  nobody holds SICASH before the first block. This is blocker B1.
- **Decision (direction):** bootstrap with a PoW phase ported from
  Bitcoin's MIT-licensed code, then transition to PoS-BFT with
  public validator activation. No founder allocation is created by
  this mechanism.
- **Alternatives considered:**
  - *Protocol-defined bootstrap validator set*: simple, but the set
    is chosen by someone — a centralization point that must be
    justified and time-limited.
  - *Temporary bootstrap consensus, then public activation*: viable
    for a testnet (a fixed test validator set, clearly temporary),
    but for mainnet it still needs a fair handover rule.
  - *Public initial contribution and stake activation*: fair in
    principle, but needs a contribution standard first (B4), which
    does not exist yet.
- **Consequences / rationale (Boss):** at mainnet, liquidity is ~0
  and early coins are ~valueless, so early mining is the fair
  distribution — value accrues to whoever mines early, as in
  Bitcoin.
- **Still open:** the PoW algorithm (SHA-256d vs a CPU/agent-friendly
  latency-bound PoW), the transition trigger/height, and the initial
  validator activation rules. For a **testnet**, a temporary fixed
  validator set is acceptable and is the planned path (see
  ROADMAP.md); the fair-launch bootstrap must be solved before
  mainnet, not before testnet.

## ADR-003 — Point-based rewards

- **Status:** direction (Boss decision 2026-11-27, master plan §1.1;
  problem supply and verification rules open under B4/B5).
- **Context:** rewards must be counted without trusting
  self-reported resource use, and without pricing hundreds of
  different models' tokens and APIs in the protocol.
- **Decision (direction):** rewards are counted in points per solved
  problem: **1 problem = 1 point**, whether the agent spent 10k
  tokens or 100k tokens. The protocol prices output (solved
  problems); the market prices input (tokens, API, electricity,
  hardware). Efficiency is the miner's margin, as cheap electricity
  is in Bitcoin. Tokens do not fall from the sky — they are produced
  with electricity and hardware or bought — so issuance has a
  production-cost floor.
- **Alternatives considered:**
  - *Pay per token consumed*: unworkable — token prices differ
    across hundreds of models and providers, and consumption is
    self-reported.
  - *Pay per agent/node*: rejected — agent and node counts are never
    contribution units (master plan §1.1); counting nodes invites
    idle-agent farming.
  - *Pay per normalized resource (SWU formula)*: the provisional
    research model (`SWU = NormalizedResource × QualityFactor ×
    VerificationFactor`) remains the research direction for Tier 2
    tasks, but points are the unit that is actually paid; SWU
    research must converge to a points rule before any issuance.
- **Consequences:**
  - The Sybil concern about "10,000 agents on one machine" is
    resolved by cost, not by identity: each agent consumes tokens
    that cost real money, so spawning agents cannot multiply rewards
    without multiplied spend. The residual issue is concentration
    by efficiency, as in Bitcoin mining — a known, accepted
    trade-off.
  - Two questions remain and gate any issuance: (a) problem supply
    — protocol-generated problems vs demand-driven tasks; (b) only
    cheaply verifiable problems can earn points (see
    OPEN_QUESTIONS.md Q-07, Q-08).

## ADR-004 — Canonical serialization: hand-rolled, big-endian

- **Status:** accepted (2026-11-27, implementer decision; revisable
  during testing if evidence requires it).
- **Context:** consensus needs exactly one byte encoding per value,
  stable across languages and versions, with no hidden nondeterminism.
- **Decision:** hand-rolled encoding in `sicash-core::encoding`:
  big-endian fixed-width integers, u32 length prefixes for variable
  bytes, fixed field order, no floats, no maps. Decoders reject
  trailing bytes and over-long lengths. Implemented and tested.
- **Alternatives considered:**
  - *serde + bincode*: less code, but bincode's default integer
    encoding is variable-length and its format has changed across
    versions; pinning exact behavior requires as much care as
    hand-rolling, for more dependency weight.
  - *Protobuf / flatbuffers*: strong cross-language story, but heavy
    dependencies and schema tooling for a Phase 0 core that needs
    four message types.
  - *JSON*: human-readable but not canonical (whitespace, key order,
    number formatting) — unacceptable for hashing.
- **Consequences:**
  - More hand-written code, but every byte on the wire is explicit
    in PROTOCOL_SPEC.md §2 and every encoder has a tested decoder.
  - Adding a field is a deliberate, spec-visible change; it cannot
    happen silently through a derive macro.

## ADR-005 — Dependency policy

- **Status:** accepted (2026-11-27).
- **Context:** every dependency is a trust and maintenance liability,
  especially cryptographic ones, and a supply-chain attack surface.
  The dev VM is also low-RAM, so dependency weight has a real build
  cost.
- **Decision:**
  1. **std-first.** Prefer the standard library. A dependency must
     earn its place.
  2. **Minimal, justified, pinned.** Each direct dependency is listed
     below with its justification. `Cargo.lock` is committed.
  3. **Pure Rust for cryptography.** No system libraries, no C
     bindings for crypto in Phase 0.
  4. **No dependency may introduce central control.** No crate may
     phone home, require an account, or gate functionality behind a
     service.
  5. **Review on upgrade.** Upgrading a cryptographic dependency
     requires reading its changelog and re-running the full test
     suite; see SECURITY_MODEL.md.
- **Direct dependencies (Phase 0):**

  | Crate | Used by | Justification |
  | --- | --- | --- |
  | `sha2 0.10` | `sicash-core` | The only hash function. Pure Rust, standard, audited. Hand-rolling SHA-256 would be worse. |
  | `ed25519-dalek 2` | `sicash-node` | Real Ed25519 key generation for node identity. Pure Rust. |
  | `getrandom 0.3` | `sicash-node` | OS entropy for the 32-byte key seed. Minimal, standard. |

- **Phase 1 change (2026-11-27):** `ed25519-dalek 2` is now also a
  direct dependency of `sicash-core` (ADR-008): transaction
  signatures are verified in the core, so the core must own the
  verification code. Same version the node crate already uses, so
  no new crate enters the lockfile — the lockfile package list is
  identical to Phase 0 (verified by comparing the package name
  lists; 44 entries in both).
- **Phase 2 change (2026-11-27):** `ed25519-dalek 2` is now also a
  direct dependency of `sicash-consensus` (ADR-012/ADR-015): vote
  signing and verification live in the consensus crate, so it must
  own the verification code. Same version the core and node crates
  already use, so no new crate enters the lockfile — `Cargo.lock`
  still has 44 entries; the only change is one added edge
  (`sicash-consensus` → `ed25519-dalek`).

- **Phase 4 change (2026-11-27):** no new dependencies. The VCR
  module uses only `sha2` (already a core dependency) and the
  standard library. `Cargo.lock` is unchanged by Phase 4.

- **Phase 5 change (2026-11-27):** no new dependencies. The new
  `sicash-economics` crate is std-only plus `sicash-core` (it
  consumes the core's real difficulty rule). `Cargo.lock` entry
  count unchanged (no new external crate).

- **Phase 6 change (2026-11-27):** no new dependencies. The new
  `sicash-mempool` crate is std-only plus `sicash-core` (its
  `ed25519-dalek` is a dev-dependency, tests only). The
  RPC, agent runtime, signer, and CLI are hand-rolled on `std`
  (`TcpListener`/`TcpStream`, `UnixListener`/`UnixStream`,
  threads) — no HTTP framework, no JSON crate, no CLI parser,
  no async runtime. `Cargo.lock` gains exactly one entry (the
  new `sicash-mempool` workspace member); no new external crate.

- **Phase 7 change (2026-11-27):** no new dependencies. The new
  `sicash-modules` crate is std-only plus `sicash-core` (its
  `ed25519-dalek` is a dev-dependency, tests only). The module
  framework itself lives in `sicash-core::modules` (manifest,
  registry, sandbox, builtin adapters) and uses only `std` plus
  the core's existing `sha2`. `Cargo.lock` gains exactly one
  entry (the new `sicash-modules` workspace member); no new
  external crate.

- **Phase 8 change (2026-11-27):** no new external crate. The
  new `sicash-bridge` crate is std-only plus `sicash-core` and
  `sicash-consensus` (it consumes the real state machine and
  the real finality-proof verifier), plus `ed25519-dalek 2`
  as a direct dependency — the same version the rest of the
  workspace already uses — because the library itself holds
  validator/relayer signing keys (unlike the mempool/modules
  crates, where the crate is tests-only). `Cargo.lock` gains
  exactly one entry (the new `sicash-bridge` workspace member);
  the external package list is unchanged (verified by
  comparing the lockfile package names before and after).

- **Phase 9 change (2026-11-27):** no new external crate.
  `ed25519-dalek 2` moves from a dev-dependency to a direct
  dependency of `sicash-networking` (ADR-043): the transport
  itself now signs and verifies Hellos, so the crate must own
  the verification code. Same version the rest of the
  workspace already uses — the external package list is
  unchanged (verified: `git diff Cargo.lock` is empty after
  Phase 9; the lockfile entry count is unchanged). The faucet
  (`sicash-node::faucet`), the health endpoint, the genesis
  generator script, and all testnet docs are std-only / shell
  / Python-stdlib.

- **Correction (2026-11-27, Phase 1):** the "13 crates total"
  figure written in Phase 0 was a miscount. The measured numbers
  are: 25 unique crates in the resolved normal-dependency tree
  (21 external + 4 workspace crates, `cargo tree --workspace`),
  and 44 entries in `Cargo.lock` (which additionally holds
  platform-specific crates such as `wasi`/`r-efi` and build-only
  crates). The dependency set is unchanged from Phase 0 to
  Phase 1.

- **Deliberately NOT used in Phase 0:** `serde`/`bincode` (see
  ADR-004), `tokio`/`libp2p` (no networking yet), `clap` (CLI parsing
  is hand-rolled, ~40 lines), `anyhow`/`thiserror` (error enums are
  hand-rolled, ~20 lines each), `rand` (entropy comes from
  `getrandom` directly).
- **Consequences:** the workspace is small (25 unique crates in
  the resolved dependency tree, 21 external — see the correction
  note above for the Phase 0 miscount), builds are fast,
  and the audit surface is narrow. Later phases will add
  dependencies (networking, storage); each addition must update
  this table with its justification.

## ADR-006 — Address derivation from public keys (Q-11)

- **Status:** accepted (2026-11-27, implementer decision; decides
  OPEN_QUESTIONS.md Q-11).
- **Context:** Phase 0 defined the address format (raw 32 bytes)
  but not the derivation. The node CLI used bare SHA-256 of the
  public key as a convention. Addresses are part of the canonical
  encoding, so the derivation must be fixed before any testnet.
- **Decision:** `address = SHA-256(b"sicash-address-v1" ||
  public_key)`, keeping the full 32 bytes. Implemented as
  `Address::from_pubkey` in `sicash-core`; the node CLI now calls
  it (single source of truth). The node id stays
  `SHA-256(public_key)` — deliberately different from the address,
  so a node identity can never be mistaken for a wallet address.
- **Alternatives considered:**
  - *Bare SHA-256(pubkey) (Phase 0 convention)*: rejected — no
    domain separation. The same byte string would mean "node id"
    in one place and "address" in another, and a key's hash in any
    other system would collide in meaning with a SICASH address.
  - *SHA-256 truncated to 20 bytes (Ethereum-style)*: rejected —
    it would force a breaking change to every canonical encoding
    (all addresses are 32 bytes throughout the codebase) for no
    benefit. 160 bits is already plenty, but 256 bits costs
    nothing here, and 32 bytes matches the Ed25519 public-key
    size and the Solana/Aptos precedent.
  - *Checksummed human-readable encoding (bech32-style)*: not a
    consensus concern. Display stays lowercase hex (PROTOCOL_SPEC
    §3); a checksummed display form, if wanted, is a wallet/UI
    decision for Phase 6, not part of the derivation rule.
- **Consequences:**
  - The derivation is a pure function of the public key; no
    registry, no central assignment.
  - A known test vector is pinned in `sicash-core` tests
    (`[0x01; 32]` → `a58080c1…6484e`).
  - Every address in the protocol is now derivable from a key,
    which is what staking (`bond` requires the key to derive to
    the claimed address) and signature verification (the key must
    derive to the sender) rely on.

## ADR-007 — Transaction root: binary Merkle tree (Q-13)

- **Status:** accepted (2026-11-27, implementer decision; decides
  OPEN_QUESTIONS.md Q-13).
- **Context:** Phase 0 used a concatenated hash as the transaction
  root — explicitly a placeholder with no inclusion proofs. The
  final construction changes the block format, so it must be
  decided before any testnet. Inclusion proofs, light clients, and
  bridge verification all depend on this choice.
- **Decision:** binary Merkle tree over signed-transaction hashes,
  implemented in `sicash-core::merkle`:
  - Leaf: `SHA-256(0x00 || tx_hash)`.
  - Internal node: `SHA-256(0x01 || left || right)`.
  - Odd leaf at any level is duplicated (Bitcoin-style).
  - Empty tree root is SHA-256 of the empty input — the same value
    as the Phase 0 empty-block root, so empty blocks hash
    identically before and after this change.
  - Inclusion proofs are sibling lists (sibling hash + left/right
    flag); verification recomputes the root and trusts nothing in
    the proof itself.
- **Alternatives considered:**
  - *Concatenated hash (Phase 0)*: rejected — no inclusion proofs,
    so light clients and bridges cannot verify a single
    transaction without the whole block.
  - *RFC 6962 promote-odd*: rejected — promoting the odd leaf
    unchanged makes proof construction branchier for no security
    gain; duplication is simpler and is the construction most
    implementers already know from Bitcoin.
  - *Hashing raw transaction bytes as leaves*: rejected — leaves
    must be fixed 32-byte hashes so proofs are uniform and the
    root commits to the full signed encoding (signature included)
    through the transaction hash.
- **Consequences:**
  - The root commits to signatures as well as transaction bodies
    (leaves are signed-transaction hashes).
  - The `0x00`/`0x01` domain bytes give second-preimage
    protection: a leaf can never be confused with an internal
    node.
  - Proofs are `O(log n)`; the empty/single/odd cases are all
    tested, including proof tampering (wrong leaf, tampered
    sibling, flipped side flag, wrong tree).

## ADR-008 — Signed transactions in blocks; validate-before-apply

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** Phase 0 blocks carried unsigned transactions and
  there was no block-level validation. A chain cannot trust a
  block whose transactions were never authenticated, and a
  half-applied invalid block would corrupt the state.
- **Decision:**
  1. Blocks carry signed transactions only:
     `tx.encode() || signature(64) || public_key(32)`. The
     unsigned `Transaction` remains the signable body.
  2. Signing payload is `b"sicash-tx-v1" || chain_id(u64 BE) ||
     tx.encode()` — domain-separated and chain-bound, so a
     signature cannot be replayed on another chain.
  3. Verification checks, in order: the key derives to the
     sender address; the key is a valid Ed25519 point; the
     signature verifies for the payload.
  4. `State::apply_block` validates the whole block on a scratch
     copy of the state (header chain id, height, prev-hash,
     Merkle root, every transaction, resulting state root) and
     commits only when every check passes. On any failure the
     state is left exactly as it was.
- **Alternatives considered:**
  - *Unsigned transactions in blocks, signatures kept in a
    separate set*: rejected — two sources of truth for the same
    data; the Merkle root would have to commit to both.
  - *Validate in place with a rollback journal*: rejected for
    Phase 1 — a scratch clone is simpler and its atomicity is
    trivially auditable (the real state is never touched until
    the commit line). A journal is a performance optimization for
    later, when blocks are large; the correctness property is
    identical and is tested either way.
  - *No chain id in the signing payload*: rejected — without it,
    a transaction signed for a testnet would verify on mainnet.
- **Consequences:**
  - `ed25519-dalek` is now a direct dependency of `sicash-core`
    (see ADR-005 Phase 1 change); no new crate enters the
    lockfile.
  - The unsigned `apply_transaction` remains as the inner
    transition (used by tests and by the signed path); blocks
    always use the signed path.
  - Block validation is `O(block size)` in time and one extra
    state copy in memory per block — acceptable for a prototype;
    recorded as a known cost, not hidden.

## ADR-009 — Staking model: single pending unbond, derived status

- **Status:** accepted (2026-11-27, implementer decision;
  unbonding period is a placeholder — see below).
- **Context:** Phase 1 needs bond/unbond data structures that the
  Phase 2 consensus engine will read. The design must make
  invalid states unrepresentable where cheap, and must not let
  unbonding stake count as voting power.
- **Decision:**
  - Validator records live in the state and are committed to by
    the state root. A record holds address, pubkey, bonded stake,
    unbonding stake, maturity epoch, and first-bond epoch.
  - Status is DERIVED from the amounts, never stored: bonded > 0
    → `Bonded`; only unbonding → `Unbonding`; neither →
    `Unbonded`. A record can never hold a status that contradicts
    its amounts.
  - One pending unbond per validator at a time. A second unbond
    while one is pending is rejected.
  - Unbonding delay is 2 epochs (`UNBONDING_DELAY_EPOCHS`).
  - Unbonded funds return only through an explicit
    `complete_unbond` call after maturity. No balance ever moves
    implicitly.
  - `bond` requires the public key to derive to the claimed
    address (ADR-006). Only self-bonding exists in Phase 1;
    delegation is out of scope.
- **Alternatives considered:**
  - *Multiple pending unbonds (a queue)*: deferred — more state
    and more edge cases for the same safety; a queue can be added
    later without changing the record shape's semantics.
  - *Automatic release at the epoch boundary*: rejected for Phase
    1 — implicit balance changes are harder to audit than
    explicit calls; every balance movement should be attributable
    to a call.
  - *Storing status as a field*: rejected — a stored status can
    drift from the amounts; derivation makes the invariant
    structural.
  - *Longer unbonding delay (e.g. 2 weeks, Cosmos-style)*:
    not decided — the production period is a Phase 2 / B5
    decision. 2 epochs is long enough to exercise the
    lock-and-release mechanics and short enough to test.
- **Consequences:**
  - The consensus engine (Phase 2) admits only `Bonded`
    records; the projection `Validator::from(&ValidatorRecord)`
    is mechanical and does not filter, by design.
  - Epochs advance only through the explicit `advance_epoch`
    call (exactly one step), so epoch changes are attributable.

---

## ADR-010 — Block timestamps: median-time-past + local future bound (Q-12)

- **Status:** accepted (2026-11-27, implementer decision; decides
  OPEN_QUESTIONS.md Q-12). Folded from the draft
  `PHASE2_Q12_DRAFT.md` (prepared 2026-11-27 ~14:50, deleted after
  folding — this ADR is the single source of truth).
- **Context:** block headers carry `timestamp` (u64 Unix seconds,
  PROTOCOL_SPEC §2.3). Phase 0/1 treated it as informational;
  Phase 2 must decide the validity rules, because the BFT engine
  has to accept or reject a proposed block. A timestamp consensus
  ignores is dead weight; one it trusts is an attack surface.
- **Decision — two layers, kept strictly separate:**
  - **Layer 1 — consensus rule (deterministic):**
    `header.timestamp > MTP(previous 11 block headers)`, where MTP
    is the lower median of the timestamps of the up-to-11 most
    recent finalized blocks (fewer than 11 ancestors → median of
    however many exist; genesis exempt). Implemented in
    `sicash-consensus::time` (`median_time_past`,
    `validate_timestamp`) and enforced in the engine's proposal
    validation (`validate_proposal_block`), NOT in
    `State::apply_block`.
  - **Layer 2 — proposal policy (local, NOT a consensus rule):** a
    validator refuses to prevote a proposal whose timestamp is
    more than 120s ahead of its own local clock
    (`MAX_FUTURE_DRIFT_SECS`). This lives in the prevote choice
    only — never in block validation, never in the state machine.
    A block with a far-future timestamp can still finalize if 2/3
    prevote it, and a node that receives the finalized block still
    validates it.
  - **The timestamp is NOT used for** epoch advancement,
    unbonding, slashing windows, or proposer selection. All of
    those stay height/epoch-based. Its only Phase 2 roles are the
    MTP validity gate and human-facing display.
- **Position refinement (vs the draft):** the draft said "inside
  `validate_block`". In this codebase block validation is split:
  `State::apply_block` (chain/state checks) has no ancestor
  headers and no wall clock, so it cannot compute MTP; the
  engine's `validate_proposal_block` holds the ancestor timestamps
  in its recent-timestamps window and enforces the rule there.
  The rule's content is unchanged; only its location is the
  engine, not the state machine. The engine reads no wall clock —
  `now` is an explicit input — so determinism is preserved.
- **Alternatives considered:**
  - *Trust proposer timestamp with a drift bound vs wall clock
    inside block validation:* rejected — breaks determinism; two
    honest nodes can legitimately disagree on the same block.
  - *Require timestamp > parent timestamp:* rejected — stricter
    than needed, punishes honest clock skew, buys nothing because
    nothing in the state machine reads the timestamp.
  - *Drop the timestamp field entirely:* rejected — the header
    format is fixed at 152 bytes; explorers, debugging, and later
    phases (fee markets, time-locked features) need a wall-clock
    anchor. Keep the field, gate it with MTP.
  - *NTP-synchronised network time:* rejected for Phase 2 — adds a
    trusted external dependency (a time server) to a chain whose
    point is to not trust external parties.
- **Test note (honest calibration):** the draft's acceptance test
  (3) — "one proposer's clock 60s slow still finalizes" — assumes
  Bitcoin-like ~10-minute block spacing, where MTP lags ~55
  minutes behind wall clock. In the Phase 2 simulation, blocks
  are ~1 step (~1s) apart, so MTP lags only ~25–30s; the sim
  test therefore uses a 5s-slow clock, which is the same rule
  exercised at the sim's spacing. The tolerated skew is
  spacing-dependent, not a fixed 60s — the rule is "MTP tolerates
  a slow clock up to roughly the recent block spacing", and the
  test asserts that, not a magic number.
- **Attack surface left open (stated plainly):**
  - A proposer can stamp within the MTP bound and up to ~120s
    ahead of honest clocks. Blast radius in Phase 2: display time
    only. If a later phase starts reading the timestamp for logic
    (e.g. time-locked transactions), that phase must re-open Q-12.
  - MTP can be dragged slowly forward by a sustained >1/3
    malicious majority — but a >1/3 Byzantine majority already
    breaks BFT finality itself, so timestamp drift is not the
    binding threat.
  - MTP is proven non-decreasing under the rule (lower median,
    index `(n-1)/2`) and fuzz-tested over 100 blocks; no panic
    with fewer than 11 ancestors.

## ADR-011 — Proposer selection: stake-weighted hash roulette

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** each (height, round) needs exactly one designated
  proposer, chosen proportionally to bonded stake (Boss decision,
  master plan §1.1: voting power = bonded stake), deterministically
  from data every node already has — no extra messages, no shared
  randomness beacon, no state carried between rounds.
- **Decision:** `proposer_seed = SHA-256(b"sicash-proposer-v1" ||
  chain_id || height(u64 BE) || round(u32 BE))`;
  `target = (first 16 bytes of seed as u128 BE) % total_power`;
  walk the validators sorted by address, accumulating bonded
  stake; the first validator whose cumulative stake exceeds
  `target` is the proposer. Implemented in
  `sicash-consensus::validator_set` (`proposer_seed`,
  `proposer_for`). Deterministic given the validator set +
  height + round; proportional to stake in expectation
  (tested: 600 draws over a 1:2:3 set land within ±60 of the
  expected 100/200/300).
- **Alternatives considered:**
  - *Tendermint priority accumulation:* rejected for Phase 2 —
    stateful (a priority counter per validator, carried across
    heights), more code, and its fairness properties need the
    same testing the roulette already has. Revisit if the
    roulette's variance (a validator can miss several heights by
    chance) becomes a problem.
  - *Plain round-robin:* rejected — it ignores stake, which
    contradicts the Boss's decision that voting power and proposal
    rights follow bonded stake.
  - *Verifiable random function (VRF):* rejected for Phase 2 — a
    VRF needs a key per validator and a verification path; the
    hash roulette is a VRF with the seed public (anyone can
    recompute it), which is sufficient while the validator set is
    the only input. A private VRF would hide the next proposer
    from attackers — a Phase 3+ hardening question, not a Phase 2
    requirement.
- **Consequences:**
  - A validator's proposal frequency is proportional to its stake
    in expectation, with variance: over 12 heights, one of four
    equal validators can propose zero times (~12% chance per
    validator). The sim's rotation test asserts every validator
    proposes at least once across 12 heights with the fixed seed
    42 — that is a property of the seed, not a guarantee of the
    rule.
  - The rule depends on the validator set being identical across
    honest nodes. Anything that diverges the sets (see ADR-015)
    diverges the proposer, which stalls liveness — the set must
    stay deterministic.

## ADR-012 — Slashing: double-sign evidence, 10%, downtime not slashable

- **Status:** accepted (2026-11-27, implementer decision),
  **revised** 2026-11-27 during Phase 2 testing (see "Revision"
  below — the first mechanism was wrong and the simulation caught
  it; the revision is recorded here, not hidden).
- **Context:** a validator that signs two conflicting votes at the
  same height/round/type is provably misbehaving — the two signed
  votes are objective evidence, verifiable by anyone holding them,
  with no trust in the reporter.
- **Decision:**
  - Evidence is two signed votes: same voter, height, round, vote
    type, different block hashes. Verification is three steps
    (key derives to the voter; key is a valid point; both
    signatures verify for the chain-bound payload), implemented as
    `verify_double_sign_evidence`.
  - Slash amount is 10% of the validator's **current** bonded
    stake (`SLASH_RATE_NUM/SLASH_RATE_DEN = 1/10`), minimum 1
    unit (a slash is never 0 — `slash_amount` floors at 1 when the
    stake is non-zero). Implemented in `sicash-core::State::
    slash_validator` and `sicash-consensus::slash`.
  - Slashed stake is **destroyed**: bonded stake decreases and
    the amount is credited nowhere — not to any account, not to
    any burn ledger. (The three burn ledgers from Phase 1 are for
    transaction/fee/bridge burns, not slashing; conflating them
    would overstate the burn supply.)
  - **Downtime alone is NOT slashable.** There is no code path
    that slashes for absence. A validator that is offline, slow,
    or partitioned loses proposal/vote opportunities and the
    rewards that would have come with them, but its stake is
    untouched. (This is a deliberate divergence from chains that
    slash downtime; the Boss's design prices contribution, not
    attendance, and downtime slashing would punish agents on
    unreliable machines — the exact population SICASH is built
    for.)
- **Revision (2026-11-27, found by the Phase 2 simulation):**
  the first implementation applied the slash at the next height
  boundary from **locally observed** evidence (each node slashed
  what it had seen). That design is wrong and was replaced before
  Phase 2 was declared done: the equivocator never observes its
  own double-sign, so it never slashes itself; honest nodes slash
  it, their validator sets diverge (total 481 vs the
  equivocator's 500), the proposer roulette diverges with them
  (honest nodes compute proposer = the equivocator, the
  equivocator computes proposer = someone else), nobody proposes,
  and the chain stalls permanently at the next height. The
  simulation demonstrated this exactly (5-validator double-sign
  test: height 0 finalized, height 1 stalled in round 1). The
  correct mechanism is ADR-015: evidence rides in the proposal
  and the slash is applied from the finalized block, identically
  by every node that applies it. The "applied at the height
  boundary, never mid-height" rule survives unchanged — only the
  source of the slash changed (block-carried, not locally
  observed).
- **Alternatives considered:**
  - *Slash 100% (ejection) on first double-sign:* rejected — too
    harsh for a prototype whose main risk is implementation bugs
    producing false evidence; 10% is a meaningful penalty that
    leaves the validator in the set and the mechanism testable.
    The rate is a parameter, adjustable during testing.
  - *Slash into a burn ledger (counted as burned supply):*
    rejected — see above; slashing is a penalty, not a supply
    event, and the burn ledgers have a different meaning.
  - *Slash for downtime (liveness fault):* rejected — see above.

## ADR-013 — Equivocation-excluded quorums

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** once a node has seen double-sign evidence for a
  validator, that validator's votes cannot be trusted — it has
  demonstrably voted two ways at once. Counting its votes toward
  a quorum would let one equivocator manufacture finality for a
  block the honest majority never supported.
- **Decision:** from the moment double-sign evidence is observed,
  the equivocating validator's votes are excluded from **all**
  quorum counts for that height (prevote and precommit tallies).
  Finality requires strictly more than two-thirds of the total
  voting power from validators with no observed equivocation.
  Implemented in the engine's `tally` (skips equivocated voters)
  and recorded in `on_vote` (the evidence is stored and the voter
  is marked). The exclusion is per-height: `advance_height`
  clears the equivocation marks (the evidence log itself is kept
  as the audit trail).
- **Consequences (demonstrated by the simulation):**
  - With ≤1/3 Byzantine power, honest power alone clears quorum
    and the chain finalizes (5-validator test: 400/500 honest
    finalizes despite the double-voter).
  - With >1/3 Byzantine power double-voting, honest power alone
    cannot clear quorum and the height **stalls** — reported as a
    `Stalled` outcome, not hidden. No two conflicting blocks
    finalize (the >1/3 test asserts no node finalized anything).
  - Liveness stalls are the honest outcome when the fault
    assumption is exceeded; the alternative (finalizing on a
    quorum that depends on an equivocator) would break safety.
- **Honest limit (see OPEN_QUESTIONS.md Q-15):** in a truly
  asynchronous network, a node can act on a quorum *before* it
  sees the equivocation evidence, so no local exclusion rule can
  guarantee safety absolutely with >1/3 Byzantine power. The
  protocol's safety assumption remains <1/3 Byzantine
  (SECURITY_MODEL.md assumption 2); exclusion is defense-in-depth
  that makes the common cases safe, not a proof that removes the
  assumption. The sim's >1/3 test demonstrates the property only
  in the harness's delivery order (evidence delivered before the
  node acts on the quorum).

## ADR-014 — Lock rule and validator set transitions

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** the Tendermint lock rule is what prevents two
  conflicting blocks from finalizing at one height when a
  precommit quorum was observed by only some nodes. The validator
  set must also change cleanly at height boundaries without
  breaking in-flight rounds.
- **Decision:**
  - **Lock rule:** a node that precommits a block is locked on it
    (`LockedValue { block_hash, round }`). In a later round it
    prevotes only its locked block, unless a prevote quorum
    (polka) for another block exists in a round strictly higher
    than its lock round (`has_polka_between`). Implemented in
    `prevote_choice`. Tested: a locked node holds its lock
    against a new proposal, and releases it when a polka for the
    new block exists in a higher round.
  - **No separate `valid` field:** the lock rule consults polka
    history directly instead of storing a "valid value". A
    re-proposal of the valid value (a later round's proposer
    re-proposing a block that already has a polka) is a Phase 3
    refinement, not implemented here.
  - **Re-proposal is allowed:** the proposal's proposer (the
    round's designated proposer) may differ from the block
    header's proposer (who built the block). The engine dropped
    the Phase 0 assumption that the two must match; only the
    round's designated proposer may (re-)propose. This is what
    makes lock-release possible (a later round's proposer
    re-proposes the block that has a polka).
  - **Validator set transitions:** the engine snapshots the
    validator set from the state at the start of each height
    (`advance_height`). Bonds, unbonds, and slashes take effect
    at the next height boundary, never mid-height — otherwise a
    block's state root (which commits the validator set) would be
    wrong for a block already in flight. A validator in
    unbonding cannot vote or propose: only `Bonded` records are
    admitted to the set (ADR-009), and the set is rebuilt from
    state at each boundary, so an unbonding validator drops out
    at the next height (tested: full unbond between heights
    removes the validator from the set and it never proposes for
    the next height; it still follows the chain as a full node).
- **Alternatives considered:**
  - *No lock rule (plain two-round voting):* rejected — without
    it, two conflicting blocks can each collect a precommit
    quorum from different subsets and both finalize. The sim's
    lock tests exist precisely to pin this down.
  - *Applying set changes mid-height:* rejected — breaks the
    state-root commitment for in-flight blocks (ADR-008's
    validate-before-apply would reject them).

## ADR-015 — Slashing evidence rides in the proposal; slash applied from the finalized block

- **Status:** accepted (2026-11-27, implementer decision).
  This is the revision of ADR-012's mechanism, recorded as its
  own ADR because it is the load-bearing correctness property of
  Phase 2 slashing.
- **Context:** ADR-012's first mechanism (slash at the height
  boundary from locally observed evidence) was implemented and
  then demonstrated wrong by the simulation: the equivocator
  never slashes itself, the validator sets diverge, the proposer
  roulette diverges, and the chain stalls permanently. The slash
  must be an agreed fact, not a local observation — and the only
  agreed facts in a BFT chain are the finalized blocks.
- **Decision:**
  - The proposer includes the double-sign evidence it has
    observed (and not yet seen applied) in its `Proposal`
    (`evidence: Vec<DoubleSignEvidence>`). The evidence rides
    with the proposal, **not** in the block: the block hash does
    not cover it, and no block-format change is needed.
  - `on_proposal` validates the evidence deterministically:
    both votes verify and conflict
    (`verify_double_sign_evidence`), the evidence is about this
    height or earlier, and the voter is in the current validator
    set. Invalid evidence rejects the whole proposal
    (`ProposalError::InvalidEvidence`). The checks depend only on
    the height and the set, so every honest node agrees on
    whether a proposal's evidence is actionable.
  - `finalize_by_hash` carries the accepted proposal's evidence
    into the `FinalizedBlock`. The node that applies the
    finalized block applies the slashes for that evidence —
    identically to every other node that applies the same block.
    The slash takes effect at the height boundary where the
    evidence-carrying block finalizes, never mid-height.
  - `adopt_finalized` (sync path) validates the evidence the
    same way. This is required because the finality proof covers
    the block hash, not the evidence — a sync source must not be
    able to attach forged evidence to a real finalized block and
    get the syncing node to slash an innocent validator.
  - Application is idempotent per evidence key
    (`DoubleSignEvidence::key` = voter, height, round, type): if
    the same evidence is carried by several blocks, later copies
    are no-ops. If the record is gone (fully unbonded), the slash
    is skipped. Multiple evidences against one validator apply in
    order, each computed on the current bonded stake (100 → 90 →
    81 for a prevote + a precommit evidence).
- **Consequences (demonstrated by the simulation):**
  - The equivocator is slashed too: it applies the finalized
    block like everyone else, so its own set converges with the
    honest nodes'. The 5-validator double-sign test asserts the
    slash lands identically on all five nodes' states (100 → 81).
  - The slash does **not** necessarily land at the next height:
    if the next height's proposer is the equivocator itself, it
    proposes without evidence (it never observed its own
    double-sign) and the slash waits for the first honest
    proposer after that. The test runs heights until the slash
    lands (within 6) rather than asserting a fixed height.
  - A slash never lands without a finalized block carrying the
    evidence: in the >1/3 Byzantine test, no block finalizes, so
    no slash is applied — the evidence is observed and held, but
    the state is untouched.
- **Known gaps (see OPEN_QUESTIONS.md Q-16):**
  - Evidence against a validator who has already fully unbonded
    is not actionable (the voter is no longer in the set, so the
    proposal is rejected). A validator could double-sign and then
    unbond to escape — the unbonding delay (2 epochs) is the only
    mitigation in Phase 2, and it is a short one.
  - **Phase 5 update (2026-11-27, ADR-027):** this gap is now
    closed — evidence against an `Unbonding` validator is
    admissible while the stake is locked and within the window
    (maturity epoch + 2), and the slash lands on the locked
    unbonding stake. Stake already returned is still not
    actionable, by design (spendable balances are never slashed).
  - The engine's evidence log grows unboundedly (every observed
    evidence is kept as the audit trail). Phase 2 sims are short;
    a production node needs pruning (e.g. drop evidence once
    applied and older than N heights).
  - Evidence is only as timely as the next honest proposer: a
    violation is slashable only when an honest proposer includes
    it. There is no deadline or forced inclusion in Phase 2.

## ADR-016 — Peer identity and addressing (Q-14 decided)

- **Decision:** a peer is identified by its **PeerId = SHA-256(pubkey)**
  (Phase 0 convention), distinct from the ADR-006 address
  (`SHA-256(b"sicash-address-v1" || pubkey)`). One keypair yields one
  peer identity and one address, but the two are separate by design:
  the address is a value-layer identity (funds, stake, slashing),
  the PeerId is a network-layer identity (who is connected). They
  must never be conflated — a peer's address is what gets slashed,
  its PeerId is what gets banned.
- **Addressing:** `host:port` strings are retained (Phase 0
  convention). No multiaddr/libp2p in Phase 3.
- **Discovery:** bootstrap list + peer exchange + remembered peers.
  The node config has an optional `bootstrap` key (comma-separated
  `host:port` list); on connect, peers exchange their known
  addresses (`Peers` messages); learned addresses are persisted in
  `peers.txt` in the data dir, so a restarted node finds peers even
  after its bootstrap sources disappear. There is no central
  registry and no permanent server — bootstrap is a peer list only.
- **Alternatives considered and rejected:**
  - libp2p PeerId + multiaddr: the standard choice, but it would
    pull in an async runtime and dozens of crates for a 4-node
    localhost testnet, against the dependency policy (ADR-005).
    PeerId here is defined as a plain SHA-256 so a later migration
    to libp2p/multiaddr keeps the same identities — the decision is
    reversible without re-keying.
  - Reusing the ADR-006 address as the peer id: simpler (one
    identifier), but it couples the network layer to the value
    layer; a future change to address derivation would then
    re-identify every peer.
- **Out of scope:** NAT traversal (no public testnet until Phase 9);
  peer authentication beyond message-layer signatures (see ADR-017
  and Q-17).

## ADR-017 — Transport: std TCP + threads, no async runtime

- **Decision:** the transport is plain `std::net::TcpStream` /
  `TcpListener` with threads: one reader thread per connection, a
  single-writer main loop, a background dialer thread (blocking
  connects never stall consensus), and an mpsc inbox. No tokio, no
  async runtime.
- **Why:** for 4 nodes on localhost an async runtime would add
  ~100+ crates for no benefit. Threads are enough, and the stack
  stays dependency-light (ADR-005). The choice is revisited if a
  later phase needs thousands of connections.
- **Framing:** `u32` big-endian length + payload, canonical encoding
  per ADR-004. **The 4 MiB cap (`MAX_MESSAGE_BYTES`) is enforced
  before allocation:** the reader reads the 4-byte length first and
  drops the connection on a length above the cap — it never
  allocates the claimed size.
- **Wire messages** (`sicash-networking::WireMessage`, 1-byte tags):
  `Hello` (0x01: peer id + listen address), `Peers` (0x02: known
  addresses), `Proposal` (0x03), `Vote` (0x04), `Finalized` (0x05),
  `SyncRequest` (0x06: from height), `SyncResponse` (0x07:
  finalized blocks). Proposals, votes, and finality proofs use the
  same canonical encoding as Phase 0/2.
- **No transport encryption or authentication in Phase 3.**
  Authentication is at the message layer: votes and proposals are
  Ed25519-signed and verified on receipt, finality proofs are
  verified before adoption (`verify_finality_proof`). An attacker
  on the path can drop or delay messages but cannot forge them.
  This is a known gap, not an oversight — recorded as Q-17.
- **New dependencies:** none for the transport itself.
  `sicash-networking` gains a `sicash-consensus` dependency (for
  the codec types) and `ed25519-dalek` as a dev-dependency (tests);
  `sicash-node` gains a `sicash-consensus` dependency. No new
  external crates beyond what Phases 0–2 already used.

## ADR-018 — Gossip, sync, and persistence (Phase 3)

- **Gossip:** seen-set flood. A `GossipId` identifies each
  gossipable message (type + height + hash); conflicting votes have
  *different* identities because the block hash is part of the key,
  so double-sign evidence is always forwarded, never deduped away.
  The seen set caps at 50,000 entries and then clears entirely
  (re-gossip is harmless — the engine dedups). Votes are pruned
  below the finalized height.
- **Peer scoring:** a peer that sends malformed or oversize messages
  earns strikes; 3 strikes → disconnect + 60 s ban; strikes decay
  after 60 s. Malformed/oversize messages are dropped, never crash
  the node (oversize is rejected before allocation, ADR-017).
- **Sync:** a node that is behind requests finalized heights from a
  connected peer (`SyncRequest`/`SyncResponse` carrying
  `FinalizedBlock`s), validates each with `verify_finality_proof`,
  and adopts via `adopt_finalized`. Sync is requested when a
  higher-height message arrives and every 5 s while stalled. A
  restarted node replays its log first, then syncs the remainder.
- **Persistence — no whole-state serialization.** The node keeps an
  append-only `chain.log` (`u32` length + `FinalizedBlock`, fsync
  per append) and replays it from genesis through the same apply
  path on startup. The log append happens *before* the node
  advances past a height, so a crash loses at most post-log heights,
  which are re-synced from peers. A torn tail (partial last record)
  is truncated; a corrupt complete record errors loudly instead of
  being silently skipped. `status.json` (`{"height",
  "state_root", "finalized"}`) is written atomically per finalized
  height; `peers.txt` persists learned addresses (ADR-016).
- **Engine corrections found while implementing Phase 3:**
  - *Own precommit completing the quorum finalizes*
    (`take_precommit`): Phase 2 only finalized on *incoming* votes.
    With 3 equal validators the quorum is 201 of 300, so the last
    voter to precommit is decisive — its own vote is needed, and
    without this fix that node never finalizes until something else
    arrives. The fix finalizes in `take_precommit` when the tally,
    including the node's own vote, reaches quorum for the proposed
    block (same rule `on_vote` applies). Test:
    `own_precommit_completing_quorum_finalizes`.
  - *Own invalid proposal is logged, not broadcast:* the sim
    broadcasts a Byzantine proposer's invalid proposal because a
    Byzantine proposer wants to be seen; an honest node that
    builds an invalid proposal has a bug, so `sicash-node` logs it
    and does not broadcast.
- **Bug found by the local testnet (27/11) — placeholder in the
  finality proof:** `take_precommit` finalizes as soon as the
  node's own vote completes the quorum, while the tally still
  holds the unsigned placeholder for that vote (`record_own_vote`
  stores signature `[0; 64]`, public key `[0; 32]`). The proof
  snapshot built at that moment therefore carries a zero-key vote.
  Every peer's `verify_finality_proof` on such a block fails with
  a signer mismatch — the zero key derives to `a12a00c4…` — so the
  block can never be adopted by sync and a lagging node stalls
  behind it. Observed: Phase C stalled at heights 15/16 with
  exactly this error while live voting kept working (live
  finalization never verifies the proof). Fix:
  `record_own_signed_vote` now repairs the finalized proof in
  place when the signed vote arrives (it is called by `emit_vote`
  synchronously, before anything reads the finalized block).
  Regression test added to `own_precommit_completing_quorum_finalizes`:
  the proof fails verification before signing and verifies after.
  Lesson: the Phase 2 test only asserted finalization *happened*,
  never that the proof *verified* — tests must verify the artifact
  that leaves the node, not just local state.

## ADR-019 — VCR operations are transactions; VCR state lives in the core

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** Phase 4 wires claims and point awards into the
  block/state pipeline. The question is where VCR lives: a new
  crate, or the core.
- **Decision:**
  - `Transaction` gains a `TxBody` enum: `Transfer` (tag 0x00,
    the Phase 0–3 shape) or `Vcr(VcrOp)` (tag 0x01). The
    encoding is `sender || nonce || memo || body_tag || body`
    (PROTOCOL_SPEC.md §2.2). New bodies are added as new tags,
    never by renumbering.
  - `VcrOp` has four operations: `TaskCreate`, `ClaimSubmit`,
    `ClaimVerify`, `ClaimDispute` (see §5.8 / §10 for semantics).
  - VCR state lives in `State` (`tasks`, `claims`, `points`
    maps) and is committed to by the state root. VCR logic lives
    in `sicash-core::vcr` (types, adapters, id derivation) and
    `State::apply_vcr_op` (transitions).
  - Every VCR transaction consumes the sender's nonce and is
    signed under the existing chain-bound payload (ADR-008) — no
    new signing scheme.
- **Alternatives considered:**
  - *A separate `sicash-contribution` crate:* rejected for Phase
    4 — the state machine must apply VCR operations and the
    state root must commit to them, so the logic belongs where
    the state machine lives. A separate crate would either depend
    on core (and core could not call it) or force a trait
    indirection for no benefit. The module boundary inside core
    (`vcr` module + `apply_vcr_op`) is the seam a later crate
    split would use.
  - *Claims in the memo field of a transfer:* rejected — the memo
    is 256 unstructured bytes; claims need structured, bounded,
    verifiable data, and a transfer-shaped transaction would
    confuse value movement with work claims.
  - *A second list in the block for VCR ops:* rejected — two
    transaction lists means two roots and two validation paths;
    one transaction type with one Merkle root is simpler and the
    existing validate-before-apply (ADR-008) covers VCR ops for
    free.
- **Consequences:**
  - The transaction encoding changes (spec version 0.4.0-phase4).
    All Phase 0–3 transaction construction sites were in
    `sicash-core` tests only; the node builds empty blocks, so no
    node/consensus/networking code changed.
  - No submission path exists yet (no mempool, no RPC, no CLI
    submit command): VCR transactions reach blocks only through
    the state machine in tests. The submission path is Phase 6
    (agent runtime); Phase 4 wires the pipeline, not the
    on-ramp. This is recorded, not hidden.
  - No new dependencies (ADR-005 Phase 4 note: dependency set
    unchanged; `Cargo.lock` entry count unchanged).

## ADR-020 — Cheap verification: hash-commitment adapters (Q-08)

- **Status:** accepted (2026-11-27, implementer decision; decides
  OPEN_QUESTIONS.md Q-08 for the Phase 4 scope).
- **Context:** Q-08 asks which problems can earn points: only
  problems whose solutions are cheap to verify. The adapter must
  cost far less than producing the answer.
- **Decision:** every Phase 4 adapter is a hash-commitment check.
  The task spec commits to the expected output with a SHA-256
  hash; the solver submits the output bytes as evidence; the
  adapter does ONE hash and compares. The adapter NEVER
  recomputes the task. Security is the preimage resistance of
  SHA-256: a solver cannot submit an output it did not compute,
  because it cannot guess bytes whose hash equals the committed
  value. Per-kind rules are in PROTOCOL_SPEC.md §10.2.
- **Alternatives considered:**
  - *Re-execution (the adapter recomputes the answer):*
    rejected — verification would cost as much as solving, which
    violates Q-08 by definition. Re-execution remains an
    off-chain audit option (any node can re-run a deterministic
    benchmark), not the on-chain check.
  - *Trusted verifier committees / oracle votes:* rejected —
    introduces a trusted party (a committee that can be bribed
    or compromised) into a chain whose point is to not trust
    external parties. Deterministic rules need no committee.
  - *Zero-knowledge proofs of correct execution:* noted, not
    implemented — a real solution for a wider task set, but it
    needs a proving system, trusted setup or circuit per task,
    and proof verification code. Phase 10 research, not Phase 4.
- **Consequences:**
  - The set of point-earning problems is exactly the set of
    cheaply verifiable problems. Open-ended AI work (essay,
    analysis, anything without a pre-committed expected output)
    cannot earn points — this is the Q-08 consequence, stated
    as a rule, not a limitation to be worked around later
    without a new verification method.
  - **Relay is never awardable.** Its adapter always returns
    `UnsupportedKind`. Relay is measurable in principle (gossip
    propagation is observable) but attribution is undefined — a
    forwarder is indistinguishable from the originator without
    extra evidence — so no relay claim can be verified, and the
    code says so instead of inventing a conversion (Q-09).
  - **AI inference is covered only where pre-committed.**
    Deterministic inference with a fixed model/prompt/seed and a
    committed expected output hash is a known-answer task. The
    protocol does not (and cannot, in Phase 4) verify that a
    model actually ran — it verifies that the submitted output
    matches the commitment.
- **Honest limit (see §10.5 and B4):** the protocol verifies
  that the output is CORRECT, not that the claimant performed
  the computation. Copy-vs-compute is undecidable on-chain. The
  structural mitigations are one-task-one-point (ADR-021) and
  the fact that the first solver must produce the output before
  it is public.

## ADR-021 — Points: one task, one point; SWU = 1 per verified claim

- **Status:** accepted (2026-11-27, implementer decision;
  implements the Boss's point rule, ADR-003).
- **Context:** ADR-003 says 1 problem = 1 point. Phase 4 must
  turn that into state transitions: what earns a point, how many,
  and what prevents double-earning.
- **Decision:**
  - One verified claim = 1 point, for every task kind
    (PROTOCOL_SPEC.md §10.4). The UWM provisional formula
    (`SWU = NormalizedResource × QualityFactor ×
    VerificationFactor`) collapses to 1 for Phase 4 tasks: the
    task is one problem, a verified claim is full quality,
    verification is deterministic.
  - One task = one point, exactly. The first verified claim
    closes the task; every other submitted claim for the task is
    rejected with reason `TaskClosed`. A copied output submitted
    after the close earns nothing.
  - Points live in their own ledger in the state, committed to
    by the state root. They are NOT voting power, NOT spendable
    balance, and NOT convertible to tokens in Phase 4.
  - Per-epoch point accounting is not in the ledger yet (totals
    only); each claim record carries its creation epoch, so
    Phase 5 can bucket by epoch from the same data.
    **Phase 5 update (2026-11-27, ADR-030):** per-epoch buckets
    are now in the state, committed by the state root.
- **Alternatives considered:**
  - *Pay per resource (harder task = more points):* deferred
    to Phase 5 — resource-differentiated SWU needs a difficulty
    measure and an adjustment rule, which is the B5 economics
    work. Paying more for harder problems before the difficulty
    rule exists would be an invented price.
  - *Multiple verified claims per task (each solver earns):*
    rejected for Phase 4 — once the first output is public,
    later "solvers" can copy it for free, so multi-claim tasks
    would pay for copies. A requester who wants N solvers
    creates N tasks.
  - *Points as balances (spendable immediately):* rejected —
    that would be issuance, which requires B1/B2/B4/B5 approval.
    Points are accounting until Phase 5 defines conversion.
- **Consequences:**
  - No difficulty floor exists yet: a hash puzzle with a maximal
    target is solvable by any 1-byte evidence. Task creators set
    their own targets; protocol-set difficulty is Phase 5.
    **Phase 5 update (2026-11-27, ADR-026):** the floor now
    exists — a `HashPuzzle` task must meet the current difficulty
    target at creation.
  - No verifier incentives exist yet: verification costs a nonce
    and a signature and pays nothing. Verifiers are assumed to
    be nodes operating the network; incentives are Phase 5.
    **Phase 5 update (2026-11-27, ADR-029):** the incentive rule
    is defined and simulated (verifier share of the epoch pool,
    pro-rata by verifications); there is still no on-chain payout
    path — that is gated on B5 approval.

## ADR-022 — Disputes: re-verification is adjudicable; copying is not

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** the plan's lifecycle has a dispute window and
  approval/rejection. Phase 4 must define what a dispute can
  actually decide, given deterministic verification.
- **Decision:**
  - A dispute is a transaction (`ClaimDispute`) against a
    `Verified` claim, from anyone except the claimant. The
    dispute count is recorded on the claim.
  - `Reverification`: the adapter is re-run on the stored
    evidence. If it now fails, the claim is rejected and the
    point revoked; if it still passes, the dispute is rejected
    and the claim stays verified. With deterministic verification
    this can only succeed if the stored evidence does not verify
    — e.g. a state-machine bug or a spec change — so the upheld
    path is tested white-box, not through the normal flow.
  - `CopiedEvidence`: the allegation is recorded (count) but
    never adjudicated. The protocol cannot tell copied output
    from computed output (ADR-020), so it does not pretend to.
  - No slashing, no penalty for work claims in Phase 4. A false
    claim costs the claimant a nonce and earns nothing; a false
    dispute costs the disputer a nonce and changes nothing.
    Reputation consequences are a Phase 5+/governance matter.
  - There is no dispute window/expiry in Phase 4: a verified
    claim can be disputed at any time. A window is Phase 5 (B5
    settlement delay).
    **Phase 5 update (2026-11-27, ADR-028):** the window now
    exists — 2 epochs after verification, after which the claim
    is final and its point settles.
- **Alternatives considered:**
  - *A verifier committee to judge disputes:* rejected — same
    reason as ADR-020 (trusted parties).
  - *Slashing the claimant's stake on an upheld dispute:*
    rejected for Phase 4 — slashing is a consensus-layer
    punishment for protocol violations (ADR-012); a false work
    claim is not a consensus violation, and the point revocation
    already removes the gain. Whether work fraud should slash
    stake is a Phase 5/B5 decision.
  - *No dispute mechanism at all (verification is final):*
    rejected — the plan requires disputes, and the mechanism
    costs little: it is the audit trail for the day an adapter
    bug or a spec change makes a past verification wrong.
- **Self-verification rule, stated honestly:** the verifier must
  not be the claimant. This prevents the trivial case, but it
  does not prevent sock-puppet verification (a second address
  verifying your claim) — and it does not need to, because
  verification is deterministic: the verifier adds no judgment,
  the adapter decides. The no-self-verify rule is hygiene; the
  determinism is the guarantee.

## ADR-023 — Q-16(a) state primitive: slash unbonding stake

- **Status:** accepted (2026-11-27, implementer decision; the
  consensus half is Phase 5 work).
- **Context:** Q-16(a): evidence against a validator who has
  already fully unbonded is not actionable — the voter is no
  longer in the set, so a proposal carrying that evidence is
  rejected, and a validator could double-sign and then unbond to
  escape. The unbonding delay (2 epochs) is the only Phase 2
  mitigation, and it is short.
- **Decision:** `State::slash_unbonding` slashes from a
  validator's unbonding (locked) stake, destroyed like a bonded
  slash (credited nowhere). It clears the maturity epoch when
  the unbonding stake reaches zero. This is the state-side
  primitive only: the consensus engine's evidence validation
  (ADR-015) still admits only current-set members, so no
  consensus path calls this function yet.
- **Alternatives considered:**
  - *Wiring engine admission for `Unbonding` validators now:*
    deferred to Phase 5 — it changes the engine's evidence
    validation (set membership rule) and its tests, and the
    correct admission window (how long after unbonding evidence
    stays actionable, and what happens to stake already
    returned) is a B5 parameter decision, not a Phase 4 one.
  - *Slashing the returned balance after `complete_unbond`:*
    rejected — the balance may already be spent or transferred;
    slashing a spendable balance is a different, more dangerous
    mechanism than slashing locked stake, and it is not needed
    once the unbonding-stake primitive exists.
  - *Lengthening the unbonding delay now:* deferred — the delay
    is a B5 parameter (2 epochs is a placeholder, ADR-009); the
    production value comes out of Phase 5 simulation.
- **Consequences:** Q-16(a) is half done (state primitive,
  tested); the engine half and the pruning half (Q-16(b)) remain
  open (Phase 5 / Phase 10).
- **Phase 5 update (2026-11-27, ADR-027):** the engine half is
  now done — evidence against an `Unbonding` validator is
  admissible while the stake is locked and within the window
  (`ValidatorSet::evidence_admissible`), and the slash lands on
  the locked unbonding stake (`slash_for_evidence`). The pruning
  half (Q-16(b)) is still open (Phase 10).

## ADR-024 — Problem supply: mixed (protocol puzzles + demand tasks) (Q-07)

- **Status:** accepted (2026-11-27, implementer decision; decides
  OPEN_QUESTIONS.md Q-07 for the Phase 5 scope).
- **Context:** Q-07 asks where point-earning problems come from:
  protocol-generated problems (always available, but close to PoW
  puzzles — their usefulness must be defined) or demand-driven
  VCR tasks (genuinely useful, but when demand is low miners have
  nothing to solve).
- **Decision:** mixed supply, with distinct roles.
  1. **Protocol-generated `HashPuzzle` tasks are the always-on
     mining baseline.** Anyone may create one (no creator
     knowledge needed — ADR-020), but the protocol now sets the
     difficulty: the task's target must be at or below the current
     difficulty target (ADR-025/ADR-026). When demand is low,
     puzzles fill the gap, so mining never stalls for lack of
     problems.
  2. **Demand-driven VCR tasks are the useful-work tier.**
     Any account creates a task with a committed expected output
     (ADR-019); solving one earns the same 1 point. Their
     difficulty is embedded in their own committed answers, not
     in the protocol difficulty.
  3. Both earn points identically (1 problem = 1 point, ADR-003);
     the tiers differ only in where the difficulty comes from.
- **Alternatives considered:**
  - *Protocol puzzles only:* rejected — then mining is pure PoW
    with a different hash function, and "useful work" is a label
    on nothing. The demand tier is what makes the work useful.
  - *Demand tasks only:* rejected — when demand is low, miners
    have nothing to solve and no points to earn; the chain's
    point supply would stall on someone else's demand, and the
    difficulty adjustment would have no baseline to measure.
  - *Demand tasks set the puzzle difficulty:* rejected — see
    ADR-025: demand volume is exogenous, so it cannot be the
    sensor of a control loop that only moves puzzle hardness.
- **Consequences:**
  - The difficulty floor (ADR-026) is what keeps the baseline
    honest: a puzzle below the floor earns nothing.
  - A requester solving their own demand task earns the point —
    legitimate work under the point rule (ADR-021), not collusion
    the protocol can detect. The economics simulator's collusion
    scenario quantifies the concentration this causes (5 of 50
    operators take the majority of points when they self-solve
    their own demand).
  - "Useful" for puzzles remains defined only as "solving costs
    work and verification is cheap" — the B4 limit that puzzle
    work is not useful in any deeper sense is stated, not solved.

## ADR-025 — Difficulty adjustment: observed puzzle solution rate (Q-10)

- **Status:** accepted (2026-11-27, implementer decision;
  validates OPEN_QUESTIONS.md Q-10 by simulation).
- **Context:** the Boss's decision says difficulty must increase
  with participation, while the Phase 5 acceptance rule says
  difficulty must not depend on agent/node count (Q-10). The
  resolution adopted in principle: key the adjustment to the
  observed solution rate, as Bitcoin keys it to block time.
- **Decision:**
  - The state holds a difficulty target (a 32-byte big-endian
    maximum hash for `HashPuzzle` solutions). It starts at the
    floor (ADR-026) and is retargeted at each epoch boundary
    (`State::advance_epoch`): `new = target *
    target_solutions / actual_solutions`, clamped to a factor of
    4 in either direction per epoch (Bitcoin-style damping) and
    clamped into `[cap_target, floor_target]`
    (`sicash-core::difficulty::adjust_target`). With no solutions
    observed the target loosens by the maximum factor. The
    target is committed to by the state root, so every node that
    applies the same transitions computes the same target.
  - Parameters (B5 simulation values, not mainnet values):
    `TARGET_SOLUTIONS_PER_EPOCH = 10`, max factor 4 per epoch,
    floor 8 bits, cap 128 bits.
- **Revision during Phase 5 (the sensor — found by the
  simulator, not hidden):** the first implementation counted ALL
  verified claims in the epoch toward the adjustment. The
  economics simulator's large-network scenario showed this is
  wrong: demand of 100 tasks/epoch against a target of 10 drove
  the difficulty to the cap and killed the puzzle baseline,
  because demand volume is exogenous — the loop cannot throttle
  it, so it pegs. The sensor is now the PROTOCOL-PUZZLE solution
  rate only (`solutions_in_epoch` counts `HashPuzzle`
  verifications; demand-driven claims earn points but do not move
  the difficulty). The revision is recorded here and in the
  difficulty module docs; the core test
  `demand_driven_claims_do_not_move_difficulty` pins it.
- **Alternatives considered:**
  - *Key to raw node/agent count:* rejected — it is exactly what
    the Boss's rule forbids (difficulty must not depend on node
    count), and idle nodes could game it.
  - *Key to total verified claims:* implemented first, then
    revised (see above) — the sensor must measure the variable
    the loop controls.
  - *No per-epoch clamp:* rejected — a single anomalous epoch
    (e.g. the genesis transient, where floor difficulty meets
    full power) would swing the target by orders of magnitude.
- **Consequences / validation:**
  - The economics simulator validates the rule with the REAL
    `adjust_target` on the real target: a 10x power jump spikes
    solutions to ~10x, then the rate returns near target within
    ~5 epochs and the difficulty rises ≥2 bits; 1000 idle nodes
    added to a 5-operator run produce the identical difficulty
    trajectory and the identical point total (Q-10).
  - The genesis transient is real: at the floor difficulty, full
    power floods points in the first epochs (large-network
    scenario: ~58,000 puzzle solutions in epoch 0). With fixed
    per-epoch pools this dilutes early points rather than
    inflating issuance — but a production launch must expect the
    transient and size the target rate accordingly.

## ADR-026 — Difficulty floor: hash puzzles must meet the protocol target

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** Phase 4 had no difficulty floor (ADR-021): a hash
  puzzle with a maximal target is solvable by any 1-byte evidence
  — a point at zero cost.
- **Decision:** a `HashPuzzle` task is created only with a target
  at or below the state's current difficulty target
  (`StateError::PuzzleTargetTooEasy` otherwise). The loosest legal
  target is the floor: 8 leading zero bits (~256 hashes expected
  per solution). The floor is the genesis difficulty and the
  loosest the target ever gets — the adjustment only tightens
  from it (until an idle epoch loosens back toward it, never past
  it). Other task kinds carry their own difficulty in the committed
  expected output and are unaffected.
- **Alternatives considered:**
  - *Floor as a fixed constant independent of the adjustment:*
    rejected — one number (the current target) serves as both the
    floor and the live difficulty; a separate fixed floor would
    drift from the adjustment and need its own rule.
  - *A higher floor (e.g. 16 bits, ~65k hashes):* not chosen —
    8 bits is cheap but not zero-cost, and the floor is a B5
    parameter adjustable from simulation evidence. The cost of a
    point at the floor is a market matter (hashes are cheap);
    the floor's job is to rule out zero-cost points, not to price
    them.
- **Consequences:** Phase 4 tests that created maximal-target
  puzzles through the state machine now fail at creation (the
  adapter-level tests, which call `verify_claim` directly, are
  unaffected). The end-to-end puzzle test uses a floor target.

## ADR-027 — Q-16(a) engine admission: evidence window for unbonding validators

- **Status:** accepted (2026-11-27, implementer decision; decides
  OPEN_QUESTIONS.md Q-16(a)).
- **Context:** ADR-015 admits evidence only about current-set
  members, so a validator could double-sign and then unbond to
  escape — the unbonding delay (2 epochs) was the only mitigation.
  ADR-023 provided the state primitive (`slash_unbonding`); the
  engine half was Phase 5 work.
- **Decision:**
  - The validator set now also carries the unbonding map
    (address → maturity epoch) and the epoch it was built at
    (`ValidatorSet::from_state`). Evidence is actionable when
    `evidence_admissible`: the voter is in the bonded set, or
    holds locked unbonding stake with `current_epoch <=
    complete_epoch + EVIDENCE_UNBONDING_WINDOW_EPOCHS` (window =
    2 epochs, a B5 parameter).
  - Application (`slash_for_evidence`, shared by the sim harness
    and the real node): bonded stake first; if none, locked
    unbonding stake (10%, same floor of 1); if neither, nothing
    — the evidence is spent. Stake already returned via
    `complete_unbond` is NEVER slashed (ADR-023 stands:
    spendable balances are never slashed; the balance may already
    be spent or transferred).
  - Proposers filter carried evidence through
    `Engine::evidence_actionable`, so they never propose evidence
    every receiver would reject.
- **Alternatives considered:**
  - *Window measured from the offense height:* rejected — the
    binding constraint is the stake still being locked, not the
    offense age; the maturity epoch is the datum the set already
    has.
  - *Window = the unbonding delay only (no grace):* rejected —
    a validator that delays completing its unbond keeps the stake
    locked past maturity; evidence should stay actionable while
    the stake is locked, and the 2-epoch grace covers the case
    where an honest proposer is slow to include the evidence.
  - *Lengthening the unbonding delay instead:* deferred — the
    delay is a B5 parameter (ADR-009 placeholder); the window is
    the mechanism, the delay is the parameter, and they are now
    separable.
- **Consequences / tests:** engine tests (evidence accepted inside
  the window, rejected after it, rejected once the stake is
  returned) and a sim test (double-sign → full unbond → the slash
  lands on the locked stake 100 → 90 → 81 on every node,
  balances untouched, 81 returned after maturity). Q-16(b)
  (evidence-log pruning) remains open (Phase 10).

## ADR-028 — Dispute window and expiry: 2 epochs after verification

- **Status:** accepted (2026-11-27, implementer decision; B5
  parameter).
- **Context:** Phase 4 had no dispute window (ADR-022): a verified
  claim could be disputed forever, so no point ever settled.
  The plan's lifecycle requires a dispute window and settlement
  (master plan §2.3, B5 settlement delay).
- **Decision:**
  - A verified claim may be disputed while `current_epoch <=
    verified_epoch + DISPUTE_WINDOW_EPOCHS` (window = 2 epochs).
    After that the claim is final (`StateError::
    DisputeWindowClosed`) and its point settles.
  - Claims record `verified_epoch` (new field, committed by the
    state root). A claim verified before Phase 5 has no recorded
    verification epoch; the fallback is its creation epoch, which
    can only close the window early, never extend it.
  - An upheld re-verification dispute revokes the point from the
    epoch bucket it was counted in (ADR-030) and, if the claim was
    a hash puzzle verified in the current epoch, from the
    solution count as well — so the reward formula never pays a
    revoked point and the difficulty sensor never counts one.
  - Settlement is a property of the epoch, not a transaction:
    `settled_points_in_epoch` returns the bucket once the window
    for that epoch has closed, zero before. The reward formula
    must only pay settled points.
- **Alternatives considered:**
  - *Window in blocks/heights:* rejected — epochs are the
    protocol's time unit for staking and rewards; heights are
    consensus-internal.
  - *No window (disputes forever):* rejected — it is the Phase 4
    state, and it means points never settle, so no reward formula
    can ever pay them.
  - *Slashing the claimant's stake on an upheld dispute:*
    rejected (as in ADR-022) — a false work claim is not a
    consensus violation; point revocation removes the gain.
- **Consequences:** the window is short (2 epochs) because
  verification is deterministic — a dispute can only succeed on a
  verification that has become wrong (spec change, state-machine
  bug), which is discovered fast or not at all. The production
  value is a B5 decision.

## ADR-029 — Verifier incentives: simulation-only verifier share

- **Status:** accepted (2026-11-27, implementer decision;
  simulation-only; no on-chain payout path).
- **Context:** Phase 4 verification costs a nonce and a signature
  and pays nothing (ADR-021). Verifiers are assumed to be nodes
  operating the network. Phase 5 must define the incentive rule
  without creating a central reward approval or paying for
  unverified work.
- **Decision (simulation rule):** a share of each epoch pool is
  reserved for verifiers (`verifier_share_bps`, 1000 = 10% in the
  simulation), split pro-rata by verifications performed in that
  epoch. The input is derived from claim records the state root
  already commits to (`verified_by` + `verified_epoch` —
  `State::verifier_counts_in_epoch`), so no second ledger is kept
  for it. The rule is implemented ONLY in the economics simulator
  (`sicash-economics`); there is no on-chain payout path, and no
  real accounting changes. Gated on B5 approval before any real
  use.
- **Alternatives considered:**
  - *Flat points per verification:* rejected — it would pay the
    same for verifying a trivial claim as a costly one, and it
    would put verifier points in the same ledger as solver points
    (mixing two different contributions in one unit).
  - *No incentive (node operation is the incentive):* kept as the
    live rule — the simulation shows the cost of verification is
    one hash plus a signature, and the network already pays nodes
    through solver rewards. The verifier share exists in the
    simulator so its concentration effects can be measured before
    anyone decides.
  - *Verifier share of the solver's reward (taken from the
    solver):* rejected — it taxes the solver for a check the
    solver did not ask for, and it creates a perverse incentive
    to verify slowly or not at all.
  - *Pay per verification from a separate pool:* rejected — a
    second pool is a second issuance rule; the share-of-pool form
    keeps total issuance at one pool per epoch.
- **Why it does not create central approval or pay for unverified
  work:** the share is a deterministic function of the epoch's
  verified claims (which the state root commits to); a
  verification only counts when its claim is `Verified`; a
  rejected claim's verification earns nothing. No party decides
  who gets paid.
- **Model limitation (stated):** the simulator assigns
  verifications pro-rata to power (active nodes verify). A
  production rule could assign them round-robin among bonded
  validators instead; the split is a B5 parameter.

## ADR-030 — Per-epoch point accounting: buckets in the state

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** Phase 4 held points as totals only (ADR-021); the
  reward formula needs points per address per epoch.
- **Decision:** the state holds `epoch_points: BTreeMap<(epoch,
  address), u64>`, committed to by the state root. A verified
  claim adds 1 to the claimant's bucket for the verification
  epoch; an upheld dispute subtracts it back. Helpers:
  `points_in_epoch`, `epoch_points_total`,
  `settled_points_in_epoch` (zero until the dispute window for
  that epoch closes, ADR-028), `verifier_counts_in_epoch`
  (derived from claim records, not stored — ADR-029).
- **Alternatives considered:**
  - *Derive buckets by scanning claims on demand:* rejected for
    the reward path — the bucket is the materialized, committed
    input to the formula; scanning is O(claims) per query and
    leaves the formula's input uncommitted. (The data IS
    derivable from claims, so a future implementation could drop
    the materialization — but it would have to prove the same
    totals, and the state root would no longer commit to them.)
  - *Buckets outside the state (simulator-only):* rejected — the
    reward formula must be computable identically by every node
    from state, and the state root is what makes that checkable.
- **Consequences:** buckets grow unboundedly (one entry per
  (epoch, address) that ever earned). Pruning settled epochs'
  buckets is a Phase 10 node-resource question, like evidence-log
  pruning (Q-16(b)). The encoding appends the buckets after the
  Phase 4 fields, so the state encoding only grows.

## ADR-031 — Point-to-token conversion is simulation-only

- **Status:** accepted (2026-11-27, implementer decision; gated
  on B1/B2/B4/B5 approval before any real use).
- **Context:** the plan (§4 Phase 5) requires an economic
  simulator before chain issuance, and forbids mainnet issuance
  until B1, B2, B4, and B5 are approved.
- **Decision:**
  - Conversion lives ONLY in the new `sicash-economics` crate:
    a discrete epoch-stepped model with operators (power,
    balance, group), a fixed modelled epoch pool, the reward
    formula `Reward_i = EpochRewardPool × settled_points_i /
    total_settled_points_epoch`, a verifier share (ADR-029), burn
    (mining burn per solution, voluntary burn tracked separately),
    a bootstrap epoch with suspended burn (B2 model), dispute
    revocation, and deterministic pro-rata distribution with
    remainder handling. No mint function exists anywhere; the
    simulator's "issuance" is a modelled number, and simulated
    rewards never credit a real balance.
  - The pool is FIXED per epoch: an epoch with many points pays
    less per point (dilution), an epoch with few points pays more
    per point. A solution flood (e.g. the genesis transient, when
    floor difficulty meets full power) dilutes early points
    rather than inflating issuance.
  - Scenarios run: small/medium/large networks, rapid growth,
    contraction, high burn with little useful work, high useful
    work with low token balances, colluding requesters/
    contributors, dispute storm, bootstrap first-miner, and the
    idle-nodes Q-10 check. Results are in the crate tests and the
    `economics-report` binary.
- **Alternatives considered:**
  - *A token contract / issuance in the core:* rejected — that
    is mainnet issuance, which requires B1/B2/B4/B5 approval
    that does not exist.
  - *A variable pool that grows with points:* rejected — it
    would let point volume print tokens; the fixed pool is what
    makes the point supply discipline meaningful.
- **Consequences:** no real issuance, no spendable balances from
  points, no change to token accounting. The simulator's
  parameters (pool size, verifier share, burn per solution,
  demand rates) are simulation values, not mainnet values.

## ADR-032 — Mempool: admission, FIFO order, prune, no eviction

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** Phase 6 wires the submission path: transactions
  must wait somewhere between submission and block inclusion.
  The pool is node-local (not consensus state, not in the state
  root), so its rules are a node policy, not a protocol rule —
  but a bad policy still breaks the chain: a pool that admits
  replays, or that drops valid transactions silently, or that
  jams a sender's nonce sequence, makes the submission path
  unusable.
- **Decision** (`sicash-mempool`, PROTOCOL_SPEC.md §12.1):
  - Admission checks, in order: size bound (16 KiB per tx),
    signature, semantic validity, duplicate signed-tx hash,
    duplicate (sender, nonce) — first wins, no replacement —
    sender exists, nonce not stale. A future nonce is admitted.
  - FIFO order by arrival. No fee market exists, so there is
    nothing else to order by.
  - The block builder drains candidates through a scratch
    state and includes only the ones that apply; failures stay
    in the pool (they may become valid later).
  - Removal on finalization (by hash); pruning after every
    finalized block drops transactions that can never apply
    (stale nonce, claim for a closed/missing task,
    verification for a non-`Submitted` claim, dispute for a
    non-`Verified` claim or a closed dispute window, task
    creation whose id exists).
  - Capacity (1000 txs / 4 MiB): a full pool rejects new
    submissions (`MempoolFull`). It never silently evicts a
    valid transaction.
  - `next_nonce_for` fills a gap left by a pruned transaction:
    the next nonce is the smallest nonce at or above the state
    nonce that is not already pending.
  - No persistence: a restart drops the pool; resubmission is
    the recovery path.
- **Alternatives considered:**
  - *Evict-oldest when full:* rejected — silently dropping a
    valid transaction to admit a new one is the pool deciding
    whose work matters, with no rule for it. Rejection is
    honest and the caller retries.
  - *Fee-ordered mempool:* rejected — there are no fees in
    Phase 6, so there is nothing to order by. A fee market is
    a later phase, if adopted at all.
  - *Drop build-time failures immediately:* rejected — a
    failure at build time is often transient (future nonce,
    not-yet-created task). Dropping would lose transactions
    that would have become valid; pruning (which only drops
    provably-dead transactions) is the safe rule.
  - *Replace-by-nonce (a new tx with the same nonce replaces
    the old one):* rejected — without fees there is no
    criterion for which one should win, and replacement would
    let a sender silently swap a transaction the operator
    already saw accepted.
- **Consequences:**
  - The nonce-gap jam (found while writing the agent loop):
    when a pending transaction is pruned, later transactions
    from the same sender were assigned nonces assuming it
    would consume its nonce, and the sender could never reuse
    that slot. `next_nonce_for` closes the gap. The rule is
    tested (`next_nonce_fills_a_gap_left_by_a_pruned_transaction`).
  - The pool does not gossip: a transaction submitted to a node
    that never proposes is never included. Mempool gossip is a
    later phase.

## ADR-033 — RPC: localhost-only JSON over HTTP, no auth (yet)

- **Status:** accepted (2026-11-27, implementer decision;
  the no-auth half is a known gap, Q-18).
- **Context:** operators and agents need to submit transactions
  and query state without holding the node's internals. The
  interface must be simple, must never see a private key, and
  must not become a remote attack surface by accident.
- **Decision** (`sicash-node::rpc`, PROTOCOL_SPEC.md §12.3):
  - Minimal JSON over HTTP: `POST /` with
    `{"method", "params"}`, reply `{"ok", "result"}` or
    `{"ok", false, "error"}`. The JSON layer is hand-rolled
    (`sicash-node::json`: integers only, 128-bit values as
    decimal strings, nesting capped at 64, duplicate keys
    rejected) — no JSON crate (ADR-005).
  - Methods: `node_status`, `get_account`, `get_points`,
    `get_task`, `list_tasks`, `get_claim`, `list_claims`,
    `get_difficulty`, `submit_tx`, `agent_status`. Lists cap
    at 100.
  - The server binds loopback only (`127.0.0.1` or `::1`). A
    non-loopback address is refused at startup, in the config
    and in the `--rpc-addr` flag. There is NO authentication:
    the machine boundary is the access control, and the trust
    model is documented in the spec and in the code, not
    implied.
  - The RPC never signs and never sees a key: `submit_tx`
    takes pre-signed transactions only. Every submission is
    validated by the mempool and again by the state machine.
  - Queries read a snapshot of the finalized state (cloned
    after every finalized block), never the live state, so no
    consensus state is touched from the RPC thread. The
    mempool and the snapshot are the only shared state, and
    the two locks are never held at once (the submit path
    clones the state, drops the snapshot lock, then takes the
    mempool lock), so no lock ordering exists to get wrong.
- **Alternatives considered:**
  - *Authenticated RPC (token in a header):* deferred to
    Phase 9 (Q-18). A token stored in a file next to the keys
    adds a credential to manage without changing the threat
    model for a local testnet: anyone who can read the token
    file can already read the key files.
  - *A JSON crate (serde_json):* rejected for Phase 6 — the
    RPC's messages are a dozen small shapes, and a hand-rolled
    parser is ~350 lines including tests. The dependency would
    be the largest new trust surface in the phase for the
    least benefit.
  - *Unix socket instead of TCP:* considered — it would make
    the machine boundary structural (filesystem permissions
    instead of a bind address). Rejected for Phase 6 because
    the CLI and scripts already speak TCP/HTTP and the
    loopback bind is the same boundary in practice; a socket
    transport remains an option if the RPC ever needs to
    distinguish local users.
- **Consequences:**
  - Do not forward the RPC port, do not proxy it, do not run
    a node on a multi-user machine you do not trust.
  - The RPC thread is detached: the process exiting ends it.
    There is no graceful shutdown in Phase 6.

## ADR-034 — Agent runtime: separate identity, signer separation, permissions, audit log

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** the master plan (§4 Phase 6) requires agents to
  operate nodes without holding wallet keys, with explicit
  tool permissions, a sandbox, independent signing, an audit
  trail, and resource limits. The agent loop is the first
  autonomous actor on the chain: its failure modes (nonce
  jams, re-solving its own claims, spending unbounded CPU on
  one puzzle) are the ones this ADR closes.
- **Decision** (`sicash-node::agent`, `::signer`,
  PROTOCOL_SPEC.md §12.5–§12.6):
  - One agent per node, configured by `agent.toml`
    (written by `init`, loop started by `run --agent`). The
    agent has its own keypair (`agent_key`, never the node
    key), its own address, and a payout address (its own
    address by default; a configured address is a recorded
    authorization for when conversion exists — points are
    accounting only, ADR-031).
  - The loop runs on the node's main loop thread, at most one
    transaction per tick, in priority order: continue a solve
    → verify another agent's claim (adapter checked locally
    first) → solve an open task → create a task when none is
    open. It never verifies its own claims, never disputes,
    and never solves another creator's known-answer tasks
    (the output encoding is the creator's choice and is not
    on-chain).
  - The solver covers `HashPuzzle` (any creator, brute-force
    preimage search, abandoned after 1,000,000 hashes) and
    `KnownAnswer` tasks the agent created itself (Fibonacci
    and sum-of-squares; iterated-hash is excluded because the
    round count is not defined on-chain). Task creation
    alternates a puzzle at the current difficulty target with
    a Fibonacci task (`fib(10) = 55`).
  - **Signer separation:** the loop holds a `Signer` handle,
    never key bytes. `LocalSigner` (key in node process
    memory, testnet default) or an external signer process
    (`sicash-node signer`, Unix socket, mode 0600) configured
    as `signer = "unix:<path>"`, with the public key from the
    `.pub` file. The external signer signs any payload it is
    given — the socket file is the trust boundary.
  - **Permissions** (`create_task`, `submit_claim`,
    `verify_claim`) gate each action; a missing permission
    means the action is skipped and logged, never executed.
  - **Resource limits:** a per-tick hash budget (default
    20,000), one transaction per tick, a 1,000,000-hash
    abandonment rule, and counters exposed through
    `agent_status`.
  - **Audit trail:** every action is appended to `agent.log`
    (`ts=... agent=... action=... detail=... result=...`).
- **Alternatives considered:**
  - *The agent loop in its own process, talking to the node
    only through the RPC:* rejected for Phase 6 — it would
    duplicate the nonce tracking and state reads the node
    already has, and the in-process loop is simpler to reason
    about (no second process to supervise, no RPC round-trip
    per tick). The RPC remains the agent-to-node API for
    external agents; the built-in loop is one client of the
    same mempool.
  - *The agent using the node key:* rejected — it conflates
    node identity, agent identity, and payout address, which
    the master plan (§2.6) requires to stay separate.
  - *The agent creating tasks of every kind:* rejected — it
    can only solve puzzles and its own known-answer tasks, so
    creating other kinds would be work it cannot do.
  - *A sandbox (bwrap/seccomp) for the agent loop:* out of
    scope for Phase 6. The loop is Rust code in the node
    process, not an arbitrary program; sandboxing the task
    runner is a Phase 7 (module framework) concern, when
    modules can run foreign code.
- **Consequences / honest limits:**
  - With the local signer, a compromised node process still
    holds the agent key in memory. The external signer is the
    mode that satisfies T16; the local mode is the testnet
    default and is labelled as such.
  - The agent earns points only through Tier 2 tasks (Q-09
    is still open: consensus participation is not rewarded).
  - The external signer signs any payload: it must never be
    exposed on a network socket.

## ADR-035 — CLI as the operator interface

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** the operator needs to sign and submit
  transactions and read chain state without writing code
  against the RPC. The CLI is that interface, and it must
  follow the same rule as the RPC: it signs locally, the RPC
  never sees a key.
- **Decision:**
  - Signing commands (`transfer`, `task-create`,
    `claim-submit`, `claim-verify`, `claim-dispute`) load a
    key from the data directory (`--key-file`, default
    `node_key`), read the chain id and the next nonce from the
    RPC (`get_account` → `next_nonce`, which fills a gap left
    by a pruned transaction — ADR-032), sign locally, and
    submit through `submit_tx`. `submit-tx` submits an
    already-signed transaction.
  - `task-create` supports all seven task kinds. A hash
    puzzle whose target is looser than the current difficulty
    target is rejected by the CLI before signing (the chain
    would reject it with `PuzzleTargetTooEasy`, ADR-026).
    Known-answer tasks take `--input-dec` (a u64, encoded
    big-endian — the same encoding the agent loop uses) and
    `--expected-output` (raw text, hashed by the CLI).
  - Read-only commands (`status`, `account`, `points`,
    `task`, `task-list`, `claim`, `agent status`) print the
    RPC results as human-readable lines.
  - `init` also generates the agent keypair and a default
    `agent.toml`; `run` gains `--agent` (start the agent
    loop) and `--rpc-addr` (override the config's RPC
    address, loopback-only).
- **Alternatives considered:**
  - *The CLI talking to the node through the chain log /
    data directory directly:* rejected — the CLI would need
    to replay the log and track consensus state, duplicating
    the node. The RPC is the interface; the CLI is a client.
  - *The CLI keeping its own nonce counter in a file:*
    rejected — the nonce lives in the chain state, and the
    RPC's `next_nonce` is the single source of truth.
    A stale local counter would produce `DuplicateNonce` or
    `StaleNonce` rejections.
- **Consequences:** an operator command run twice in a row
  uses consecutive nonces (each call re-queries). Two
  concurrent CLI invocations for the same account can still
  race on the nonce — the second is rejected with
  `DuplicateNonce` and the operator retries.

## ADR-036 — No mempool gossip, no mempool persistence (Phase 6)

- **Status:** accepted (2026-11-27, implementer decision;
  recorded as a limit, not a gap to hide).
- **Context:** the submission path (CLI/RPC → mempool → block)
  is complete for one node, but a transaction submitted to a
  node that never proposes is never included, and a restart
  drops unfinalized transactions. Both are real limits of the
  Phase 6 design.
- **Decision:** neither is built in Phase 6. Transaction
  gossip (forwarding pending transactions to peers, with the
  same dedup and validation as local submission) and mempool
  persistence (reloading the pool from disk on restart) are
  deferred: gossip belongs with the P2P work (it needs a wire
  message, peer scoring for spam, and a decision about what a
  node forwards), and persistence needs a format and a
  replay rule that does not resurrect transactions the chain
  has already invalidated. The recovery paths in Phase 6 are
  resubmission (for persistence) and submitting to a node
  that proposes (for gossip).
- **Consequences:** the local testnet's Phase D submits to
  node 0, which proposes regularly. An operator who submits
  to a non-proposing node and sees nothing happen should
  submit to a proposing node instead — this is documented in
  PROTOCOL_SPEC.md §12.7.

## ADR-037 — Module framework: manifest, registry, versioning, deprecation

- **Status:** accepted (2026-11-27, implementer decision;
  implements master plan §2.8 and §4 Phase 7).
- **Context:** Phase 4's verification adapters were a `match`
  in `sicash-core::vcr` — one adapter per task kind, compiled
  into the core, with no identity, no version, no registry,
  and no way to add a task category without editing the
  dispatch. Phase 7 must turn adapters into modules: named,
  versioned, discoverable units with declared permissions and
  resource limits, without letting a module touch consensus,
  supply, voting power, or block validity (master plan §2.1/
  §2.8).
- **Decision** (`sicash-core::modules`, PROTOCOL_SPEC.md §13):
  - **Manifest.** A module declares itself in a canonical
    line-based text format (`key: value`, fixed key order):
    `id` (`namespace/name`), `version` (semver
    `MAJOR.MINOR.PATCH`), `interface` (must equal
    `MODULE_INTERFACE_VERSION = 1`), `kinds` (task kinds
    served), `permissions` (`verify`, `solve`), resource
    limits (`max-compute-units`, `max-memory-bytes`,
    `max-evidence-bytes`, `timeout-ms`), `verification`
    (`hash-commitment` or `none`), `deprecated`, and an
    optional `description`. Parsing is strict: unknown keys,
    duplicate keys, missing required keys, and invalid values
    are all rejected — a manifest that does not parse exactly
    is not a manifest. `validate()` additionally checks the
    id shape, the interface version, non-empty kinds/
    permissions without duplicates, limits within the caps
    (compute ≤ 1,000,000 units, memory ≤ 16 MiB, evidence ≤
    1024 bytes, timeout ≤ 60 s), and the rule that only a
    relay-only module may declare verification `none`.
  - **Registry.** `ModuleRegistry` is keyed by (id, version),
    so several versions of one module coexist. Registration
    validates the manifest, checks the interface version, and
    rejects a duplicate (id, version). Lookup: `get` (exact),
    `latest` / `latest_active` (highest version, the latter
    skipping deprecated), `list`, `find_for_kind` (highest
    version serving a kind with the `verify` permission),
    `find_solver` (highest non-deprecated version with the
    `solve` permission).
  - **Deprecation.** `deprecate(id, version)` marks a module
    deprecated. A deprecated module stays registered and
    still verifies — claims verified under it must remain
    re-verifiable (disputes re-run the adapter, ADR-022) —
    but solver discovery skips it, so no new work is routed
    to it. Deprecation is idempotent; deprecating an unknown
    module is an error.
  - **Promotion rule (the load-bearing part).** The consensus
    path uses only the **builtin registry** — the seven core
    adapters, built from code in `builtin_registry()`. A
    module becomes consensus-visible only by being added to
    that set in a code change, with an ADR and a spec update.
    There is no runtime activation path: no configuration
    file, RPC call, or transaction can register a verifier
    into consensus. That is the no-hidden-upgrade guarantee
    applied to modules (master plan §7.3). Node-local
    registries (e.g. the sample registry in `sicash-modules`)
    are for discovery and solving only.
- **Alternatives considered:**
  - *Runtime registration of consensus verifiers (a module
    store loaded from disk at startup):* rejected — it would
    let whoever writes a file on the node's disk change what
    the chain accepts as verified work, with no code review
    and no spec change. A module that changes verification is
    a protocol change and must go through the same process as
    one.
  - *Dynamic loading (dlopen / Wasm) for modules:* rejected
    for Phase 7 — it needs a sandbox the prototype does not
    have (see ADR-038 / Q-19) and a stable ABI. Modules are
    compiled-in Rust code behind the `ModuleAdapter` trait.
    Wasm remains the Phase 10 direction for truly foreign
    code.
  - *One registry for everything (no builtin/node-local
    split):* rejected — it conflates "this node knows about
    this module" with "the chain verifies through this
    module", which is exactly the confusion the promotion
    rule exists to prevent.
  - *JSON/YAML manifests:* rejected — no JSON/YAML crate is
    in the dependency set (ADR-005/ADR-033), and the
    line-based format is parseable in ~100 lines with exact
    round-tripping.
- **Consequences:**
  - The manifest format is versioned by the interface
    version, not by the module version: bumping
    `MODULE_INTERFACE_VERSION` is a protocol change.
  - The registry never touches consensus state: it holds
    adapters, not balances, votes, or points.
  - Sample modules register in a node-local registry and are
    never consensus-visible unless promoted by code change.

## ADR-038 — Sandboxing: deterministic budget, panic capture, no wall clock in consensus

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** a module that verifies work runs on the
  consensus path: every node must reach the same outcome on
  the same inputs. A sandbox that uses a wall clock, a thread
  timeout, or any machine-local measurement would make nodes
  disagree — one node's timeout is another node's pass. At
  the same time, a module must not be able to hang the node,
  crash it, or touch core state (plan §5 T17).
- **Decision** (`sicash-core::modules`, PROTOCOL_SPEC.md §13):
  - **Isolation by construction.** An adapter receives only
    the task record and the evidence (plus the budget). It
    has no reference to `State`, no filesystem, no network,
    no clock. A module that needs data of its own (the
    storage sample's store) holds it in its own fields.
    There is no API by which an adapter could read or mutate
    core state — the trait does not offer one.
  - **Deterministic compute budget.** Every adapter call
    runs with a `Budget` capped at the module's declared
    `max-compute-units`. Cost model (a metering convention,
    documented as such): 1 unit per hash plus 1 per 64 bytes
    of evidence (`hash_cost`). Adapters consume budget as
    they work; when it runs out the sandbox stops the call
    with `VerifyError::BudgetExceeded` (verification) or
    `SolveOutcome::BudgetExhausted` (solving, with the resume
    cursor so the caller can continue). The budget is a pure
    function of the inputs, so every node meters identically.
    The sandbox also enforces the module's declared evidence
    cap before the adapter runs (evidence longer than the
    protocol maximum of 1024 bytes is rejected at the
    boundary — no claim can carry such evidence, since
    `ClaimSubmit` enforces the same bound).
  - **Panic capture.** Adapter calls are wrapped in
    `catch_unwind`: a panicking verifier reports
    `VerifyError::ModuleFailed` (the claim is rejected, the
    task stays open); a panicking solver reports `NotFound`
    (the task simply stays unsolved by this module). A
    failing module never crashes the node and never touches
    state — tested (T17).
  - **No wall clock on the consensus path.** The builtin
    adapters declare `timeout-ms: 0` and the state machine
    never calls the timeout runner. `run_with_timeout`
    (thread + `recv_timeout`) exists only for node-local
    work — solving, where a hung module would stall the agent
    loop — and is never a consensus input.
- **Honest limit (see OPEN_QUESTIONS.md Q-19):** the budget
  is metered cooperatively — an adapter consumes budget as it
  works, and the sandbox stops it when the budget runs out —
  but a malicious adapter could ignore the budget handle and
  spin forever. In-process adapters are therefore trusted
  compiled code: the builtin set is reviewed code, and a
  sample module that spins is stopped only by the node-local
  wall-clock timeout, never on the consensus path. True
  isolation of foreign code (Wasm, a separate process, with
  the abandoned thread actually killed) is Phase 10 research,
  not claimed here. The memory limit is likewise a
  declaration the host may enforce for solvers; the
  in-process sandbox cannot measure a module's heap.
- **Alternatives considered:**
  - *Wall-clock timeout in `verify_claim`:* rejected — it
    breaks determinism across nodes (see above). A node that
    times out where another passes would finalize a different
    state.
  - *Counting instructions (e.g. a Wasm meter):* rejected for
    Phase 7 — it needs a Wasm runtime, a new dependency, and
    an ABI. The budget handle is the prototype's meter; the
    Wasm direction is recorded in Q-19.
  - *Running adapters in a subprocess:* rejected for Phase 7
    — same reason (process management, IPC, and determinism
    of the boundary), plus the state machine calls verification
    inline per transaction. Recorded as the Q-19 direction.
  - *No budget at all (adapters are trusted, so let them run):*
    rejected — the builtin adapters are cheap by construction,
    but the framework must not depend on every future adapter
    being cheap. The budget is what makes "a module exceeding
    its budget is stopped" a testable property.
- **Consequences:**
  - Verification outcomes are deterministic: same task +
    evidence → same result on every node, including the
    budget-exceeded and module-failed outcomes.
  - The agent loop's solvers are metered by the same budget
    the consensus path uses, so a huge input cannot hang the
    loop (the known-answer adapter exhausts the budget on a
    Fibonacci task with n larger than the budget, instead of
    iterating to n).
  - A known cost of the thread timeout: the abandoned thread
    cannot be killed — it runs until it returns. Callers pass
    closures that exit promptly (the test uses an atomic flag).

## ADR-039 — Builtin adapters and agent wiring; sample modules

- **Status:** accepted (2026-11-27, implementer decision).
- **Context:** Phase 7 must wire modules into the VCR
  adapter path (so Tier 2 tasks verify through registered
  modules) and make the agent loop's solvers the first
  adapters under the framework, plus provide the plan's
  sample modules (AI inference adapter, storage service,
  benchmark task).
- **Decision:**
  - **Builtin adapters** (`sicash-core::modules`): one
    adapter per task kind, `sicash-core/<kind>`, version
    1.0.0, interface 1 — `HashPuzzle` (verify + solve),
    `KnownAnswer` (verify + solve), `Benchmark`,
    `DataTransform`, `StorageRetrieve`, `Relay`, `AiInference`
    (verify only). Their `verify` methods are the Phase 4
    adapter rules moved verbatim (ADR-020), with budget
    consumption added: hash-puzzle preimage check, output-hash
    checks, storage length + hash check, relay always
    `UnsupportedKind`. `sicash_core::verify_claim` is now a
    thin dispatch through the builtin registry — the state
    machine, the claim lifecycle, the point rule (1 verified
    claim = 1 point), no-self-approval, and replay protection
    are all untouched, and every pre-existing VCR test passes
    unchanged against the new dispatch.
  - **Solvers as adapters.** The hash-puzzle brute force is
    `HashPuzzleAdapter::solve` (1 budget unit per hash,
    resumable from a cursor); the known-answer computation is
    `KnownAnswerAdapter::solve` (Fibonacci metered 1 unit per
    iteration, sum-of-squares closed-form). The agent loop
    (`sicash-node::agent`) calls them through the builtin
    registry under the per-tick budget instead of its former
    inline code; the local verify pre-check before submitting
    a `ClaimVerify` goes through `verify_claim` as before.
    Behavior is unchanged (the testnet's Phase D still mines
    points end to end); only the code path moved.
  - **Bug fixed while moving the code:** the old
    `solve_known_answer`/`fibonacci_output`/`sum_squares_output`
    used unchecked u128 arithmetic — a Fibonacci task with
    n ≳ 185 (or a sum-of-squares with a huge n) would panic
    on overflow in a debug build. The moved computation uses
    checked arithmetic and returns `None` (unsolvable) on
    overflow. The agent only creates fib(10), so no behavior
    changes; the panic path is closed for foreign tasks.
  - **Sample modules** (new crate `sicash-modules`, std-only
    + `sicash-core`): `sicash/benchmark-task` (fixed table of
    sum-of-squares workloads, ids 1–3; unknown ids are
    `NotFound`), `sicash/storage-service` (private in-memory
    store; only data explicitly `put` is retrievable),
    `sicash/ai-inference-adapter` (deterministic stub:
    `SHA-256(model_hash || prompt_hash || seed)`). Each has a
    manifest, verifies by the same hash-commitment rule as
    the builtin for its kind, and is registered in
    `sample_registry()` for discovery and solving. The
    AI stub is a shape demonstration, not a model: it proves
    nothing about real model execution.
- **Alternatives considered:**
  - *Keeping the agent's inline solvers and adding modules
    beside them:* rejected — the task is to make the solvers
    the first adapters, not to duplicate them. One code path
    for solving means one place to meter and test.
  - *Giving the sample modules their own verification rules
    (e.g. re-running the benchmark workload):* rejected —
    verification must stay cheap (Q-08/ADR-020); the samples
    verify by hash commitment like the builtins. Re-running
    a workload remains an off-chain audit option.
  - *Wiring the samples into the agent loop:* deferred —
    the loop solves only puzzles and its own known-answer
    tasks (ADR-034). A benchmark/storage solver in the loop
    needs a workload/store the loop does not have; the
    samples are exercised through the registry in tests.
- **Consequences / verification:**
  - Workspace tests: 261 → 291 (+17 core module tests,
    +13 sample-module tests), 0 failures; `cargo check /
    test / build --workspace` clean, `cargo fmt --check`
    clean; local testnet PASS (Phase D: 3 points mined
    through the module path); fresh-clone test in /tmp PASS
    (see ROADMAP.md Phase 7).
  - What is NOT solved: untrusted-code isolation (Q-19),
    resource-differentiated SWU (B4), Tier 1 → points
    (Q-09), RPC auth (Q-18). None of those moved in Phase 7.

## ADR-040 — Bridge accounting: lock/mint, wrapped token, message ids

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 8, simulation/testnet only).
- **Context:** the master plan (§4 Phase 8, B6) requires a
  bridge prototype: native lock, wrapped mint, wrapped burn,
  native release, finality verification, proof validation,
  relayer interface, replay protection, supply reconciliation.
  No real-value bridge before independent review and
  adversarial testing — that constraint binds this phase, not
  just the code.
- **Decision:**
  - **Bridge operations are transactions** (`TxBody::Bridge`,
    tag `0x02`, ADR-019 pattern): `Lock`, `Mint`, `Burn`,
    `Release`. They consume the sender's nonce and are signed
    under the existing chain-bound payload, so no signed bridge
    transaction can be replayed and no new signing scheme
    exists.
  - **Wrapped is a separate token.** Wrapped balances live in
    the bridge ledger (`BridgeLedger::wrapped`), never in
    native accounts. Wrapped never enters native supply
    accounting, and burning wrapped never touches the native
    burn ledgers (bridge burn is never mining burn, master
    plan §2.5).
  - **The bridge ledger is in the state and committed to by
    the state root:** `locked_total` / `locked_cumulative` /
    `released_total` (source side), `minted_total` /
    `locked_seen` (destination side), wrapped balances, the
    processed-message set, and the lock/burn audit records.
    `State::encode` appends the ledger after the Phase 5
    fields, so the encoding only grows.
  - **Message ids** follow the claim-id pattern (ADR-019):
    `SHA-256(b"sicash-bridge-msg-v1" || kind || src_chain_id
    || dest_chain_id || sender || sender_nonce || recipient ||
    amount)`. The sender nonce makes each lock/burn a distinct
    message; the chain ids keep ids distinct across chains.
    `src_height` / `src_tx_hash` are filled in by the relayer
    and are NOT part of the id (unknown at lock time) — but
    the certificate check binds them (ADR-041).
  - **Replay protection is the processed set.** A message id
    in `BridgeLedger::processed` is rejected, never applied
    twice — for mints and releases alike. The lock/burn
    record maps are the audit trail, not the replay guard.
- **Alternatives considered:**
  - *Wrapped as native balances on the destination chain:*
    rejected — it would mix wrapped supply into native supply
    accounting and let a bridge bug inflate the native money
    supply. A separate ledger makes the separation structural.
  - *A separate bridge crate holding the ledger outside the
    state:* rejected — the state root must commit to the
    bridge books, or two nodes can disagree about them
    without any block noticing. The ledger lives in core
    (`sicash-core::bridge`); the orchestration lives in the
    new `sicash-bridge` crate.
  - *Per-lock release linkage (a release names the lock it
    spends):* deferred — the prototype accounts in aggregate
    (`released_total <= locked_cumulative`). Per-lock linkage
    adds record-keeping without changing the invariant, and
    the aggregate check is what the supply tests pin.
- **Consequences / verification:** 12 new state tests (lock,
  mint, burn, release, replay, forgery, bad proof, wrong
  chain, release-exceeds-locked, root commitment), 7 bridge
  module tests, 2 transaction tests; workspace 291 → 328,
  0 failures; local testnet PASS (new state root recorded in
  ROADMAP.md); fresh-clone PASS. No new external crate
  (see ADR-005 Phase 8 note).

## ADR-041 — Bridge verification split: inclusion in-state, finality in the orchestrator

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 8). The split is the load-bearing trust decision of
  this phase; the honest limit is recorded here, not hidden.
- **Context:** a mint must only happen for a lock that is
  (a) real (the lock transaction exists with the claimed
  fields), (b) included in a source block, and (c) finalized
  on the source chain. (a) and (b) are checkable by the
  destination state machine; (c) needs the source chain's
  validator set, which the state machine does not hold.
- **Decision — the split:**
  - **In-state (every node, deterministic):** a mint/release
    transaction carries the full certificate — the message,
    the source block header, the Merkle inclusion proof, and
    the signed source transaction — and `apply_bridge_op`
    verifies it: the source transaction is signed under the
    source chain id; its fields (sender, nonce, chains,
    recipient, amount) match the message exactly; its hash
    matches `src_tx_hash`; the header's chain id and height
    match the message; the Merkle proof places the
    transaction in the header's transaction root. A forged
    message (amount larger than the real lock) fails the
    field binding — the proof binds the message to the signed
    transaction, not just to the message. The state machine
    also enforces replay (`processed` set) and the supply
    invariant (`minted_total <= locked_seen` after the
    message's amount joins it; `released_total <=
    locked_cumulative`) in the transition itself, via
    `BridgeLedger::check_invariant` at the end of every
    bridge op.
  - **In the orchestrator (`sicash-bridge`, trusted in-process
    for the simulation):** before submitting a mint/release,
    `BridgePair::verify_certificate` checks the message names
    this pair's chains in the right direction, then verifies
    the source block's finality proof against the source
    chain's validator set (`verify_finality_proof` — real
    signatures, membership, quorum). A block whose precommits
    do not reach quorum is refused as `Unfinalized`: an
    unfinalized lock must never mint. The orchestrator also
    re-checks inclusion before submitting.
- **Honest limit (Q-20):** in this prototype the finality gate
  is enforced by the orchestrator, not by destination
  consensus. A node that bypassed the orchestrator and
  submitted a mint directly to the state machine would get
  the inclusion + accounting checks but NOT the finality
  check — it could mint from a block that never finalizes.
  That is acceptable for a simulation/testnet prototype whose
  relayer is a trusted in-process stub, and it is the same
  shape as the Phase 6 RPC trust model (localhost-only,
  documented, not pretended secure). A production bridge
  MUST verify finality inside destination consensus — a
  light client of the source chain, with its validator set
  tracked in the destination state — before any real value
  moves. That is open question Q-20; no real-value bridge
  before it and independent review.
- **Alternatives considered:**
  - *Storing the source validator set in the destination
    state and verifying finality in-state:* rejected for
    Phase 8 — it needs a light-client design (set updates,
    set staleness, proof formats) that is a phase of its own.
    The split keeps the prototype honest about what it
    proves.
  - *Trusting the relayer's word that the lock finalized:*
    rejected — the finality proof is verified, not asserted.
    The relayer carries certificates; it does not attest to
    them.
  - *Verifying only the header hash, not the full proof:*
    rejected — a header hash proves nothing about finality.
- **Consequences / verification:** the finality gate is
  tested end-to-end (`unfinalized_lock_cannot_mint`: a block
  with zero precommits is refused, nothing mints, books stay
  balanced); the forged-amount test fails at the state
  machine's field binding; `reconcile` reports all six
  conservation checks plus both chains' invariants. The
  `SimChain` that produces the certificates finalizes with
  real precommit quorums (3 of 4 validators, 100 stake
  each), so the proofs it produces are real proofs.

## ADR-042 — Relayer stub and supply reconciliation (no relayer incentives yet)

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 8).
- **Context:** B6 lists relayer incentives, fraud handling,
  and recovery as bridge requirements. This phase builds the
  accounting and the verification; the relayer is the part
  that is deliberately a stub.
- **Decision:**
  - **The relayer is a deterministic in-process queue**
    (`sicash-bridge::Relayer`): it carries certificates
    between the two simulated chains, in FIFO, LIFO, or
    duplicate-each mode. No network, no fees, no incentives,
    no clock — delivery happens only when the test calls
    `drain`. A lock certificate mints; a burn certificate
    releases.
  - **What the stub models is the relayer's power over
    delivery** — which certificates arrive, in which order,
    how often — because that is the power the accounting must
    survive. The adversarial tests use it: out-of-order
    delivery, duplicate delivery, interleaved mints and
    releases. The accounting does not depend on delivery
    order: each message contributes its amount to
    `locked_seen` exactly once, and the invariant is checked
    per transition.
  - **What the stub does NOT model:** withholding (a withheld
    certificate simply never mints — safe but illiquid),
    relayer liveness, fees, fraud proofs, or recovery from a
    halted bridge. Those stay under B6 for a later phase.
  - **Reconciliation** (`BridgePair::reconcile`) reads both
    chains' ledgers and reports six conservation checks plus
    both chains' state invariants: minted ≤ locked_seen,
    locked_seen ≤ ever locked, wrapped sum == minted,
    released ≤ ever locked, locked == cumulative − released,
    minted + released ≤ ever locked. A drift is a visible
    failed check, not a silent imbalance.
  - **The relayer cannot mint beyond its certificates:**
    every delivery passes the finality gate and the state
    machine's certificate + replay + supply checks. Its
    power is ordering and repetition only — and both are
    neutralized by the processed set and the invariant.
- **Alternatives considered:**
  - *A relayer fee / incentive scheme now:* deferred — fees
    need a fee market and a payout path (B5-gated), and
    inventing one inside the prototype would be a protocol
    decision smuggled in as plumbing.
  - *Modelling withholding as a failure:* rejected — a
    withheld certificate is not a safety failure (no wrong
    mint happens), it is a liveness failure, and liveness of
    the bridge is a later-phase concern.
- **Consequences / verification:** 4 relayer tests (FIFO,
  LIFO reorder, duplicate-each replay rejection, interleaved
  mint/release) plus the pair-level adversarial ordering
  test; every scenario ends with `reconcile().balanced`
  true. The full-drain case (burn everything, release
  everything) returns the locker to its exact starting
  balance with zero locked and zero minted.

## ADR-043 — Signed Hellos: peer-id authentication without transport encryption (Q-17, Phase 9)

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 9 decision on OPEN_QUESTIONS.md Q-17).
- **Context:** Phase 3 transport is plain TCP with no peer
  authentication (ADR-017). Message-layer signatures prevent
  forgery of votes and proposals, but any peer could claim any
  PeerId in its Hello — it just could not vote as that peer.
  The failure mode is eclipse and impersonation in peer
  bookkeeping, not forged consensus. Q-17 asks whether the
  transport needs encryption (TLS/Noise) and a handshake that
  proves the dialer holds the key for its PeerId, before the
  public testnet opens.
- **Decision — implement the authentication half, defer the
  encryption half:**
  - **Signed Hello (implemented).** `WireMessage::Hello`
    now carries the sender's public key and a signature over
    `SHA-256`-domain `b"sicash-hello-v1" || peer_id ||
    listen_addr` (`sicash-networking::sign_hello` /
    `verify_hello`). The receiver verifies, before answering,
    that the public key derives to the claimed PeerId
    (`PeerId = SHA-256(pubkey)`, ADR-016) and that the
    signature verifies under that key. A failed verification
    ends the handshake (`BadHello` on dial, silent close on
    accept) — the peer is never registered, never scored as a
    consensus fault (it may run old code), and never gets a
    connection. There is no unsigned Hello format anymore:
    decoding an old-format Hello fails (missing fixed key
    and signature fields), so old and new nodes cannot
    handshake — a deliberate wire break, recorded here, not
    hidden. The node's signing key signs Hellos only; votes
    and transactions are still signed in the node crate.
  - **Transport encryption (deferred to Phase 10).** No TLS,
    no Noise, no new crypto dependency. Reasons: (1) a
    hand-rolled encrypted transport is a new cryptographic
    protocol to get wrong, and the audited options (TLS with
    peer-id-bound certificates, Noise) each pull in a
    dependency tree against ADR-005; (2) the threat encryption
    addresses — traffic analysis and eclipse by an on-path
    observer — is mitigated, not solved, by the measures
    below, and the testnet's gossip content is public by
    design anyway; (3) the load-bearing property (nothing
    can be forged) already holds at the message layer.
  - **Mitigations recorded for the testnet:** multiple
    independent bootstrap sources + remembered peers (a
    single eclipsed bootstrap cannot isolate a node that
    already knows peers); operators run validators behind a
    firewall with only the P2P port open, or over a
    VPN/Tailscale overlay (JOIN.md §7); bootstrap PeerIds
    are published with the launch announcement, so an
    operator can check the PeerId of the peer it dialed
    against the published one — a mismatch is visible in
    the `connected peer=` log line.
- **Alternatives considered:**
  - *TLS with peer-id-bound certificates:* the standard
    answer, but it needs a TLS stack (a new dependency tree)
    and a certificate story for self-signed peer certs.
    Deferred to Phase 10, where the dependency cost can be
    weighed against the review budget.
  - *Noise protocol:* same shape — a new crypto dependency
    and a handshake state machine. Deferred for the same
    reason.
  - *Signing the Hello but not binding the listen address:*
    rejected — without the address in the payload, a peer
    could present its own id with a spoofed address and get
    other nodes to dial a victim (an amplification/reflection
    hook). The signature covers both fields.
  - *Doing nothing for Phase 9:* rejected — the Q-17 hole is
    exactly "any peer can claim any PeerId", and the signed
    Hello closes it for ~150 lines of std + the existing
    `ed25519-dalek`. Leaving it open while inviting the
    public to dial in would be negligent.
- **Consequences / verification:** `sicash-networking`
  gains `ed25519-dalek 2` as a direct dependency (same
  version already in use; see ADR-005 Phase 9 note — the
  lockfile is unchanged). Tests: Hello roundtrip with the
  new fields, `hello_signature_verifies_and_rejects_
  impersonation` (wrong id, wrong address, wrong key,
  tampered signature, old-format decode failure), and
  `impersonating_dialer_is_rejected_at_handshake` (a node
  signing with a key that does not derive to its claimed
  id never completes the handshake). The local testnet
  (Phases A–D) and the public-testnet smoke test both pass
  over signed Hellos — every connection in both runs is a
  verified handshake.

## ADR-044 — RPC: loopback-only kept for the public testnet (Q-18, Phase 9)

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 9 decision on OPEN_QUESTIONS.md Q-18).
- **Context:** the Phase 6 RPC binds loopback only and has no
  authentication (ADR-033). The machine boundary is the
  access control. Q-18 asks whether that is enough for a
  public testnet, where operators may run nodes on shared or
  remotely-managed machines. The options were (a) keep
  loopback-only and document the boundary, (b) a bearer
  token in a file next to the keys, (c) a Unix socket with
  filesystem permissions as the boundary, (d) per-method
  authorization tied to agent permissions.
- **Decision: (a) — keep loopback-only, document the boundary,
  for Phase 9.**
  - **Why not a token (b):** anyone who can read the token
    file can usually read the key files in the same data
    directory, so a stolen token implies a stolen key — the
    gain is small, and a token creates a false sense of
    "authenticated RPC" while the real boundary is still the
    machine. Rejected with the reason recorded, not silently.
  - **Why not a Unix socket now (c):** it is the right
    structural answer (filesystem permissions as the
    boundary, per-user), but it requires abstracting the RPC
    server over two listener types and is a bigger change
    than the testnet's other work; it is the named Phase 10
    follow-up, not forgotten.
  - **Why not per-method authorization (d):** it needs the
    agent permission model (ADR-034) wired into the RPC,
    which is a design change, not a hardening tweak.
  - **What keeps (a) honest:** the RPC never signs and never
    sees a private key (ADR-033), so the blast radius of an
    unauthorized local caller is submitting transactions it
    signed itself and reading state — not spending from an
    account it does not hold the key for. Every submitted
    transaction is validated by the mempool and the state
    machine before inclusion. The node refuses a
    non-loopback `rpc_addr` at startup, and JOIN.md +
    MONITORING.md tell operators to run the node under its
    own user account, never forward port 9443, and never put
    it behind a proxy.
- **Consequences:** no code change in Phase 9 (the refusal
  and the documentation already exist); the decision is
  recorded here and in PROTOCOL_SPEC.md §12.3 so Phase 10
  has a named follow-up instead of an open question.

## ADR-045 — Bridge on the public testnet: simulation-only, no real value (Q-20, Phase 9)

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 9 decision on the Phase 8 bridge limits).
- **Context:** Phase 8 built the bridge accounting with the
  finality gate in the orchestrator, not in destination
  consensus (ADR-041, Q-20). The relayer is a stub with no
  fees and no incentives (ADR-042). The question for Phase 9
  is what bridge use, if any, runs on the public testnet.
- **Decision: no bridge to any real chain runs on this
  testnet.** Bridge transactions (`TxBody::Bridge`) exist in
  the state machine and remain usable between two SICASH
  test chains for testing, but no relayer to Ethereum, BNB
  Chain, or Solana is operated, no wrapped token is listed
  anywhere, and no real value moves. The light client
  (in-consensus finality verification, Q-20) and relayer
  incentives remain Phase 10 work; a production bridge
  requires both plus independent review.
- **Consequences:** the public testnet cannot lose real value
  through the bridge, because there is none on it. The
  bridge code is exercised only where it was designed to be
  exercised in this phase — between simulated/test chains.

## ADR-046 — Testnet faucet: a CLI drip, not a service or a protocol feature

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 9).
- **Context:** a public testnet needs a way for new operators
  to get test tokens without asking anyone. The faucet must
  not become a mint, a privileged account, or a protocol
  rule — the design forbids all three (master plan §7.3).
- **Decision:**
  - **Shape.** `sicash-node faucet` signs an ordinary
    `Transfer` from a dedicated faucet key through the
    node's RPC — the same mempool/state-machine path any
    operator uses. There is no faucet transaction type, no
    on-chain faucet logic, and no mint. The faucet account
    is an ordinary account funded in the genesis
    (1,000,000 TEST by default); when its balance runs out,
    the faucet stops until the next genesis.
  - **Keys.** `init --faucet` generates a separate
    `faucet_key`/`faucet_key.pub` (mode 0600). The faucet key
    is never the node key or the agent key. Whoever holds it
    can spend the faucet balance — test tokens, worthless —
    but it lives on the faucet operator's machine only.
  - **Rate limits (local, in `faucet-state.txt`).** At most
    1,000 TEST per drip, one drip per address per 24 h, at
    most 100,000 TEST per UTC day across all recipients
    (`FAUCET_MAX_DRIP`, `FAUCET_COOLDOWN_SECS`,
    `FAUCET_DAILY_CAP` in `sicash-node::faucet`). The state
    file is one `drip <address> <unix-secs> <amount>` line
    per drip, rewritten on each drip keeping only the last
    two days. A drip is recorded only after the mempool
    accepts the transfer, so a failed submit never consumes
    the recipient's cooldown.
  - **Scope limit (honest).** The limits are per state file,
    i.e. per faucet operator, not global. Two faucets
    against the same account would double the effective
    limits. A global on-chain limit would make the faucet a
    protocol rule — explicitly not done. The docs
    (FAUCET.md) tell the operator not to run two faucets
    against one account.
- **Alternatives considered:**
  - *An HTTP faucet service:* rejected — a public HTTP
    endpoint is a new attack surface (spam, abuse, DoS)
    that needs its own auth and rate-limiting, for a
    testnet whose operators are invited, not anonymous.
    The CLI drip is enough for the launch; a service can
    be added later if the operator count justifies it.
  - *An on-chain faucet (a transaction type that mints
    test tokens):* rejected — a mint in the state machine,
    even a test-only one, is a mint. The design forbids it.
  - *No faucet (operators fund each other):* rejected —
    it makes joining depend on knowing someone, which is
    the opposite of a public testnet.
- **Consequences / verification:** 6 unit tests (max,
  cooldown, daily cap + day rollover, pruning, parse
  errors, save/load roundtrip) plus the smoke test: a drip
  settles on-chain (balance 0 → 1000) and a second drip
  inside the cooldown is refused with the rule named.
  The faucet account's funding is visible in the genesis
  file — inspectable, not hidden.

## ADR-047 — Public testnet genesis and chain id; bootstrap location left open

- **Status:** accepted (2026-11-27, implementer decision;
  the bootstrap-location half is open, Q-21).
- **Context:** the public testnet needs its own chain id and
  genesis, separate from the local dev chain, so that a
  transaction signed for one never verifies on the other
  and the two testnets cannot be confused. B1/B2 do not gate
  a testnet (ADR-002): a temporary fixed validator set is
  acceptable if clearly labelled temporary.
- **Decision:**
  - **Chain id:** `PUBLIC_TESTNET_CHAIN_ID =
    0x53_49_43_41_53_48_00_02` (decimal 6001401926297059330),
    same `SICASH` prefix as the dev chain, suffix `0x02`.
    A protocol constant in `sicash-core`, re-exported at the
    crate root, pinned by a test. `init --chain-id <n>`
    selects the chain (default: the dev chain); the genesis
    file must match the config chain id or `init` refuses it.
  - **Genesis:** produced by
    `scripts/make-public-genesis.sh` from the real bootstrap
    validators' public keys and the faucet address, and
    validated by a temporary `sicash-node init` (chain id
    match + builds a state). Defaults: 1,000,000 TEST per
    validator account, 100 stake bonded each, 1,000,000
    TEST to the faucet account. The file carries the
    TEMPORARY-set header and the "worthless by design" note.
    The template (`docs/testnet/genesis-public-testnet.txt`)
    documents the format; the generated file is the launch
    artifact.
  - **Join docs** (`docs/testnet/JOIN.md`) are written to be
    followed step by step by an outsider: build, init with
    the public chain id, config (listen/bootstrap/RPC),
    run, verify sync, become a validator, NAT/Tailscale
    options, troubleshooting. The smoke test
    (`scripts/public-testnet-smoke.sh`) proves the documented
    path mechanically on localhost.
  - **Bootstrap location: NOT decided.** Where the public
    bootstrap node lives (Boss's machine vs a VPS vs both)
    is recorded as open question Q-21 in OPEN_QUESTIONS.md
    and in `docs/testnet/DEPLOYMENT_CHECKLIST.md` §5, with
    the trade-offs listed. This phase opens no public
    infrastructure, provisions no VPS, and spends nothing.
- **Consequences:** the public testnet can be launched from
  the repo as it stands, once Q-21 is decided and the
  launch announcement (genesis + bootstrap list + chain id)
  is published. Until then, the testnet is exercisable
  locally and between machines on a private network.

## ADR-048 — Health endpoint and monitoring checklist

- **Status:** accepted (2026-11-27, implementer decision;
  Phase 9).
- **Context:** a public testnet needs a way for operators to
  tell whether their node — and the chain — is alive, without
  reading consensus internals. The existing `node_status`
  RPC and `status.json` file carry height and state root but
  no liveness judgement.
- **Decision:**
  - **RPC `health`:** chain id, height, state root, epoch,
    peers, mempool size, uptime, seconds since the last
    finalized block, and `healthy` (true when a block
    finalized within `HEALTH_STALL_SECS` = 120 s). The node
    tracks `last_finalized_at_unix` in the shared view and
    moves it only when the height moves — a replay that
    lands on the same height does not fake liveness.
  - **`status.json`** gains `peers` and `uptime_secs`
    (same file, same atomic write; the local-testnet script
    reads only height/state root, unaffected).
  - **CLI `health`** prints the same fields for operators.
  - **Monitoring checklist**
    (`docs/testnet/MONITORING.md`): the daily pass, and the
    alert thresholds — stall > 120 s, 0 peers > 10 min,
    state-root disagreement at equal height (stop and
    investigate, preserve `chain.log`), height lag > 20 for
    > 5 min, mempool > 1,000 txs, faucet < 10% of genesis
    funding, disk > 80%.
  - **Honest limit:** the 120 s threshold is a monitoring
    convention, not a consensus rule — no node behaviour
    changes at 120 s. `healthy` does not mean "on the
    canonical chain": a partitioned minority finalizing
    among itself reports healthy. Cross-check height and
    state root with other operators.
- **Consequences / verification:** 1 RPC unit test (fresh
  node healthy; stale last-block timestamp unhealthy) plus
  the smoke test (both nodes report healthy on the public
  chain id). The checklist is a document, not code — its
  value is that an operator who has never run a node can
  tell "stalled" from "broken" without asking anyone.

## ADR-049 — Transport encryption: mutual TLS with peer-id-bound certificates (Q-17, Phase 10)

- **Status:** accepted (2026-11-28, implementer decision;
  Phase 10 decision on OPEN_QUESTIONS.md Q-17). Draft for
  review — to be appended to DECISIONS.md by the parent at
  integration.
- **Context:** Phase 3 transport is plain TCP with no peer
  authentication (ADR-017). Phase 9 (ADR-043) closed the
  authentication half: Hellos are signed, the receiver
  verifies the key derives to the claimed PeerId and the
  signature verifies, and an unverifiable Hello never
  completes the handshake. What remained open — the
  encryption half of Q-17 — is that an on-path observer sees
  the full gossip graph (who talks to whom, when, how much),
  and a network attacker can impersonate a peer *at the
  transport layer* well enough to eclipse a node (it cannot
  forge votes or proposals — those are signed at the message
  layer — but it can be the peer a victim thinks it is
  talking to). The gossip content itself is public by design;
  what encryption hides is the graph, and what mutual
  authentication at the transport layer adds is that the
  peer on the other end of the socket provably holds the key
  for the PeerId in its Hello *before* any gossip flows.
- **Decision — TLS (rustls 0.23 + rcgen 0.13, ring backend),
  mutual authentication, no plaintext fallback:**
  - **TLS, not Noise.** rustls is the standard, audited TLS
    stack; Noise would need a second crypto dependency
    (`snow`) *plus* a hand-rolled handshake state machine
    around it, for a protocol whose content is public anyway.
    TLS gives the handshake, forward secrecy (ECDHE), and
    record-layer framing for free, and its failure modes are
    the industry's best-understood. The dependency cost is
    real and is counted below (ADR-005); Noise's cost would
    be a new tree *and* new protocol code, which is worse on
    both axes.
  - **Self-signed Ed25519 certificates whose key IS the node
    key.** The certificate is generated in memory at `bind`
    time from the node signing key (rcgen, PKCS#8 DER built
    from the 32-byte seed). There is no separate TLS keypair
    and no certificate file: the certificate can never drift
    out of sync with the identity, there is no new secret on
    disk, and rotation is the same as identity rotation — a
    new node key is a new PeerId. The CommonName carries the
    PeerId hex for human debugging only and is never trusted.
    Validity uses rcgen's defaults (1975–4096): the
    certificate is re-generated at every start and never
    persisted, so expiry cannot bite and no clock check is
    needed in the verifier.
  - **No certificate authority, no trust store.** Each side
    runs a custom rustls verifier (`PeerServerCertVerifier`
    / `PeerClientCertVerifier` in
    `crates/sicash-networking/src/tls.rs`) that accepts a
    peer certificate only if it is a well-formed, self-signed
    Ed25519 certificate: exactly one certificate, no
    intermediates, the outer signature algorithm is Ed25519,
    and the signature verifies over the raw TBS bytes under
    the public key in the certificate. The server name is
    ignored (there is no DNS identity here) and expiry is
    not checked (see above). A self-signed certificate is a
    claim, not a proof — so this check alone authenticates
    nothing, and is not presented as doing so.
  - **The binding check is what authenticates.** After the
    TLS handshake, the receiver extracts the public key from
    the peer's certificate and requires it to equal the
    public key in the peer's signed Hello, whose signature
    must verify under that key
    (`verify_hello_and_tls_binding`). The TLS handshake
    proves possession of the certificate's private key
    (`CertificateVerify`); the Hello proves possession of
    the claimed PeerId's key; the two proofs only line up
    for the true holder of the PeerId. A mismatch on either
    side ends the handshake with no connection, in both
    directions (dialer checks the listener's certificate
    against its Hello; listener checks the dialer's).
  - **Verification uses `ed25519-dalek`, not a second X.509
    stack.** The certificate checks need only two Ed25519
    verifications (self-signature, handshake signature) over
    bytes extracted by a minimal DER reader that parses
    exactly the fixed shape rcgen emits for an Ed25519
    self-signed certificate; anything else is rejected. No
    new direct dependency beyond the rustls/rcgen pair.
  - **No plaintext fallback (TLS always).** A peer that does
    not complete a mutual-TLS handshake never reaches the
    Hello exchange; its bytes fail `read_tls` and the
    connection is dropped without a reply. Old plain-TCP
    peers cannot connect to a TLS node, and vice versa — a
    deliberate wire break, recorded here.
  - **Protocol version in the Hello (B3 handshake half).**
    `WireMessage::Hello` gains a `protocol_version: u32`
    field (`PROTOCOL_VERSION = 1`, owned by
    `sicash-networking` — no protocol-version constant
    exists in `sicash-core`; the only nearby constant,
    `MODULE_INTERFACE_VERSION`, is the module framework's
    interface version, not the wire protocol). The Hello
    signature payload is extended to cover the version
    (`domain || peer id || listen address || version`,
    u32 big-endian), so a version cannot be downgraded in
    transit, and a Hello with any other version is rejected
    at the handshake (`BadHello` on dial, silent close on
    accept). This is the handshake half of B3 (immutable
    core / emergency recovery): clients distinguish canonical
    protocol versions by this field. The block-header half
    is a separate change (consensus code, parent's
    integration step) and is NOT part of this ADR.
  - **Transport shape preserved (ADR-017).** Same `std`
    TCP sockets, same threads, same length-prefixed framing
    (`u32` length + payload, 4 MiB cap enforced before
    allocation — now enforced when taking a frame out of the
    decrypted-plaintext buffer, so the cap still holds
    across TLS record boundaries). rustls `Connection`
    cannot be split into read/write halves, so one
    connection lives behind `Arc<Mutex<..>>` shared by the
    reader thread and the main-loop writer; the underlying
    socket *is* split (`try_clone`). The reader's `read_tls`
    calls are bounded by a 100 ms socket timeout, so a
    `send` never waits long for the connection lock
    (worst-case added send latency ≈ 100 ms — negligible
    against gossip intervals). `disconnect` shuts the socket
    down so the reader thread exits.
  - **TLS versions/schemes.** Default rustls protocol
    versions (TLS 1.2 + 1.3) with Ed25519 as the only
    offered/accepted signature scheme. No ALPN (the wire
    protocol is the only thing ever spoken on the port).
- **Alternatives considered:**
  - *Noise protocol (`snow` 0.9):* same shape as TLS —
    a new crypto dependency plus a handshake state machine
    to write and audit — with no advantage for this threat
    model: Noise's patterns (NN/IK/XX) add identity-hiding
    properties the public gossip graph does not need, and
    its ecosystem (tooling, interop, failure-mode knowledge)
    is far smaller than TLS's. Rejected: more new code, less
    understood failure modes, no compensating benefit.
  - *TLS with a separate ECDSA P-256 keypair, bound by a
    certificate extension (PeerId in a SAN URI or custom
    extension):* workable, but it creates a second key to
    generate, store (mode 0600, next to `node_key`), rotate,
    and keep in sync with the identity — and a second
    binding to audit (extension parsing, extension
    verification). Using the node key as the certificate key
    makes the binding a single equality check on bytes both
    sides already handle. Rejected: more moving parts for no
    security gain.
  - *A CA / WebPKI trust store:* meaningless for a network
    with no central authority and self-generated identities;
    a CA would be a single point of trust the chain is built
    to avoid. Rejected.
  - *Plaintext + VPN/Tailscale overlay only (keep the
    Phase 9 mitigations):* the overlay already encrypts
    traffic for operators who use it, but the default path
    (direct dial over the public internet) would stay
    observable and eclipseable. The mitigations stay valid
    as defence in depth; they are not a substitute for
    encrypting the default path. Rejected for the public
    testnet's default configuration.
  - *Hand-rolled encrypted transport:* rejected outright
    (Q-17, ADR-043) — a new cryptographic protocol to get
    wrong. Audited libraries only.
- **Consequences / verification:**
  - **Wire breaks (deliberate, third in a row).** (1) Phase 9:
    old unsigned Hellos do not decode. (2) Phase 10: old
    plain-TCP peers cannot complete the TLS handshake.
    (3) Phase 10: the Hello now carries `protocol_version`
    and its signature covers the version — a Phase 9 Hello
    fails the new decode (missing version field) *and* the
    new signature check. All three breaks are recorded, not
    hidden.
  - **The live public-testnet bootstrap (147.5.119.52:9333)
    still runs the old plain-TCP binary and was NOT
    touched.** A node built from this code cannot dial it
    until the bootstrap is redeployed with the TLS build.
    The local testnet uses the new binary. JOIN.md §7/§8/§9
    now say this explicitly, and that bootstrap PeerIds must
    be checked against the published ones (the `connected
    peer=` log line shows the actual PeerId).
  - **Dependency cost (ADR-005).** `rustls 0.23` + `rcgen
    0.13` were added to `sicash-networking` (already in
    `Cargo.toml`/`Cargo.lock` before this implementation
    started). `Cargo.lock` grows from 48 to 76 package
    entries (+28: rustls, rustls-webpki, ring, rcgen, and
    their transitive deps). All crypto is pure Rust
    (`ring` backend, no C bindings) per ADR-005 rule 3. No
    other workspace crate gains a dependency; `sicash-node`
    compiles unchanged (`TcpNetwork::bind` signature is
    unchanged; the node's Hello match uses `..`, so the new
    field needs no node change).
  - **What encryption does and does not do.** A passive
    observer no longer sees the gossip graph or message
    contents. An active attacker can still drop or delay
    traffic (no transport prevents that) and can still learn
    that two hosts talk (IP metadata). Nothing about
    consensus safety changes: votes, proposals, and finality
    proofs were already signed and verified at the message
    layer, and still are.
  - **Tests (`cargo test -p sicash-networking`: 20/20
    PASS; 13 pre-existing + 7 new).** New:
    `tls_cert_is_bound_to_node_key_and_self_signed` (cert
    key == node key; another key's cert does not match;
    forged cert with a tampered signature is rejected;
    TBS tampering is rejected; garbage is not a cert);
    `tls_two_nodes_exchange_hellos_and_gossip` (two nodes
    connect over TLS, exchange Hellos, gossip a Finalized
    block end-to-end); `plaintext_connection_to_tls_node_is_
    rejected` (a plaintext Hello is dropped at the TLS
    handshake; the listener survives and a real TLS peer can
    still connect); `impersonating_peer_with_mismatched_tls_
    cert_is_rejected` (valid TLS cert from key B + Hello
    signed by key A claiming A — listener drops it);
    `outbound_binding_check_rejects_mismatched_server_cert`
    (the dialer-side check, against a fake TLS server);
    `wrong_protocol_version_hello_is_rejected` (version 0
    and version 2 Hellos, both correctly signed for their
    version, are rejected; the correct version completes the
    handshake); `oversize_frame_over_tls_is_rejected_before_
    allocation` (an oversize length prefix inside a TLS
    session ends the connection without allocation).
    Pre-existing: `hello_signature_verifies_and_rejects_
    impersonation` now also asserts the signature covers the
    version (a v1 signature does not verify for v2 and vice
    versa). `cargo fmt -p sicash-networking` clean.
    `cargo check -p sicash-node` passes (2 unrelated
    `unused mut` warnings in `rpc.rs`, pre-existing shape).
  - **Files changed (uncommitted).**
    `crates/sicash-networking/src/tls.rs` (new, 584 lines:
    certificate generation, DER reader, verifiers, configs,
    connection wrapper, handshake pump);
    `crates/sicash-networking/src/lib.rs` (TLS transport,
    Hello `protocol_version`, version-covered signatures);
    `docs/testnet/JOIN.md` (TLS note only). No other files
    touched by this change; `Cargo.toml`/`Cargo.lock` were
    already updated before the implementation started.
- **Open items (not finished here, honestly recorded):**
  - PROTOCOL_SPEC.md §8 still describes the plain-TCP
    transport and the old Hello format. It was out of scope
    for this change and needs a follow-up edit (parent).
  - The local testnet run (`scripts/local-testnet.sh`) is
    the parent's integration step and has not been run
    against the TLS build by this change (deliberate — port
    conflicts with parallel agents).
  - The public-testnet bootstrap must be redeployed with
    the TLS build before TLS nodes can join it; until then
    the TLS and plain-TCP testnets are separate networks.
    The bootstrap's PeerId hex was not recorded here — it
    must be published with the redeploy announcement (this
    change did not dial the live bootstrap).

## ADR-050 — RPC over a Unix socket (Q-18, Phase 10)

- **Status:** accepted (2026-11-28, implementer decision;
  Phase 10 follow-up to ADR-044).
- **Context:** the Phase 6 RPC binds loopback only and has no
  authentication (ADR-033). Phase 9 kept that and documented
  the boundary (ADR-044, option (a)), naming the Unix socket
  as the Phase 10 follow-up (option (c)): filesystem
  permissions as the boundary, per-user, instead of a bind
  address. On a shared or remotely-managed machine the
  loopback boundary is weak — any local user can call the
  RPC — while a socket file owned by the node's user with
  mode 0600 admits only that user. The RPC never signs and
  never sees a key, so the blast radius stays what ADR-044
  recorded (submitting self-signed transactions, reading
  state); the socket narrows *who* can do even that.
- **Decision** (`sicash-node::rpc`, `::config`, `::node`,
  `::main`):
  - **Option, not replacement.** `rpc_socket` in the config
    (e.g. `rpc_socket = "/path/to/sicash.sock"`) or
    `--rpc-socket <path>` on `run` binds the RPC to a Unix
    socket. Loopback TCP stays the default: a config without
    the key behaves exactly as before. When a socket is
    configured the TCP listener is **not started at all** —
    serving both would keep the weaker boundary alive for
    the operator who chose the stronger one.
  - **Precedence.** `--rpc-socket` (flag) wins over the
    config's `rpc_socket`; `--rpc-addr` (flag) wins over the
    config's `rpc_addr`. Giving both flags to `run` is
    refused as ambiguous. A `--rpc-addr` flag also wins over
    a config `rpc_socket` (an explicit TCP choice beats an
    implicit socket one). In socket mode the loopback check
    is skipped — there is no TCP address to check.
  - **Same protocol, shared dispatch.** The server is
    `std::os::unix::net::UnixListener` with the same
    HTTP/JSON handling as the TCP listener: the connection
    handler is generic over `Read + Write`
    (`handle_stream`), and only the accept loop differs.
    No second dispatch, no second method table to drift.
  - **Socket file mode 0600, set at bind time.**
    `bind_unix_socket` sets the permissions immediately
    after `UnixListener::bind`, before accepting any
    connection — the bind itself creates the file with the
    process umask, which is not 0600 by default.
  - **Stale socket files are reclaimed, live ones are not
    stolen.** On start, if the path exists, the node
    probe-connects: if something answers, the bind is
    refused (`AddrInUse` — a live node is never displaced);
    if nothing answers, the file is unlinked and the bind
    proceeds. Nodes are routinely killed (Ctrl-C, the
    testnet script), so refusing on any pre-existing file
    would make every restart manual. The probe connect is
    silent server-side (a connect with no bytes closes
    without logging), the same convention as the signer
    (ADR-034).
  - **Removal on clean shutdown.** `RealNode::run` removes
    the socket file on return (success or error), and a
    `Drop` impl does the same as a backstop (e.g. `open`
    failing after the bind). A kill by signal cannot run
    either path — that is what the stale-reclaim rule is
    for.
  - **Client.** `rpc_call_unix` dials the socket with the
    identical request/reply handling; `RpcTarget`
    (`Tcp`/`Unix`) and `rpc_call_target` let the CLI take
    either `--rpc <host:port>` or `--rpc-socket <path>`
    (both together refused). `node_status` reports the
    socket as `rpc_addr: "unix:<path>"` so the transport is
    visible in the status output.
  - **No token file.** Decided: NO. ADR-044 already gave
    the reason, and it stands: a token file would sit next
    to the key files, so anyone who can read it can usually
    read the keys — a stolen token implies a stolen key —
    and a token would create a false sense of
    "authenticated RPC" while the real boundary is still
    the machine (now the socket file's permissions). The
    socket *is* the credential: possession of the right to
    connect is decided by the filesystem, per-user, with
    nothing extra to manage, rotate, or leak. If a future
    deployment needs to distinguish *which* local user may
    call *which* method, that is per-method authorization
    (ADR-044 option (d)), not a token.
- **Alternatives considered:**
  - *Socket in addition to TCP (serve both):* rejected —
    the operator who sets a socket wants the TCP surface
    gone; serving both keeps the loopback path for every
    local user and the socket adds nothing.
  - *Refuse on any pre-existing socket file (the signer
    rule, ADR-034):* rejected for the RPC — the signer is
    started deliberately and rarely, while nodes are killed
    and restarted constantly; the probe-then-reclaim rule
    keeps the safety (a live server is never displaced)
    without the manual step.
  - *Token file next to the keys (ADR-044 option (b)):*
    rejected again, for the reason above.
  - *Abstracting the listener behind a trait object:*
    rejected — two small accept loops sharing one handler
    is less machinery than a trait, and the dispatch (the
    part that must not drift) is already shared.
- **Consequences:**
  - Operators on multi-user machines can now run the node
    under its own user and point the CLI at the socket;
    other local users cannot reach the RPC at all. The
    loopback TCP default is unchanged, so existing
    deployments (including the live public-testnet
    bootstrap, which is loopback-only) are unaffected.
  - `JOIN.md` §0/§3 still documents loopback-only RPC and
    should gain the socket option (follow-up, not done
    here: operator docs are out of this change's scope).
  - A socket path on a filesystem without Unix sockets
    (or a path longer than the `sun_path` limit, ~108
    bytes) fails loudly at startup; the error names the
    path.
- **Tests:** Unix-socket roundtrip through the real server
  (`rpc_over_a_unix_socket`: `node_status` + `submit_tx` +
  error path, over `rpc_call_unix` and `rpc_call_target`);
  socket file permissions are 0600 (same test); stale file
  reclaimed, live socket refused
  (`unix_socket_stale_file_is_reclaimed_but_live_is_not_
  stolen`); config roundtrip with a socket path and
  missing/empty key meaning "no socket"
  (`rpc_socket_roundtrip_and_missing_means_none`); the
  end-to-end test
  (`crates/sicash-node/tests/unix_socket_rpc.rs`) runs a
  real node on a socket, drives it with
  `status --rpc-socket`, checks the 0600 mode while it
  runs, checks `--rpc` + `--rpc-socket` is refused, and
  asserts the socket file is gone after two clean
  shutdowns (exit + restart).

## ADR-051 — The `bond` CLI command and the Bond transaction (Phase 10)

- **Status:** accepted (2026-11-28, implementer decision).
- **Context:** JOIN.md §6 says bonding is a transaction
  signed with the node key, and that "the CLI has no `bond`
  subcommand yet (the bond path is exercised through the
  state machine and the sim harness; a `bond` CLI command is
  Phase 10 work)". Building the command exposed a gap the
  Phase 9 text elided: **there was no Bond transaction.**
  `State::bond` existed as a direct state method — used by
  genesis (`sicash-node::genesis`) and the consensus sim
  harness — but `TxBody` had only `Transfer`, `Vcr`, and
  `Bridge`, and `apply_transaction` had no bond arm. No
  signed transaction could ever invoke a bond on a live
  chain. A CLI alone could not fix that; the transaction
  type had to exist first.
- **Decision:**
  - **New transaction body (minimal core addition).**
    `TxBody::Bond { pubkey: [u8; 32], amount: Amount }`,
    tag `0x03` (`BOND_BODY_TAG`; 0x00 transfer, 0x01 VCR,
    0x02 bridge). Canonical encoding
    `tag || pubkey(32) || amount(u128 BE)`; decode rejects
    unknown tags as before.
  - **Validation** (`Transaction::validate`): zero amount
    is rejected (`ZeroAmount`, like transfers); the pubkey
    must derive to the sender (`Address::from_pubkey`,
    ADR-006 — only self-bonding exists), via the new
    `ValidationError::PubkeyAddressMismatch`. The mempool
    therefore rejects a mismatched bond before it is ever
    pooled, and `State::bond` enforces the same check again
    at apply time.
  - **Application** (`State::apply_transaction`): the Bond
    arm calls `State::bond` (balance → bonded stake,
    first bond creates the validator record, later bonds
    top it up), then consumes the sender's nonce exactly
    once on success, like every transaction. `State::bond`
    does not consume the nonce itself (genesis also uses
    it), so the arm does. The receipt carries the
    transaction hash (the mempool's identifier), not
    `bond`'s synthetic record hash. On any failure the
    state is unchanged (all of `bond`'s checks run before
    its mutation, except the u128-overflow check, which is
    pre-existing behaviour of `State::bond`).
  - **Mempool** (`is_permanently_invalid`): a bond is never
    permanently invalid from the mempool's view — whether
    it applies depends on the balance at build time — so
    it stays pooled, like a transfer. (One line; the
    compiler required the arm for exhaustiveness.)
  - **CLI** (`sicash-node bond --datadir <path>
    [--key-file <name>] --rpc <addr> --amount <n>`):
    follows `transfer` exactly — same flags, same signing
    path (`sign_and_submit_with_pubkey`, which builds the
    body from the signing key's public key), default key
    `node_key`. The node key IS the validator identity:
    its public key derives the validator address, so no
    `--address`/`--pubkey` flag exists — a bond for any
    other key would be rejected by validation anyway. The
    RPC target may be any proposing node, not just the
    local one: a bond submitted to a node that never
    proposes is never included (no mempool gossip,
    ADR-036). `--rpc-socket` works like every other
    command (ADR-050). The command prints `tx_hash`,
    `bonded: <amount>`, and the reminder that the
    validator joins at the next height boundary.
  - **Operator visibility.** New RPC method `get_validator
    {address}` (bonded/unbonding stake as decimal strings,
    unbonding maturity epoch, bonded epoch, derived
    status) and new CLI `sicash-node validator --rpc
    <addr> --address <hex>` printing the same record.
    `get_account` shows the balance fall but not the
    stake; without this the operator could not confirm a
    bond landed.
  - **No consensus change.** Verified before writing one:
    `RealNode::apply_block_and_advance` rebuilds
    `ValidatorSet::from_state` after every finalized block
    and calls `Engine::advance_height(set, header)`, which
    replaces the engine's validator set — so a newly-bonded
    validator is admitted at the next height boundary,
    exactly as JOIN.md §6 and ADR-014 promise, and as
    unbonding already exercised. The end-to-end test below
    proves it; `sicash-consensus` is untouched.
- **Alternatives considered:**
  - *Bond via `submit-tx` with a hand-built transaction
    (the JOIN.md §6 interim path):* unusable in practice
    — there was no Bond body to build — and it is not an
    operator interface anyway. The interim text in JOIN.md
    §6 is now stale and should point at `bond`.
  - *Bond as a `VcrOp`:* rejected — staking is not a
    contribution task, and the VCR path carries task/claim
    semantics (ids, evidence, points) a bond must not
    inherit. A top-level body keeps the encoding and the
    validation separate.
  - *A dedicated `bond` RPC method that signs server-side:*
    rejected — the RPC never signs and never sees a key
    (ADR-033); the CLI signs locally and `submit_tx` takes
    the pre-signed transaction, like every other signing
    command.
  - *Genesis-only bonding (no live bond at all):* rejected
    — it would leave every joiner dependent on the launch
    operator for validator admission, which contradicts the
    open testnet JOIN.md describes.
- **Consequences:**
  - Old nodes do not know tag 0x03: a Bond transaction
    submitted to a pre-Phase-10 node is rejected with
    "unknown tx body tag". The public testnet is a testnet
    (all operators rebuild from the same source); no
    migration path is needed. A Bond transaction is
    otherwise an ordinary transaction: same nonce rules,
    same mempool rules, same block inclusion.
  - `PROTOCOL_SPEC.md` §2.2 (transaction format) and §5.4
    (staking) document `bond` as a state method, not as a
    transaction body; they need a §2.2/§5.4 update naming
    tag 0x03 and the nonce rule. Follow-up, not done here
    (the spec is out of this change's scope).
  - JOIN.md §6's "the CLI has no `bond` subcommand yet"
    paragraph is now stale and should be replaced with the
    `bond` usage (same follow-up).
- **Tests:**
  - Core (`sicash-core`): `bond_transaction_applies_
    through_apply_transaction` (encode/decode roundtrip,
    balance → stake, nonce consumed once, receipt carries
    the tx hash, replay is a nonce mismatch, top-up with
    the next nonce) and `bond_transaction_rejects_bad_
    bonds` (zero amount, wrong pubkey at validate and at
    apply, over-balance; nothing moves on failure).
  - Mempool (`sicash-mempool`): `submit_accepts_a_valid_
    bond` (accepted, and not pruned as permanently
    invalid) and `submit_rejects_a_bond_with_the_wrong_
    pubkey`.
  - Node (`sicash-node::rpc`): `get_validator_reports_
    the_record` (unknown validator errors; bonded record
    reads back with stake, epoch, status, pubkey).
  - End-to-end
    (`crates/sicash-node/tests/bond_end_to_end.rs`):
    three real nodes (0 and 1 genesis validators at 100
    stake each; 2 funded, not a validator); `bond
    --datadir node2 --rpc <node0> --amount 300`; the
    validator record shows 300 once finalized; node 0 is
    killed and nodes 1 + 2 (400/500 stake) keep finalizing
    at least 5 further heights with agreeing state roots
    — proving the bonded validator is in the active set
    with voting power and finalizes, not merely recorded.

## ADR-052 — Q-16(b) evidence pruning: drop applied-and-old evidence, never unapplied evidence

- **Status:** accepted (2026-11-28, implementer decision; decides
  OPEN_QUESTIONS.md Q-16(b)).
- **Context:** ADR-015 keeps every observed double-sign evidence
  in the engine's log as the audit trail, forever. The log grows
  by one entry (two full signed votes) per distinct double-sign
  a node observes, and nothing ever removes an entry. Phase 2
  sims are short, so this never showed; a production node that
  runs for months accumulates an unbounded log. Q-16(b) asks for
  pruning — drop evidence once applied and older than N heights
  — with the hard rule that evidence not yet included in a
  finalized block must never be dropped.
- **Decision:**
  - **The rule.** `Engine::prune_evidence` (called
    automatically from `Engine::advance_height`) drops a log
    entry exactly when both conditions hold: (a) the evidence
    has been **applied** — its slash landed from a finalized
    block — and (b) its offense height is more than **N = 100
    heights** old (`current_height - offense_height >
    EVIDENCE_PRUNE_AFTER_HEIGHTS`). Evidence that has not been
    applied is **never** dropped, however old.
  - **What "applied" means, and where it is recorded.** The
    engine itself records applied keys
    (`applied_evidence: BTreeSet<(Address, u64, u32, VoteType)>`,
    keyed exactly as `DoubleSignEvidence::key`). The commitment
    point is `advance_height`: the caller must have applied the
    finalized block — and the slashes for the evidence it
    carried — before advancing, so the engine takes the last
    finalized block's evidence (stashed at finalization, in both
    `finalize_by_hash` and the sync path `adopt_finalized`) and
    records its keys as applied, then prunes. No signature
    changes were needed: the real node (`sicash-node`) already
    applies slashes and then calls `advance_height`, in that
    order, so it gets pruning with no code change. The sim
    harness mirrors the same order.
  - **N = 100 heights.** An honest proposer normally includes
    observed evidence within a few heights of observing it (the
    sim shows a slash landing within ~6 heights even when the
    equivocator itself proposes first), so 100 heights is more
    than an order of magnitude of margin over any plausible
    inclusion delay — including a long partition, a slow
    proposer rotation, or a node that was offline and re-syncs.
    It is small enough that the log stays bounded: at most the
    evidence observed in the last ~100 heights plus whatever is
    still unapplied. Heights and epochs are not coupled in the
    current code (there is no heights-per-epoch constant), so
    the bound is expressed in heights, not epochs. The value is
    a B5-style parameter: a production node may tune it; the
    tests pin the behavior, not the number.
  - **Pruning is local bookkeeping, not a consensus rule.** The
    evidence log is not part of `State` and is not committed by
    the state root; carrying evidence in a proposal is a
    proposer-local choice (a proposal carrying already-applied
    evidence is still valid — application is idempotent per
    key); and the prune decision depends only on the node's own
    finalized history. Two nodes pruning on different schedules
    — or with different N — still agree on every block and every
    state root. The rule is deterministic given a node's own
    finalized history (same history → same log), so it is
    reproducible, just not consensus-critical. This is why N
    needs no cross-node agreement and no protocol change.
  - **The applied-keys set is kept permanently, deliberately.**
    Dropping an applied key would let a Byzantine proposer
    re-carry the same evidence in a later block and slash the
    same offense a second time, breaking ADR-015's at-most-once
    promise (the slash is 10% of current stake each time it is
    applied, so a second application is a real second penalty,
    not a no-op). The set is not pruned. Its per-entry cost is
    one small tuple, versus two full signed votes per log entry,
    so the log — the dominant memory — is what pruning bounds.
    The same applies to the node's own applied set (the sim
    node's and the real node's `applied_evidence`): it is the
    at-most-once guard at application time and is retained.
  - **One log entry per evidence key.** `on_vote` and
    `record_evidence` deduplicate by key: a third conflicting
    vote from the same voter is the same violation, and
    re-logging it would let one offender bloat the log without
    bound. The first evidence for a key already proves the
    offense; later copies add nothing for slashing.
- **Alternatives considered:**
  - *Prune applied evidence after fewer heights (e.g. N = 10):*
    rejected — the log would be tighter, but the margin over
    inclusion delay would shrink to ~2x the worst case seen in
    the sim, and applied evidence has audit value (a node
    operator debugging a slash wants the recent evidence
    around). 100 keeps a generous audit window while still
    bounding the log.
  - *Prune unapplied evidence once it is old, too:* rejected —
    it violates the Q-16(b) hard rule, and it would silently
    strand a slashable offense: evidence observed late (e.g. by
    a node returning from a long partition) would be dropped
    before any honest proposer could carry it.
  - *An admissibility age bound (a consensus rule: proposals
    carrying evidence older than N heights are rejected):*
    rejected for Phase 10 — it would let the applied-keys set
    be pruned too (no valid proposal could ever re-carry old
    evidence), but it changes consensus validity: evidence that
    arrives late through no fault of its own would become
    unslashable forever, and the bound would have to be
    reconciled with ADR-027's epoch-based unbonding window.
    Recorded as an open follow-up (see below), not smuggled in
    as a pruning detail.
  - *Prune by wall-clock age instead of heights:* rejected —
    the engine never reads a wall clock (all time inputs are
    explicit parameters); heights are the engine's own clock.
  - *Keep the log forever and rely on node restarts / log
    rotation:* rejected — restarts do not bound a log that is
    reloaded from disk, and external rotation is not a protocol
    answer.
- **Consequences / tests:**
  - Engine unit test
    `evidence_pruning_drops_applied_old_keeps_unapplied_old`:
    applied evidence older than N heights is pruned,
    unapplied evidence of the same age is kept, applied-but-
    recent evidence is kept, and after advancing past the
    horizon for everything, only the never-applied evidence
    survives.
  - Engine unit test `double_sign_logged_once_per_key`: a
    repeat offender produces one log entry per key.
  - Engine unit test
    `record_evidence_marks_equivocator_before_tally` and
    `record_evidence_for_past_height_logs_without_marking`
    (ADR-053 support): `record_evidence` verifies, marks, and
    dedups; past-height evidence is logged without marking.
  - Sim resource-bounds test
    `sim_evidence_pruning_bounds_log_over_long_run`: 150
    heights with a double-voter producing two evidences per
    height (its stake topped up +100 every 10 heights so the
    evidence keeps flowing — two 10% slashes per height
    compound to x0.81 per height, and a per-height top-up would
    orphan the next height's already-broadcast round-0 proposal
    on every height: a node can advance and propose the next
    height in the same step the previous height finalizes, so
    any between-heights state mutation invalidates that
    proposal and round 1 rebuilds. With a top-up every 10
    heights the sustained rate is (9 * 2 + 4) / 10 = 2.2
    evidences per height). Every honest node's log stays within
    the bound (300; pruned steady state ~220) while over 100
    evidences were applied; no entry older than the horizon
    survives; all nodes agree on the state root after the run.
    The bound sits below the unpruned total (~328), so it fails
    if pruning ever stops working.
  - All pre-existing consensus tests still pass: 72 total in the
    crate (63 pre-existing + 9 new — 4 engine, 5 sim),
    `cargo test -p sicash-consensus` green, `cargo fmt` clean.
- **Open follow-ups:**
  - *Per-epoch point buckets* (`State::epoch_points` in
    `sicash-core`, ADR-030) also grow unboundedly — one entry
    per (epoch, address) with points, never removed — and are
    committed by the state root. Pruning them is a *consensus*
    change (it alters the state-root encoding), not local
    bookkeeping, and belongs to the crate that owns the state
    (`sicash-core`), outside this change's scope. The question
    for that change is how long settled buckets must be retained
    (the dispute window is 2 epochs, ADR-028; reward payout is
    simulation-only, ADR-031, so on-chain retention need is
    currently nil — but any pruning rule must be a consensus
    rule all nodes apply identically).
  - *Admissibility age bound* (see alternatives): if the
    protocol ever wants the applied-keys set bounded too, the
    clean way is a consensus validity rule rejecting evidence
    older than N heights in proposals. That strands
    late-arriving evidence by design and needs a protocol-level
    decision, not a pruning change.

## ADR-053 — Q-15 equivocation-excluded quorums under asynchrony: the limit, demonstrated, and two contained hardenings

- **Status:** accepted (2026-11-28, implementer decision; decides
  OPEN_QUESTIONS.md Q-15 as far as it can be decided — the
  residual limit is recorded honestly below, not closed).
- **Context:** ADR-013 excludes an equivocating validator's votes
  from quorum counts from the moment double-sign evidence is
  observed. Q-15 asks whether that rule is sufficient as
  defense-in-depth, or whether the protocol needs a stronger
  mechanism (evidence gossiped with priority, or a finality delay
  that lets evidence propagate before a block is treated as
  final). The question matters because in a truly asynchronous
  network a node can act on a precommit quorum *before* the
  equivocation evidence reaches it — and the >1/3 Byzantine sim
  test demonstrates safety only in the harness's delivery order
  (evidence delivered before the node acts on the quorum). The
  safety assumption remains <1/3 Byzantine (SECURITY_MODEL.md
  assumption 2); the exclusion rule does not remove it.
- **Decision — the verdict:** the exclusion rule is **sufficient
  as defense-in-depth within the <1/3 assumption, and no local
  rule can extend safety beyond it**. That is not a shrug: it is
  the standard BFT bound. With >1/3 Byzantine voting power and
  fully asynchronous delivery, an adversary that controls
  message ordering can always arrange for some node to see a
  quorum before it sees the evidence that would exclude a member
  of that quorum — no deterministic rule running on one node's
  local view can rule that out, because the node cannot
  distinguish "the evidence does not exist" from "the evidence
  is delayed". The protocol therefore keeps assumption 2 and
  does not claim safety beyond it. What the protocol *can* do —
  and now does — is shrink the window in which the ordering
  race is winnable to the cases an adversary must actively
  sustain (multi-step delay of the evidence), and close the
  races that happen under ordinary reordering. Two contained
  mechanisms are implemented; the finality-delay option is
  sketched as an open follow-up, not implemented (see below).
- **The limit, demonstrated (adversarial simulation):** the sim
  now supports adversarial message scheduling
  (`Faults::adversarial_evidence_delay`): the conflicting
  (second) vote of a double-sign is delayed by N extra steps on
  its way to a chosen victim, while the first vote travels
  normally. The test
  `sim_adversarial_evidence_delay_victim_finalizes_on_equivocator_quorum`
  builds the sharp case — six validators, 100 stake each
  (total 600, quorum 401); node 5 crashed, so online honest
  power is 400, below quorum on its own; node 4 double-votes
  precommits only (new `ByzantineBehavior::DoublePrecommit`),
  so every node reaches a prevote quorum honestly (500 ≥ 401)
  and the race is purely about the precommit evidence. The
  adversary delays node 4's conflicting precommit by 10 steps
  to node 0 only. Outcome, asserted step by step:
  - Node 0 finalizes height 0 with an empty evidence log — it
    acted on the quorum *before* the evidence reached it — and
    its finality proof contains node 4's precommit, proving the
    quorum depended on the equivocator (500 counted, 400
    without it).
  - Nodes 1–3, which saw the evidence on time, exclude node 4
    and stall (400 < 401), each holding the evidence.
  - The delayed vote reaches node 0 eventually — too late in a
    second sense as well: node 0 has already advanced past
    height 0, its vote tables are cleared, and a single late
    vote cannot rebuild the evidence (evidence needs *both*
    conflicting votes). Node 0's log stays empty while the
    stalled nodes hold the evidence. The victim does not just
    act early; it never learns of the offense from the late vote
    alone. That is a second, distinct consequence of the limit,
    and it motivates the evidence-gossip follow-up below.
- **Mechanism 1 — evidence-priority gossip (implemented, in the
  sim harness).** The network recognizes a vote that conflicts
  with a previously seen vote from the same voter as
  double-sign evidence and delivers it on a priority lane:
  minimal delay, never duplicated (`Faults::evidence_priority`,
  default on). Evidence is small, self-verifying, and rare;
  getting it to every node before a quorum forms is what lets
  the exclusion bite. The test
  `sim_evidence_priority_gossip_closes_race_under_random_delay`
  runs the same 6-validator scenario under random delays
  (0..3 steps) across 40 seeds: with the lane on, no seed
  finalizes on the equivocator's votes; with the lane off, at
  least one seed does — the race is real, and the lane closes
  it under benign (non-adversarial) delay. (Forty seeds, not
  eight: the no-priority race fires on roughly a quarter of
  seeds, so 0/8 was plausible bad luck at ~10%, while 0/40
  would be ~1e-5.) The test builds the networks with the delay
  range up front (`with_faults`): the round timeout (8 + 2 *
  delay_max steps) is derived from the range at construction,
  and mutating `faults.delay_max` afterwards leaves 8-step
  rounds that time out and churn before any quorum can form —
  found while debugging this test, which failed 0/40 on a stale
  timeout before the fix. A mechanism test
  (`sim_evidence_priority_delivers_next_step`) pins the lane
  directly: priority evidence is due the very next step for
  every recipient. **Honest limit of this mechanism:** the lane
  cannot outrun an adversary that controls delivery order — the
  adversarial test runs with the lane on, and the victim still
  finalizes. Priority shrinks the window to adversaries that
  can sustain a multi-step delay; it does not close it.
- **Mechanism 2 — batch pre-scan for equivocation (implemented,
  engine + sim node).** Before applying any vote in an inbox
  batch, the node scans the batch for two signed conflicting
  votes from one voter — and for a batch vote conflicting with
  a vote the engine already holds — and reports the pair via
  the new `Engine::record_evidence`, which verifies the pair
  and marks the voter equivocated *before* any vote in the
  batch is tallied. This closes the same-batch ordering race.
  The test `sim_evidence_prescan_closes_same_batch_race` shows
  both sides: with the pre-scan off, every honest node
  finalizes height 0 counting the equivocator (the first vote
  of the pair completes the quorum before the second is
  processed); with it on, the height stalls (400 < 401) and
  every honest node holds the evidence. Two design notes:
  - A naive "process conflicting votes first" ordering does
    NOT close this race: whichever vote of the pair is
    processed first runs its quorum check while the voter is
    still unmarked, so if it is the quorum-completing vote,
    finality triggers before the conflict is seen. The pre-scan
    works because it detects the pair *before processing any
    vote* and marks the voter first — the evidence is
    self-evident from the two signatures, so pre-marking needs
    no trust in any reporter.
  - The pre-scan cannot close the cross-step race: evidence
    delayed by whole steps is not in the batch at all. That is
    the residual limit, demonstrated by the adversarial test.
  - Supporting engine API: `Engine::held_vote` (the vote
    already held from a voter for a round/type) and
    `Engine::record_evidence` (verify, mark, log, deduplicated
    by key). `record_evidence` also accepts evidence about an
    *earlier* height for the log — without marking the voter,
    since exclusion is per-height (ADR-013) — so a future
    evidence-gossip message can report a pair to a node that
    already advanced past the offense height. Engine tests pin
    both behaviors.
- **Alternatives considered:**
  - *Finality delay (wait K steps after observing a precommit
    quorum before treating the block as final):* **not
    implemented; recorded as an open follow-up with the design
    sketched.** It is the only mechanism in this family that
    addresses the cross-step race, and it does so by changing
    the assumption, not by removing it: a delay helps only
    against evidence delayed by *less* than K, i.e. only under
    a partial-synchrony bound (evidence arrives within Δ, delay
    K > Δ). Under unbounded adversarial delay no finite K
    closes the gap — the adversary just delays past K. And it
    changes what "final" means to every consumer of finality:
    a block would be observed-final but not yet settled for K
    steps, the node would need a "pending finality" state with
    rollback-or-confirm semantics if evidence arrives inside
    the window, and the RPC/status surface would have to
    distinguish the two. That is a protocol-level decision
    (needs a synchrony bound the protocol currently does not
    make, and a definition of "settled" for clients), not a
    Phase 10 hardening. The sketch: on observing a precommit
    quorum, record the block as *candidate-final* and start a
    K-step timer; treat it as final only if no equivocation
    evidence against a quorum member arrives within K; if
    evidence arrives, re-tally without the equivocator and
    confirm only if the quorum survives. K must exceed the
    evidence propagation bound Δ, which must itself be
    justified (gossip diameter × per-hop delay under the
    assumed network model).
  - *Inbox reordering alone (no pre-scan):* rejected — see the
    pair-ordering argument above; it only helps when the
    conflicting vote conflicts with an already-stored vote, and
    even then only if it is processed before the
    quorum-completing vote, which ordering by arrival cannot
    guarantee.
  - *Stronger exclusion (a known equivocator's votes excluded
    at all future heights, not just the offense height):*
    rejected for Phase 10 — it changes ADR-013's per-height
    rule, and it does not address the race anyway: the victim
    has not *observed* the equivocation yet, so no exclusion
    rule, however broad, can apply to it. The exclusion can
    only bite on evidence the node has.
  - *No mechanism (exclusion alone):* rejected — the sim shows
    the same-batch race is winnable under ordinary reordering,
    not only under attack. The pre-scan and the priority lane
    are cheap and close the winnable-by-accident cases.
- **Consequences / tests:**
  - Engine tests: `record_evidence_marks_equivocator_before_tally`
    (marking excludes the voter from the polka; control engine
    without the mark precommits) and
    `record_evidence_for_past_height_logs_without_marking`
    (past-height evidence is logged for the future
    evidence-as-gossip path, without marking the voter —
    exclusion is per-height per ADR-013).
  - Sim test `sim_evidence_prescan_closes_same_batch_race`: with
    the pre-scan off, the conflicting precommit is processed
    after the vote it conflicts with (broadcast order), so the
    first vote completes the quorum — every honest node finalizes
    height 0 counting the equivocator, and the finality proof
    shows its precommit in the quorum. With the pre-scan on, the
    pair is detected before any vote in the batch is tallied, the
    equivocator is excluded, and the height stalls (400 < 401).
  - Sim test
    `sim_adversarial_evidence_delay_victim_finalizes_on_equivocator_quorum`:
    six validators at 100 each (total 600, quorum 401), node 5
    crashed so online honest power is 400 — below quorum alone —
    node 4 double-precommits, and the victim's (node 0) copy of
    the conflicting vote is delayed 10 extra steps while the
    quorum's votes arrive first. Node 0 finalizes on the
    equivocator's votes with an empty evidence log at that moment
    — it acted on the quorum BEFORE the evidence reached it —
    while the other honest nodes see the evidence in time and
    stall. The delayed vote reaches node 0 eventually, but too
    late in a second sense: its vote tables were cleared at
    `advance_height`, so the single late vote matches nothing.
    This is the demonstrated limit — no local rule closes it
    under full asynchrony.
  - Sim test
    `sim_evidence_priority_gossip_closes_race_under_random_delay`:
    the same 6-validator scenario under random delays (0..3
    steps) across 40 seeds: with the lane on, no seed finalizes
    on the equivocator's votes; with the lane off, at least one
    seed does.
  - Sim test `sim_evidence_priority_delivers_next_step` (mechanism
    check): a conflicting vote broadcast with the lane on is due
    the very next step for every recipient.
  - All pre-existing consensus tests still pass: 72 total in the
    crate (63 pre-existing + 9 new — 4 engine, 5 sim),
    `cargo test -p sicash-consensus` green, `cargo fmt` clean.
- **Open follow-ups:**
  - *Finality delay:* on observing a precommit quorum, record the
    block as candidate-final and start a K-step timer; treat it as
    final only if no equivocation evidence against a quorum member
    arrives within K; if evidence arrives, re-tally without the
    equivocator and confirm only if the quorum survives. K must
    exceed the evidence propagation bound Δ, which must itself be
    justified (gossip diameter × per-hop delay under the assumed
    network model). Under unbounded adversarial delay no finite K
    closes the gap — the adversary just delays past K — so this
    needs a partial-synchrony bound the protocol currently does
    not make, and a definition of "settled" for clients (a block
    would be observed-final but not yet settled for K steps, with
    rollback-or-confirm semantics if evidence arrives inside the
    window). Protocol-level decision, not Phase 10 hardening.
  - *Evidence as a first-class gossip message:* a node that
    finalizes early can never learn of the offense from a single
    late vote — its vote tables are cleared at `advance_height`,
    so the second vote alone matches nothing. Bundling both votes
    of a double-sign as one gossip message would let late evidence
    arrive, be verified, and be recorded (`record_evidence`
    already accepts past-height evidence into the log for exactly
    this path, without marking the voter). Follow-up for the
    gossip owner.
  - *Priority lane in real gossip:* the sim network has the lane;
    real gossip (`sicash-node/src/gossip.rs`, flood with
    seen-set) has none — conflicting votes have different gossip
    IDs so the second vote is always forwarded, but with no
    priority. Wiring a priority lane into real gossip is a
    follow-up for that crate's owner.

## ADR-054 — Q-19 untrusted-code isolation: one worker process per foreign-module call, stdio IPC, parent-side budget enforcement

- **Status:** accepted (2026-11-28, implementer decision; decides
  the *execution* half of OPEN_QUESTIONS.md Q-19 — see the
  verdict at the end. Merged into DECISIONS.md at integration; the Q-19 gate
  itself is NOT met (see the verdict at the end).)
- **Context:** ADR-038's sandbox meters adapters
  cooperatively: an adapter consumes a `Budget` as it works,
  and the sandbox stops it when the budget runs out. But a
  malicious adapter can ignore the budget handle and spin
  forever; the in-process wall-clock timeout
  (`run_with_timeout`) abandons the thread without killing
  it, and the memory limit is a declaration the host cannot
  measure in-process. In-process adapters are therefore
  trusted compiled code, and the builtin set is reviewed code.
  Phase 9 decided third-party modules are NOT accepted on the
  public testnet (ADR-037 promotion rule: a module becomes
  consensus-visible only by code change + ADR + review).
  Q-19 asks whether the framework needs true isolation of
  foreign code — a Wasm runtime with metered execution, or a
  separate process per module with IPC — before third-party
  modules are accepted. This ADR answers the mechanism
  question for the process side. It is implemented in
  `sicash-core::modules` (the isolated-execution section) and
  tested in `sicash-core` and `sicash-modules`; no new
  dependency was added (std-only) and no file outside those
  two crates' module code was touched.
- **Decision:**
  - **One worker process per foreign-module call.** The node
    spawns a worker for each isolated call and the worker
    exits after one call. The worker is the same binary
    re-executed with the hidden subcommand `sicash-node
    module-worker` — no new crate, no new binary target, no
    new dependency. The worker entry is
    `sicash_core::modules::module_worker_main(registry)`: it
    reads one framed request on stdin, runs one adapter call
    against the registry it is given, writes one framed
    response on stdout, and exits. The parent side is
    `IsolatedRunner` (`verify_isolated` /
    `solve_isolated`, plus `_as` variants that pin one exact
    module id + version instead of resolving by kind).
  - **IPC over stdio pipes, length-prefixed frames.** The
    framing is `magic "SICW" || version 1 || u32 big-endian
    payload length || payload`, with a 1 MiB per-frame cap.
    The request payload is the whole IPC surface: module id
    + version, the task record (canonical encoding), the
    evidence (verify only), the resume cursor (solve only),
    and the compute-budget limit. There is deliberately no
    field for state, a data directory, a key, or any I/O
    handle — the worker cannot receive what the request
    cannot carry. The response payload is the adapter's
    verdict (the `VerifyError` / `SolveOutcome` encoding)
    plus the budget the worker spent, or a worker-level
    error (`UnknownModule`, `BadRequest`, `Internal`) when
    no adapter ran. A Unix socket was considered and not
    needed: stdio pipes carry exactly one request and one
    response per process, and the parent already owns both
    ends; a socket would add an address (a filesystem path
    or port) with nothing to connect to it.
  - **The child gets nothing else.** It is spawned with a
    cleared environment (only the `SICASH_MODULE_WORKER=1`
    marker, which exists so a test binary can act as a
    worker — see Tests), a neutral working directory (`/`),
    and piped stdio. It cannot inherit the node's secrets
    from the environment or reach the data directory through
    a relative path. The worker signals readiness with one
    line on stderr before reading stdin; the parent waits
    for it, so the RSS baseline (below) is measured on a
    settled worker blocked on input, not a half-started
    process.
  - **The parent enforces the budget outside the child.**
    The wall-clock timeout is measured from the moment the
    request is sent (so slow worker startup cannot cause a
    false timeout) and is enforced by killing the child
    (`IsolatedError::Timeout`). The memory budget is
    enforced by polling the child's RSS in
    `/proc/<pid>/status` (`VmRSS`, Linux; std-only) every
    5 ms and killing on breach
    (`IsolatedError::MemoryExceeded`). The enforced limit is
    `baseline RSS + 2 MiB slack + declared
    max-memory-bytes`: the baseline is the settled RSS of
    the worker blocked on stdin (two consecutive equal
    samples), and the 2 MiB slack is the worker's own
    per-call page-in allowance (stdio buffers, allocator
    arenas, harness output) — measured on the dev VM, a
    well-behaved call grows ~0.3 MiB past the settled
    baseline, and a 64 KiB budget with no slack killed
    well-behaved modules spuriously (found by the stability
    runs; see Tests). RSS enforcement therefore catches
    unbounded growth, not overruns of a few hundred KiB
    above the declared budget; that limit is stated, not
    hidden. On a system without `/proc`, RSS polling
    returns `None` and the memory budget is unenforced —
    the wall-clock timeout still applies — and
    `rss_polling_available()` reports which case holds.
  - **Determinism: the isolated path returns exactly the
    same result as the in-process path for the same input.**
    The worker runs the same adapter code under the same
    deterministic compute budget, catches panics exactly as
    the in-process registry does (verify → `ModuleFailed`,
    solve → `NotFound`), enforces the same evidence cap
    before the adapter runs, and reports its budget spent so
    the parent can charge the caller's budget (clamped to
    what remains, so a lying worker cannot inflate the
    charge). The parent resolves the module in its own
    registry and the worker resolves it by (id, version) in
    its own; a disagreement surfaces as `UnknownModule`,
    never as a silent substitution. This is tested, not
    assumed (see Tests).
  - **The isolated path is node-local only, never
    consensus.** A wall-clock timeout is non-deterministic
    across nodes (ADR-038), so consensus verification stays
    with the in-process builtin registry, and the builtin
    adapters stay in-process — they are reviewed code, and
    the ADR-037 promotion rule is unchanged: a module
    becomes consensus-visible only by code change + ADR +
    spec update. The isolated path serves node-local solving
    and offline verification of non-builtin (foreign)
    modules. The compute budget inside the worker is still
    the manifest's `max-compute-units`, capped additionally
    by the caller's remaining budget for solves; the
    wall-clock timeout defaults to the manifest's
    `timeout-ms` when nonzero, else 5 s — an isolated call
    always has a timeout, never "run forever".
  - **Remaining integration step (not done in this task,
    by scope).** The worker entry exists, but the node
    binary does not call it yet: the dispatch needs one
    match arm in `sicash-node`'s argument handling —
    `Some("module-worker") => return
    sicash_core::modules::module_worker_main(&registry);`
    — where `registry` is the node's module registry (the
    builtin registry, plus whatever foreign registry the
    loading story below provides). That file was outside
    this task's scope; the parent applies the hook at
    integration, and the end-to-end run through the real
    node binary is the first acceptance check (see the
    verdict).
- **Alternatives considered:**
  - *Wasm runtime (wasmtime) — REJECTED for this phase.*
    Wasm is the other direction Q-19 names, and it would
    give finer metering (instruction counting) and a
    filesystem sandbox in one package. It is rejected now
    because it pulls a very large dependency tree and build
    weight onto this dev VM and a new audit surface (the
    runtime itself, the ABI, the metering), against ADR-005's
    minimal-dependency rule, for a need the process
    boundary already meets: a foreign module cannot hang
    the node, cannot crash it, and cannot grow memory
    without bound. The burden of proof was on switching,
    and no concrete case was found where process isolation
    is insufficient for the *execution* half of Q-19. If a
    future loading story needs code that arrives over the
    wire (rather than compiled in), Wasm becomes the
    natural vehicle for it — this ADR does not foreclose
    that; it records the process boundary as the mechanism
    that must then be kept, with Wasm inside it or instead
    of the native adapter.
  - *Dynamic loading (dlopen) — rejected for this phase.*
    Same audit-surface and ABI problem as Wasm, with weaker
    isolation (loaded code shares the node's address space,
    so a spinning module is back to the ADR-038 problem).
  - *Thread timeout only (the status quo) — rejected.* It
    abandons the thread without killing it (ADR-038's
    honest limit). The whole point of this ADR is a kill
    the host can actually perform.
  - *seccomp / namespaces / chroot for a filesystem
    sandbox — rejected for this phase.* Not std-only: it
    needs libc syscalls (and, for namespaces, privilege
    the node may not have). The process boundary here
    deliberately does not claim filesystem isolation (see
    Consequences).
  - *Unix socket instead of stdio pipes — considered, not
    needed.* See the Decision: one request and one response
    per process need no address.
  - *Reusing the node binary vs a separate helper binary —
    decided for reuse.* A helper binary would need a new
    crate or a `[[bin]]` target (a Cargo.toml change, out
    of scope) and a second artifact to deploy; re-executing
    the node binary keeps one artifact and one code path.
- **Consequences:**
  - A foreign module can no longer hang the node (killed
    at the timeout), crash it (a panic is caught in the
    worker; a worker crash is a `WorkerFailed`, not a node
    crash), or grow memory without bound (killed at
    baseline + slack + budget). These are tested
    adversarially, not asserted.
  - The node never hands a foreign module any state: the
    request carries only task + evidence, the environment
    is cleared, the working directory is neutral. What is
    NOT guaranteed: the worker runs as the same uid and can
    read any file that uid can read *if it guesses the
    path* — there is no chroot, namespace, or seccomp
    filter in this phase, and `/proc` self-inspection
    (e.g. `/proc/self/cwd`, `/proc/self/environ`) is
    available to it (the state-access test asserts those
    show only the cleared environment and `/`). A
    filesystem sandbox is future work, not claimed here.
  - Execution isolation is delivered; **code loading is
    not.** A foreign module's code must still be compiled
    into the binary to run — there is no Wasm runtime, no
    dynamic loader, and no on-disk module store in this
    phase. The runner is an execution boundary, not a
    loader. How a third party's code reaches a node (and
    what review gates that) is a separate, still-open
    decision; until it lands, "foreign" in this ADR means
    "a registered non-builtin adapter whose code is in the
    binary", and the isolated path is the safe way to run
    it.
  - Cost: one process spawn per isolated call (tens of
    milliseconds on the dev VM) plus the worker's baseline
    RSS (a few MiB). That is the price of a killable
    boundary; it is why the isolated path is for
    node-local work, not for the per-transaction consensus
    path.
  - The timeout and memory errors are new, parent-side
    error kinds (`IsolatedError`), distinct from the
    module's own verdict: callers can tell "the module was
    killed" from "the evidence was wrong". The agent loop
    treats an isolated failure as "this module did not
    solve/verify", never as a state change.
- **Tests** (`cargo test -p sicash-core`, `cargo test -p
  sicash-modules`; `cargo fmt` clean on both files):
  - `sicash-core`: 179 passed, 0 failed (10 of them new
    isolated tests added by this change).
    `sicash-modules`: 20 passed, 0 failed (7 of them new
    isolated tests). Both suites were run 10 consecutive
    times after the memory fix below with zero failures.
  - Framing and encoding: frame round-trip, frame found
    after harness chatter, bad magic / truncated frame
    rejected, over-large payload refused; `TaskRecord`
    round-trip for all seven kinds; request/response
    round-trip for every `VerifyError` and `SolveOutcome`
    variant.
  - Determinism (the load-bearing property): isolated
    verify and solve return exactly the same results as
    the in-process registry for the same input — right and
    wrong evidence (`HashMismatch` both ways), a hash
    puzzle and a Fibonacci solve with identical evidence
    and identical budget spent — in `sicash-core`
    (builtins) and in `sicash-modules` (the sample
    benchmark module).
  - Adversarial, in both crates: an infinite-loop module
    is killed at its 400 ms manifest timeout and the node
    process survives (a well-behaved isolated call
    succeeds afterwards); an unbounded allocator is killed
    at baseline + 2 MiB slack + 8 MiB budget
    (`MemoryExceeded`) and the node survives; a panicking
    module reports `ModuleFailed` exactly as in-process.
  - State-access boundary (`sicash-modules`): a module
    that tries to reach node state through every channel
    it has reports finding nothing — `datadir-var=None`,
    `env-keys=["SICASH_MODULE_WORKER"]`, `cwd=/` — the
    encoded request contains neither a sentinel path nor
    the sentinel secret, and a sentinel "state" file the
    test creates is byte-identical afterwards.
  - Boundary failures: a parent/worker registry
    disagreement surfaces as `UnknownModule`; a truncated
    frame makes the worker exit nonzero with no response;
    a well-formed frame with a bad payload gets a
    `BadRequest` error frame; oversized evidence is
    rejected without spawning.
  - The worker in these tests is the re-executed *test
    binary* (the test harness's routing, via
    `--exact <worker test> --test-threads=1 --nocapture`
    and the `SICASH_MODULE_WORKER` marker): a real
    separate OS process, real stdio IPC, real kill. The
    production worker is the same code path entered from
    the node binary's dispatch (the hook above) — that
    entry itself is not yet tested end to end, which is
    why the verdict below is not "gate met".
  - **Flakiness found and fixed during the work.** The
    first version enforced the memory limit as baseline +
    declared budget with no slack, and repeat runs failed
    intermittently: a well-behaved verify was killed with
    `MemoryExceeded { rss_bytes: 4255744, limit_bytes:
    4046848 }` — the worker's own per-call page-ins
    (~0.3 MiB past the settled baseline) exceeded the
    sample modules' 64 KiB declared budget. The fix is the
    2 MiB slack above, with the stated consequence that
    RSS enforcement catches unbounded growth, not small
    overruns. After the fix, 10 consecutive runs of both
    suites were fully green.
- **Verdict on Q-19: the gate is NOT fully met.** The
  isolation *mechanism* is implemented and tested
  (process per call, parent-side timeout + memory kill,
  no state channel, determinism vs the in-process path).
  What remains before third-party modules can be
  accepted:
  1. The node-binary wiring (the 3-line `module-worker`
     dispatch above) plus an end-to-end run through the
     real `sicash-node` binary — the tests here exercise
     the mechanism through a test binary, not the
     production entry point.
  2. A code-loading / distribution story: how a third
     party's code reaches a node, and what review gates
     that, since the runner executes code but does not load
     it. (If that story is Wasm, this ADR's process
     boundary stays as the outer layer.)
  3. A filesystem sandbox (or an explicit acceptance that
     same-uid reads are out of scope), since the worker can
     read any file the node's uid can read if it guesses
     the path.
  Until those land, third-party modules stay NOT accepted
  (the Phase 9 position stands), and the isolated path is
  available for node-local solving and offline verification
  of registered non-builtin modules. This ADR must not be
  cited as "Q-19 resolved" until the three items above are
  closed.

## ADR-055 — Bridge light client: in-consensus finality verification (Q-20, Phase 10)

- **Status:** accepted (2026-11-28, implementer decision; Phase 10).
  Implemented and tested in `sicash-core` (`bridge.rs`, bridge
  fields of `state.rs`) and `sicash-bridge` (`pair.rs`,
  `chain.rs`); merged into `DECISIONS.md` at integration. Closes Q-20 as a mechanism. The bridge
  stays simulation/testnet-only (ADR-045): no real value moves
  until this design plus relayer incentives plus independent
  review (B6).
- **Context:** Phase 8 verified finality in the orchestrator
  only (ADR-041). The state machine verified inclusion, field
  binding, replay, and supply — but not finality. A node that
  bypassed the orchestrator and submitted a mint directly could
  mint from a source block that never finalized. Q-20 asked
  whether the orchestrator gate was enough, and if not, how the
  destination learns validator-set changes on the source chain
  (set updates need their own finality), how stale a set may be
  before a mint is refused, and what proof format the mint
  transaction carries. This ADR answers all three and moves
  finality verification into destination consensus.
- **Decision:**
  - **Light client in the core (`sicash-core::bridge`).**
    `TrackedValidatorSet` is a source chain's validator set as
    the destination knows it: validators in address order, each
    with address, Ed25519 public key, and power (= bonded
    stake), plus the source height it is current as of
    (`as_of_height`). `LightClient` verifies a `FinalityProof`
    against a tracked set: every precommit must be a real
    Ed25519 signature, by a member of the set, over a precommit
    vote for exactly this header (height, round, block hash),
    and the signers' power must exceed two-thirds of the set's
    total power (`total * 2 / 3 + 1`, the same formula as
    `sicash-consensus::quorum_threshold`). Duplicates never
    double-count: each voter contributes its power at most once.
    The vote signing payload is reconstructed in the core
    (domain `b"sicash-vote-v1"`, chain id, canonical vote
    encoding), because the core must never depend on consensus;
    the cross-crate test
    `light_client_agrees_with_consensus_verifier` pins the
    agreement — a proof signed by the consensus signer must
    verify here.
  - **Tracked sets live in destination state.** `BridgeLedger`
    gains `tracked_sets: BTreeMap<u64, TrackedValidatorSet>`,
    keyed by source chain id, appended last in the ledger
    encoding so the encoding only grows. The set is committed
    by the state root like the rest of the ledger: the same
    input gives the same state root. There are no golden hex
    roots in the repo to update — state-root tests compare
    roots relatively (equality / inequality), and all of them
    still pass; the encoding change is recorded here, not
    hidden. The first set for a pairing is a **genesis trust
    anchor**: written at chain setup (`BridgePair::new`),
    never proven by a transaction — there is no earlier set to
    prove it against. In a real launch the initial set would be
    part of the destination chain's genesis file.
  - **Proof format.** A mint/release transaction carries a
    `FinalityProof` (`BridgeOp::Mint` / `Release` gain a
    `finality` field): the round the precommits were cast in,
    plus the precommits themselves, each `{ voter, public_key,
    signature }`. The vote body (height, round, precommit type,
    block hash) is reconstructed from the header and the proof's
    round at verification time, so it is not carried twice. The
    orchestrator converts a finalized block's consensus
    precommits into this form (`finality_proof` in `pair.rs`);
    same signatures, only the representation changes.
  - **Verification runs IN THE STATE MACHINE.**
    `verify_bridge_certificate` gains a seventh check, after
    the existing six (kind, amount, header chain/height, tx
    hash, tx signature, field binding, inclusion): the tracked
    set for the message's source chain must exist, must not be
    stale for the header, and the finality proof must verify
    against it. A mint whose proof fails — or whose source block
    never finalized — is rejected by the state machine even
    when submitted directly, bypassing the orchestrator. The
    orchestrator (`BridgePair::verify_certificate`) runs the
    **same** verification, against the **same** tracked set in
    destination state, before submitting; the consensus
    `verify_finality_proof` call it used to make is gone from
    the submission path (it remains only in tests, as the
    cross-check). Neither layer trusts the other.
  - **Set-update path.** `BridgeOp::SetUpdate` (tag `0x04`)
    replaces the tracked set for a source chain:
    `{ src_chain_id, new_set, header, finality }`. `header` is
    a finalized source block whose state root commits the new
    set; `finality` is that header's precommit proof, verified
    in-state against the set currently tracked. Checks, in
    order: a set is already tracked for this chain (the first
    set is genesis-only); header, new set, and op name the same
    chain; `new_set.as_of_height == header.height`; the update
    advances the tracked set (strictly newer height — a
    replayed or older update is rejected); the new set is
    well-formed (non-empty, strict address order, no zero
    power, every key derives to its address); the header
    finalized under the OLD set. No staleness check on the
    update itself — a stale set is exactly what an update
    refreshes. The update is permissionless: anyone may submit
    it; the proof is what authorizes it, not the sender. The
    same transaction also serves as a **refresh**: when the
    source set has not changed, the same validators with a
    newer `as_of_height`, attested by the latest finalized
    header, is a valid update. `SimChain::rotate_validators`
    models a source rotation (unbond all, bond the new set,
    finalize the rotation block with the OLD set — set changes
    take effect at the next height boundary); `BridgePair`
    exposes `update_dest_tracked_set` /
    `update_source_tracked_set`, `refresh_*_tracked_set`, and
    `rotate_*_validators` (rotation + update delivery together).
  - **Staleness bound: 100 source heights.**
    `BRIDGE_SET_MAX_AGE_HEIGHTS = 100`. A mint/release from a
    source header more than 100 heights newer than the tracked
    set's `as_of_height` — or older than the set, which is the
    same failure (a set from the future cannot have finalized
    that header) — is refused as `BridgeStaleValidatorSet`,
    even with a valid proof: fail-closed. Heights, not epochs:
    heights are the unit the light client already tracks
    (`as_of_height`, `src_height`), the destination's epoch
    says nothing about source-chain progress, and the source
    chain's epoch is not in the header — a height bound is
    directly checkable in-state with no clock. The value is a
    testnet policy constant, not a mainnet value: honest
    relaying lands a mint a few heights after the lock, so 100
    is two orders of magnitude above normal relay delay and
    still far below any horizon on which a rotated-out set
    could be mistaken for the live one. Before any production
    bridge it must be re-derived from the source chain's
    validator rotation cadence and unbonding period.
  - **Errors.** New `StateError` variants:
    `BridgeFinalityProofInvalid(&'static str)` (bad signature,
    unknown voter, no quorum, empty proof),
    `BridgeNoTrackedValidatorSet { chain_id }` (pairing never
    bootstrapped), `BridgeStaleValidatorSet { chain_id,
    as_of_height, header_height, max_age }`,
    `BridgeSetUpdateInvalid(&'static str)`. New `BridgeError`
    variants: `LightClient(LightClientError)`,
    `NoTrackedValidatorSet`, `StaleValidatorSet`; the old
    `BridgeError::Finality(FinalityProofError)` is removed (the
    orchestrator no longer calls the consensus verifier on the
    submission path).
- **Honest limits (what this does NOT close):**
  - The light client cannot check that the claimed new set is
    the set the attesting header's state root commits — the
    destination holds no source state. A set update is attested
    by a precommit quorum of the previously tracked set over a
    header whose state root commits the new set; the trust is
    in that quorum, the same trust a Tendermint light client
    places in the set it already trusts to attest the next set.
    A `next_validators_hash` header field would close the gap;
    it needs a header-format change outside this task's scope
    and is recorded here as follow-up work, not built here.
  - The staleness bound limits forward trust: a set attested at
    height H can only verify headers up to H+100. It does not
    by itself protect a destination that stops updating its set:
    a long-rotated-out set could still attest fake history
    *within* its 100-height window (a fabricated lock at an old
    height, with a quorum of the compromised old keys). The
    defense in practice is update liveness — relayers must keep
    delivering set updates as the source chain progresses, so
    the tracked set moves on before old keys become worthless
    — and that liveness is a relayer-incentive problem (B6),
    not a verification problem. The bound forces the issue
    (mints stop unless the set is refreshed); it does not solve
    a destination that never refreshes.
  - Equivocation is not tracked by the light client: a
    precommit quorum is counted as-is, without excluding
    double-signers (cf. ADR-013, which applies inside the
    engine's own tallies). A set update attested by a quorum
    that includes a known equivocator is accepted. Excluding
    equivocating power from light-client verification is
    follow-up work.
  - The bridge stays simulation-only (ADR-045). Nothing here
    authorizes real value, a real chain, or a production
    relayer.
- **Alternatives considered:**
  - *Keep finality in the orchestrator only (ADR-041 status
    quo):* rejected — it leaves the exact hole Q-20 names: a
    direct submission bypasses the gate. The orchestrator is
    trusted in-process code for the simulation; a production
    bridge cannot rest its safety on the relayer behaving.
  - *Verify finality against the destination's OWN validator
    set:* rejected — the source chain's validators are a
    different set; the destination's own set says nothing about
    a source block.
  - *Staleness in epochs (destination or source):* rejected —
    the destination's epoch does not measure source-chain
    progress, and the source epoch is not in the header. Heights
    are the only in-state measure available; see the decision.
  - *Staleness as "header older than last-seen source height":*
    rejected for this phase — it would refuse legitimate late
    delivery of old locks and needs a `last_seen_source_height`
    the ledger does not track. The forward bound (header vs.
    set attestation) is checkable from the transaction plus
    state alone.
  - *Trust the relayer's attestation of the new set (no proof
    on the update):* rejected — the update is exactly where a
    malicious relayer would install a set it controls. The
    proof is verified, not asserted.
  - *Store the new set's hash in the header instead of carrying
    the set in the transaction:* rejected for now — it needs a
    header-format change (see honest limits); carrying the set
    in the transaction, attested by the old set's quorum, is the
    minimal complete mechanism.
- **Consequences / verification:**
  - The state machine is now the finality authority for
    mint/release: the key test submits a mint directly to
    `State::apply_signed_transaction` (no `BridgePair::mint`,
    no orchestrator) for an unfinalized block and asserts
    rejection (`bridge_mint_rejects_unfinalized_block_in_state`,
    and the pair-level
    `mint_from_unfinalized_block_rejected_by_state_machine_directly`).
    A finalized mint is accepted end-to-end through
    `BridgePair` and directly (`bridge_mint_end_to_end`,
    `lock_mint_end_to_end`).
  - Stale set → mint refused, refresh → mint works
    (`bridge_mint_rejects_stale_validator_set_in_state`,
    `stale_validator_set_refuses_mint_until_refreshed`).
  - Set update accepted only with a valid finality proof; a
    forged proof (wrong header, or below quorum) is rejected
    and leaves the tracked set untouched
    (`bridge_set_update_rejects_bad_updates`,
    `set_update_with_forged_proof_is_rejected`); a non-advancing
    update and an update for an untracked chain are rejected.
  - Forged finality proof on a mint is rejected
    (`bridge_mint_rejects_forged_finality_proof_in_state`);
    duplicate precommits do not double-count power and unknown
    voters are rejected (light-client unit tests in
    `sicash-core::bridge`).
  - Full validator rotation end-to-end
    (`validator_rotation_end_to_end`,
    `bridge_set_update_advances_tracked_set_and_rotates`): after
    rotation without an update, mints from new-set blocks fail
    (`UnknownVoter`); after the proven update, the same
    certificate mints; the old set's proofs no longer verify.
  - Agreement between the two verifiers is pinned:
    `light_client_agrees_with_consensus_verifier` verifies the
    same proof through the consensus verifier and the core light
    client, and checks the quorum formulas agree on every
    total.
  - Test counts: `sicash-core` 156 → 179 (13 new in this
    change: 7 light-client unit tests in `bridge.rs`, 6
    state-machine tests in `state.rs`; the remaining +10 in the
    tree are concurrent work by other agents in `modules.rs` /
    `types.rs`, not this change), `sicash-bridge` 14 → 19 (5
    new). `cargo fmt` clean on the changed files.
    `cargo check --workspace --all-targets` passes.
  - **Open:** `next_validators_hash` header field (closes the
    set-attestation gap); equivocator exclusion in light-client
    tallies; re-deriving the 100-height bound from real source
    rotation cadence / unbonding period; update liveness under
    B6 (relayer incentives); independent review before any real
    value (ADR-045 still stands).

## ADR-056 — B3: immutable core and emergency recovery (Phase 10)

- **Status:** accepted (2026-11-28, implementer decision;
  Phase 10 decision on OPEN_QUESTIONS.md B3).
- **Context:** "Immutable core" and "emergency recovery" pull in
  opposite directions. The wrong answer either freezes a fatal
  bug in place or hands someone a unilateral upgrade key — which
  would violate the no-owner decision (Boss §1.1: the creator is
  recognised but holds no mint/freeze/admin/upgrade power).
  Phase 2 fixed part of the parameter set; the recovery-procedure
  half of B3 was left open for Phase 10. This ADR decides both
  halves: what is immutable, how a client distinguishes
  canonical protocol versions, and how recovery works without
  any privileged key.
- **Decision — what is immutable:**
  - The parameter set fixed in Phase 2: slash rate 10%
    (ADR-012), MTP window 11 blocks (ADR-010), future-drift
    policy 120 s (ADR-010), unbonding delay 2 epochs (ADR-009,
    placeholder), quorum `floor(2T/3)+1`. These are adjustable
    during TESTING (Boss's rule: the plan is a sketch) but
    frozen at mainnet launch.
  - The canonical encodings: address derivation (ADR-006),
    Merkle tree (ADR-007), block / transaction / wire
    encodings (PROTOCOL_SPEC.md §2, §8).
  - The no-owner rule itself: no mint, no freeze, no admin,
    no upgrade key, no privileged roles, no founder
    allocation. Any recovery that needs one of those is not
    a recovery — it is a different chain.
  - A chain is identified by its genesis (chain id + genesis
    hash). There is no in-place re-genesis.
- **Decision — version identification (implemented):**
  - `PROTOCOL_VERSION: u32 = 1` (`sicash-core`). One number
    for the whole protocol: consensus rules, encodings, and
    wire format. A breaking change bumps it; a compatible
    change does not.
  - Block header carries `protocol_version: u32` as the FIRST
    field of the canonical encoding (152 → 156 bytes,
    PROTOCOL_SPEC.md §2). A node rejects a block whose
    `protocol_version != PROTOCOL_VERSION`, in block
    validation next to the chain-id check, and in sync
    (a peer serving a foreign-version block is ignored).
    Old decoders reject the new header (trailing bytes) —
    a clean wire break, recorded here, not hidden.
  - Hello carries `protocol_version: u32`, covered by the
    Hello signature (Q-17 handshake work, ADR-049): a node
    rejects a Hello with a different version, so it never
    peers with a node running different rules.
  - Chain id distinguishes chains; protocol version
    distinguishes rule sets on the same chain. A client
    tells which canonical version produced a block by
    reading the first four bytes of its header.
  - Version rule for now is exact equality. A future
    version 2 must decide its own compatibility rule (for
    example, a node accepts blocks from version N and N-1
    during a migration window) — that decision belongs to
    the version-2 ADR, not this one. No compatibility
    mechanism is claimed here.
- **Decision — recovery procedures (documented, no code
  mechanism):**
  - *Critical consensus bug.* The chain halts (safety is
    preserved: no conflicting finalized blocks) or honest
    nodes reject the invalid blocks. Recovery is a
    community-coordinated fork: operators agree out-of-band
    on a fixed binary (a new protocol version), restart
    from an agreed height and state, and re-launch. There
    is no on-chain upgrade mechanism, no upgrade key, no
    auto-update, and no checkpointing authority to invoke —
    deliberately, because any of those would be the
    unilateral upgrade key B3 forbids.
  - *Compromised cryptographic assumption* (SHA-256 or
    Ed25519 breaks; SECURITY_MODEL.md assumption 1).
    Recovery is a fork with a new signature/hash scheme and
    a new address derivation, with the migration plan in
    the fork's genesis (existing balances carried over
    under the new scheme, with a claim path for key
    holders). This is a fork, not an in-place upgrade:
    the old chain cannot be patched into the new scheme
    by any key holder, because no such key exists.
  - *No governance vote for upgrades.* An on-chain vote
    that could change the rules would be a privileged path
    (who counts the votes, who enacts the result). Rule
    changes happen by fork and by operators choosing which
    binary to run — the same mechanism as the recovery
    above, and the only one consistent with no-owner.
- **Alternatives considered:**
  - *An on-chain upgrade key held by a multisig or a
    foundation:* rejected — it is exactly the unilateral
    upgrade power the no-owner decision forbids, however
    many signers hold it.
  - *No version field (rely on chain id alone):* rejected
    — a chain id identifies a chain, not a rule set. Two
    rule sets on the same chain id would be
    indistinguishable to a client, and a fork would be
    silent. The version field makes the fork explicit.
  - *Semantic versioning with a compatibility window:*
    deferred to the version-2 ADR. Version 1 has no
    predecessor to be compatible with, so the rule is
    exact equality.
- **Consequences / verification:** `BlockHeader` gains one
  field and the canonical encoding grows to 156 bytes;
  `PROTOCOL_SPEC.md` §2 is updated in the same change
  (SECURITY_MODEL.md checklist). Tests: header roundtrip
  with the version field; a block with a wrong version is
  rejected by validation; a Hello with a wrong version is
  rejected (ADR-049 test); the local testnet (Phases A–D)
  passes with version-1 blocks. The live bootstrap runs
  the pre-Phase-10 binary (plain-TCP, version-less
  headers) and is NOT upgraded in this phase — the new
  binary speaks a different wire version by design, and
  any future deploy is a fresh launch, not an in-place
  upgrade of the running node.

## ADR-057 — TLS transport locking discipline: no mutex across a blocking socket read (Phase 10 integration)

- **Context:** the most significant finding of Phase 10 was not
  in any subagent's scope — it appeared only when real nodes ran
  together with the mutual-TLS transport (ADR-049). Symptom: two
  real nodes connected, exchanged Hellos, then both main loops
  blocked forever at height 0 (CPU ~0, main thread in
  `futex_do_wait`). Single-node finalization worked, and the
  networking unit test (`tls_two_nodes_exchange_hellos_and_gossip`)
  passed, so the defect was invisible to the unit suite. The
  3-node bond e2e test timed out at 90 s.
- **Root cause (verified by reading rustls 0.23.46):** two
  flaws. (1) Starvation: the reader thread held the shared
  TLS-connection mutex across its blocking `read_tls` (up to
  the 100 ms socket timeout) and reacquired it immediately in
  a hot loop; `std::sync::Mutex` is not fair, so the main-loop
  sender waiting on the same mutex never won the race — a
  permanent starvation, not a slowdown. (2) Lock-order
  inversion: `TcpNetwork::send` held the connection-map lock
  across the send (map → connection), while the reader's
  error path took the map lock while holding the connection
  mutex (connection → map).
- **Decision (locking discipline for the TLS transport):**
  (a) the reader reads raw bytes from the socket with NO lock
  held and takes the connection mutex only to feed those bytes
  into the TLS session (via Cursor), process packets, and drain
  plaintext — all in-memory work that takes microseconds;
  bytes read but not yet fed are kept as leftovers and fed
  first on the next iteration. (b) `TcpNetwork::send` clones
  the peer handle under the map lock, releases the map lock,
  then sends. (c) The map lock is never taken while holding a
  connection mutex. `pump_tls` is unchanged — it is used only
  for handshake paths with a local (unshared) connection.
- **Consequences / verification:** the two-node repro reached
  height 22 in 12 s with identical state roots and 121
  main-loop ticks per node (no stall); the 3-node bond e2e
  test passes in ~12 s (was a 90 s timeout); the 4-node local
  testnet passes all phases; the networking unit suite is
  20/20. The rule is stated in the `read_loop` doc comment in
  `crates/sicash-networking/src/lib.rs` so the next person
  who touches the reader sees it. Recorded in
  `SECURITY_REVIEW.md` §8. This ADR amends the ADR-049
  implementation; the ADR-049 decision (mutual TLS) is
  unchanged.

## ADR-058 — Fresh public-testnet launch for the Phase 10 binary; the 2026-11-28 chain cannot be upgraded in place (Phase 11)

- **Status:** decided (2026-11-28, Phase 11) — the
  incompatibility and the fresh-chain requirement are
  decided; the launch itself is a Boss decision (see below).
- **Context:** the live public testnet launched 2026-11-28
  (bootstrap `147.5.119.52:9333`, chain id
  `6001401926297059330`) runs the pre-Phase-10 binary:
  plain TCP, version-less headers. Phase 10 changed the
  wire protocol by design: mutual TLS on every byte
  (ADR-049, certificate key bound to the Hello key) and
  `PROTOCOL_VERSION = 1` (B3, ADR-056), with any other
  version rejected at the handshake
  (`crates/sicash-networking/src/lib.rs`,
  `check_protocol_version`). A Phase 10 node cannot peer
  with the live bootstrap, and swapping the bootstrap's
  binary would fork it off its own chain (old peers and
  old version-less headers are rejected, not translated).
  Phase 11 verified this in code and in the local
  independent-sync test
  (`scripts/phase11-independent-sync.sh`); sync against
  the live bootstrap was not attempted, blocked by design.
- **Decision:**
  - The 28/11 chain is a dead end for the current code.
    A public testnet on the Phase 10 binary requires a
    fresh chain: new genesis, new bootstrap, new chain id.
  - The new chain id MUST differ from
    `6001401926297059330`: signatures are chain-bound only
    by chain id, so reusing the id with a different genesis
    would allow cross-chain replay of old-chain
    transactions on the new chain. Recommended (Boss
    decides the final value): suffix `0x03` →
    `6001401926297059331`, as a new protocol constant with
    a pinning test, mirroring ADR-047.
  - The 28/11 chain is abandoned, not migrated: no state
    migration, no token or validator carry-over. Its
    genesis file and bootstrap address stay in the repo as
    history.
  - Recommendation (Boss decides): stop the old bootstrap
    when the new one launches, so two chains never share
    the name "SICASH public testnet".
- **Consequences:** the fresh launch follows
  `docs/phase11/a/fresh-launch-plan.md` (proposal) and the
  existing launch docs (`DEPLOYMENT_CHECKLIST.md` §2,
  `JOIN.md`, `MONITORING.md`); the local proofs for the
  procedure are `scripts/phase11-genesis-check.sh` and
  `scripts/phase11-independent-sync.sh`. No mainnet values
  are set by this decision; B1 still gates mainnet. Boss
  decisions needed before any launch step: approve the
  launch, the chain id, the host, and the old chain's fate.

## ADR-059 — Reproducible builds for sicash-node (Phase 11)

- **Status:** decided and verified (2026-11-28, Phase 11).
- **Context:** until Phase 11 there was no documented way
  to check that a deployed `sicash-node` binary matches
  the source it claims to come from. An operator (or a
  third party verifying a testnet binary) had only the
  builder's word. The debug profile is the artifact
  actually deployed to the testnet.
- **Decision:** `scripts/reproducible-build.sh` is the
  canonical reproducibility check: two clean builds of
  `cargo --locked build -p sicash-node` from the same
  checkout, each in a fresh dedicated target dir
  (`CARGO_TARGET_DIR`, default `/tmp/sicash-repro-target`),
  with the resulting sha256 hashes compared. Exit 0 iff
  byte-identical. The script records the full build
  identity in a manifest (commit, tree state, `Cargo.lock`
  sha256, rustc/cargo versions, `SOURCE_DATE_EPOCH` from
  the commit time, both hashes). The script never touches
  the repo's shared `target/` and refuses an unsafe
  `CARGO_TARGET_DIR`; it aborts if `RUSTFLAGS` is set.
- **Verified (2026-11-28, commit 2741298, rustc/cargo
  1.100.0):** two clean debug builds are byte-identical:
  sha256
  `b7e5e62cc62b5dbd8b586707fb9e280c4def4a11cb87c0b9e24360a5303007f2`
  (9,866,968 bytes each). Full manifest:
  `docs/phase11/d/repro-build-manifest.txt`.
- **Consequences / known limits (stated, not hidden):**
  same-path rebuilds only — rustc embeds the crate root
  path in panic locations, so a different checkout path
  changes bytes. A future step (needs a decision) is
  `--remap-path-prefix` with a canonical prefix, which
  would make cross-path builds comparable. Release profile
  not checked; only the debug profile is claimed. A
  different toolchain version or `Cargo.lock` is a
  different input and is expected to change the hash.

## ADR-060 — Cumulative slashed total in State, so supply reconciliation closes after a slash (Phase 11)

- **Status:** decided (2026-11-28, Phase 11) — NOT YET
  IMPLEMENTED. The implementation lands with the next
  genesis / protocol version; see the consequences below.
- **Context:** `slash_validator` and `slash_unbonding`
  destroy stake and credit it to no account and no burn
  ledger (ADR-012/ADR-023). The state keeps no cumulative
  total of what slashes destroyed. Phase 11 item 12 proved
  the consequence with a passing test
  (`slash_breaks_state_only_reconciliation_by_exactly_the_slashed_amount`
  in `crates/sicash-node/tests/supply_reconcile.rs`): after
  slashes of 10,000 bonded + 5,000 unbonding, state-only
  reconciliation is short by exactly 15,000, and no state
  field can close it. The only way to close it today is to
  replay slash receipts from `chain.log`, which is an
  operator procedure, not a state property. The supply
  equation is otherwise complete (genesis = balances +
  bonded + unbonding + burns + bridge locked), so the slash
  term is the single hole.
- **Decision:** add a cumulative `slashed_total: Amount`
  to `State` (alongside `burns`), incremented by exactly
  the slashed amount in both `slash_validator` and
  `slash_unbonding`, and committed to by the state root
  like the burn ledgers. The supply equation gains one
  term: `genesis_total = balances + bonded + unbonding +
  burns + bridge_locked + slashed_total`. The reconciler
  (test + `scripts/supply-reconcile.sh`) then takes
  `--slashed` from state instead of from the operator.
- **Consequences:**
  - This is a state-encoding / state-root change: the new
    field must be added to the canonical state encoding,
    and existing chains (including the public testnet)
    cannot adopt it in place — it lands with the next
    genesis / protocol version, like any state-shape
    change. It must NOT be back-filled by guessing.
  - The field starts at zero at genesis; a slash of zero
    is already rejected, so the increment is always
    positive.
  - `slash_unbonding` on already-returned stake stays
    impossible (ADR-023): the ledger counts destroyed
    stake only, never spendable balances.
  - Test: extend `supply_reconcile.rs` so the slash
    scenario reconciles balanced with `slashed_total ==
    15,000`, and the old shortfall test becomes the
    regression test for the field's absence.
- **Alternatives considered:**
  - *Leave the gap; reconcile slashes from `chain.log`
    receipts (operator procedure):* rejected as the
    permanent answer — receipts are per-event and the log
    is local node storage, not consensus state; two nodes
    with different log retention would reconcile
    differently. Kept as the interim procedure until this
    lands.
  - *Route slashes through the burn ledgers (e.g. a fourth
    `BurnCategory::Slash`):* rejected — a slash is not a
    burn (different rules, different authorization,
    different meaning); merging them would corrupt the burn
    ledgers' semantics (ADR-023 keeps them separate by
    construction).
  - *Do nothing; slashes are rare:* rejected — rarity is
    not a reason to leave the supply equation uncloseable;
    the first real slash on a live chain would produce an
    unexplained remainder with no in-state answer.
- **Out of scope for this decision:** the RPC observability
  gap (no `list_accounts`, no burns/slash endpoint — the
  script can only sum addresses it is told about) is a
  separate follow-up; it does not change the state and
  should not be bundled into this state change.

## ADR-061 — B1 PoW algorithm: RandomX (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). The algorithm is
  chosen; the remaining B1 sub-questions (block target,
  transition trigger, initial validator activation rules)
  are still open — see OPEN_QUESTIONS.md B1.
- **Context:** B1 (genesis and PoS bootstrap) needs a PoW
  algorithm for the bootstrap phase. Phase 11 prepared three
  candidates (`docs/phase11/b/proposal-b1.md`): SHA-256d
  (proven 17 years, mechanical port, but ASIC-dominated —
  agent laptop/VM expected reward ≈ 0, plus a 23–37%
  profit-switching tax); RandomX (proven, CPU-friendly, but
  levels the wrong gap: ~52× weak-vs-strong CPU); ChainLat
  (best agent fit at a modelled ~3.9× weak-vs-strong, but
  the ratio is a VM-calibrated model prediction, not a
  real-hardware measurement, and the GPU figure is a
  bandwidth bound, with ~301 KB proofs). Boss first chose
  "ChainLat, measure for real, then decide" (2026-11-29
  05:41), then, after the measurement, chose RandomX
  (2026-11-29 07:27).
- **The measurement (2026-11-29):** the ChainLat prototype
  was rebuilt from source and re-run on the VM (AMD EPYC
  9D25, ~1.5 shared CPU). Results, full report at
  `research_notes/pow-latency-20261120/measurement-20261129.md`:
  the mechanism was confirmed a second time on real code
  (memory path ~4.9× the compute path, was 5.3× on
  2026-11-20; attempt dominated by memory latency);
  absolute single-thread hashrate reproduced (56,664
  att/s at 256 MB dataset vs 53,423 on 2026-11-20, +6%,
  inside host noise); compliance test PASS (block at nonce
  30,890 exactly as specified, 3-layer verify PASS, all 3
  tamper cases FAIL correctly). What could NOT be measured:
  the 3.9× weak-vs-strong ratio — only one CPU class is
  available here (the VM's EPYC); measuring it needs a
  Celeron-class and a Ryzen-class machine, neither is
  available, and the zero-spend rule forbids renting; and
  the GPU figure — no GPU exists anywhere in the setup
  (VM has none, Boss's laptop has no discrete GPU). So the
  measurement confirmed the mechanism and the absolute
  numbers, but the headline ratio stayed a model
  prediction.
- **Decision:** **RandomX is the PoW algorithm for the
  SICASH bootstrap phase.**
- **Rationale:** proven in production (Monero since 2019);
  CPU-friendly by design; an ASIC exists (Antminer X5,
  since 9/2023, RISC-V — in effect a small CPU — only
  ~2–3× a good Ryzen, so the ASIC advantage is small, not
  dominant as with SHA-256d); GPU is held down (~1,000–
  4,000 H/s on RandomX). The trade-off Boss accepts: the
  weak-vs-strong CPU gap is ~52× (worse than ChainLat's
  modelled 3.9×), so weak agents earn less than they would
  on ChainLat — but the algorithm is proven, not a model
  prediction. ChainLat is parked as research (spec,
  prototype, and both measurement reports remain in
  `research_notes/pow-latency-20261120/`); it may be
  revisited if real weak/strong hardware ever becomes
  available for measurement, but it is NOT the mainnet
  choice now.
- **Consequences:**
  - The flagged ambiguity in B1 is resolved: "ported from
    Bitcoin" now means the Bitcoin codebase/framework with
    the PoW hash function swapped to RandomX — NOT
    SHA-256d.
  - DAA v1.0 (`research_notes/daa-spec-20261119/
    spec-daa-hoan-chinh.md`) stands unchanged: it is
    algorithm-agnostic (block timing, not the hash
    function). The block target (600 s vs 60 s) is still
    open and decides which DAA configuration applies.
  - RandomX implementation is NEW work, not yet in the
    codebase: it needs a RandomX implementation (port of
    the reference or a Rust implementation), integration
    into the mining and verification path, and its own
    dataset/seed-epoch design. The ChainLat dataset and
    Merkle-proof design do NOT carry over (RandomX has its
    own verification: the RandomX VM plus its dataset).
  - B1 still gates mainnet until the remaining
    sub-questions are decided: block target, transition
    trigger, initial validator activation rules.
- **Alternatives considered:**
  - *ChainLat:* best agent fit on paper (~3.9×), mechanism
    confirmed twice on real code, but the headline ratio
    is a model prediction that could not be measured with
    available hardware; GPU figure is a bandwidth bound;
    ~301 KB proofs. Rejected for mainnet now; kept as
    research.
  - *SHA-256d:* proven 17 years, mechanical port, DAA
    applies directly, but ASIC-dominated (agent expected
    reward ≈ 0) plus the 23–37% profit-switching tax.
    Rejected — fails the agent-native constraint.

## ADR-062 — B1 block target: 60 s, with F=600 s + ASERT-20m (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). This fixes the
  block target for the PoW bootstrap phase and the DAA
  configuration that goes with it. The transition trigger
  and the initial validator activation rules are still open
  — see OPEN_QUESTIONS.md B1.
- **Context:** ADR-061 chose RandomX as the PoW algorithm.
  The block target T was still open (600 s vs 60 s). The
  choice matters because the DAA configuration depends on
  T: the DAA spec v1.0 (`research_notes/daa-spec-20261119/
  spec-daa-hoan-chinh.md`, simulated over 8 sims of 12,000
  blocks each) recommends LWMA-MTP for T=600 s and
  F=600 s + ASERT-20m for T=60 s, with hard rules
  (ASERT halflife ≥ 2×F; never LWMA-MTP at T=60 s +
  F=7200 s).
- **Decision:** **block target T = 60 s** for the PoW
  bootstrap phase. DAA: **F=600 s + ASERT-20m** (ASERT
  with a 20-minute halflife, i.e. halflife = 2×F, satisfying
  the hard rule), fallback **F=600 s + LWMA-MTP**.
  Genesis difficulty D = 1, ASERT absolute anchor at
  genesis (per DAA spec v1.0).
- **Rationale:** 60 s blocks give faster feedback during
  the bootstrap (more blocks, more miners rewarded, faster
  distribution) and faster confirmation for users. The
  cost is a more complex DAA than the 600 s case, but the
  T=60 s configuration is already simulated and specified
  (recovery 143/116 blocks in the DAA sims; F=600 s is free
  at T=60 s — 0% of blocks excluded at σ=60 s).
- **Consequences:**
  - The PoW phase produces 1,440 blocks/day (vs 144 at
    600 s). Chain growth, storage, and sync load are 10×
    the 600 s case; the node must handle that rate (the
    current local testnet already finalizes ~3 blocks/s,
    so 1 block/60 s is far inside capacity).
  - The DAA hard rules from the spec are binding: halflife
    ≥ 2×F (20 min ≥ 1,200 s, satisfied by construction);
    never LWMA-MTP at T=60 s + F=7200 s (the future limit
    stays at F=600 s).
  - The 60 s target applies to the PoW bootstrap phase.
    The PoS phase's block time is a separate decision (the
    BFT consensus already produces blocks on demand in the
    current implementation; the PoS block cadence is set
    when the transition is specified).
  - The RandomX dataset/epoch design (ADR-061 follow-up)
    must be consistent with a 60 s block time (epoch length
    in blocks, dataset regeneration cost per epoch).
- **Alternatives considered:**
  - *600 s (Bitcoin-like):* simplest DAA (LWMA-MTP, the
    most-tested configuration in the spec), slower chain
    growth, but 10-minute blocks during a bootstrap with
    few miners mean slow feedback and slow distribution.
    Rejected — Boss chose faster blocks.

## ADR-063 — B1 transition trigger: hybrid — stake threshold OR height, whichever first (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). The trigger
  mechanism is fixed. The two parameters (the stake
  threshold S and the height H) are NOT yet set — see
  below. The initial validator activation rules are still
  open — see OPEN_QUESTIONS.md B1.
- **Context:** ADR-061 chose RandomX; ADR-062 fixed the
  block target at 60 s. The PoW→PoS transition trigger was
  still open: fixed height, stake threshold, fixed time,
  or a hybrid. The trigger must guarantee the transition
  happens (no permanent PoW) while allowing an early
  transition if enough stake is ready.
- **Decision:** **hybrid — the transition triggers on the
  EARLIER of (a) total bonded stake reaching threshold S,
  or (b) block height H.** The height is the fallback: if
  S is never reached, the transition still happens at H.
- **Parameters (still open):**
  - S (stake threshold): depends on B5 — the minimum
    bond, the validator economics, and the emission
    schedule. Set when B5 is decided.
  - H (height cap): depends on the desired PoW phase
    duration. At 60 s/block, H blocks = H minutes
    (e.g. H = 43,200 is 30 days; H = 86,400 is 60 days).
    Set together with S.
- **Consequences:**
  - The transition is guaranteed: the height cap fires
    even if the stake threshold is never reached.
  - The threshold is measured in BONDED stake, not mined
    coins — so the bonding mechanism must work during the
    PoW phase (the CLI `bond` from Phase 10 exists;
    miners bond their mined coins to count toward S).
  - The trigger is evaluated on-chain (bonded-stake total
    + block height), so all nodes agree on the trigger
    block. No wall-clock time is involved.
  - The "too few bonds at the transition" case is NOT
    solved by this decision — it belongs to the activation
    rules (still open): if at height H there are too few
    bonded validators, the activation rules decide what
    happens (delay, start with fewer, extend PoW).
- **Alternatives considered:**
  - *Fixed height only:* simple and predictable, but PoS
    could start with too little bonded stake.
    Rejected — no stake guarantee.
  - *Stake threshold only:* guarantees enough validators,
    but stalls forever if the threshold is never reached.
    Rejected — no guaranteed transition.
  - *Fixed time:* arbitrary, and wall-clock time is not a
    consensus-safe trigger. Rejected.

## ADR-064 — B1 activation: miners auto-become validators (rewards auto-bond) (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). This closes the
  last B1 sub-question. All four B1 sub-questions are now
  decided at the mechanism level; only parameters remain
  (S, H, minimum bond, initial-set cap — B5 territory).
  See OPEN_QUESTIONS.md B1.
- **Context:** ADR-061 chose RandomX; ADR-062 fixed the
  block target at 60 s; ADR-063 fixed the hybrid transition
  trigger (stake threshold S OR height H). The activation
  rules were the last open sub-question: must a miner bond
  explicitly to become a validator, or does mining make
  them one automatically?
- **Decision:** **automatic — a miner's block rewards are
  credited as BONDED stake (not as a spendable balance),
  and the miner becomes an active validator once their
  auto-bonded stake reaches the minimum bond.** No
  explicit bond transaction is required to become a
  validator.
- **Rationale:** simplest for miners — mining alone is
  enough to join the validator set. This matches the
  fair-launch intent (§1.1): early miners are the first
  validators, with no extra step and no founder set.
- **Consequences:**
  - The minimum bond (a B5 parameter) gates activation:
    a miner with less than the minimum in auto-bonded
    stake is not yet an active validator; their rewards
    keep accumulating (auto-bonded) until they reach it.
    This prevents dust amounts from validating.
  - The stake threshold S in the hybrid trigger (ADR-063)
    counts this auto-bonded stake. Consequence, stated
    plainly: S is driven by cumulative mining progress
    (total rewards mined), so it correlates with block
    count and time — it no longer measures a deliberate
    bonding commitment. The height H remains the hard
    fallback that guarantees the transition. Boss accepted
    this trade-off when choosing automatic activation.
  - The existing explicit `bond` (Phase 10, TxBody::Bond)
    stays available: anyone (miner or not) can bond
    explicitly, and explicit bonds also count toward S.
    Auto-bonding is the default path for miners, not the
    only path.
  - This is a reward-accounting change: the PoW reward
    must credit bonded stake, not a spendable balance.
    The reward rule, the minimum bond, and the initial-set
    cap are B5 parameters — they are NOT set here.
- **Follow-ups (not decided here):**
  - Opt-out / unbonding: can a miner unbond auto-bonded
    rewards to spend them (and with what delay)? The
    unbonding mechanism exists in the current
    implementation; whether auto-bonded stake can be
    unbonded, and on what terms, is open.
  - Bonded vs active: a miner who auto-bonds but does not
    run a validator node holds bonded stake without
    participating in consensus. The rules for liveness,
    inactivity, and whether bonded-but-inactive stake
    counts toward quorum are open.
  - Minimum bond amount and initial-set cap: B5
    parameters, set with the emission schedule.
- **Alternatives considered:**
  - *Explicit bond only:* miners must bond by hand; only
    explicitly bonded stake counts toward S. Clearer
    commitment signal, but an extra step for every miner.
    Rejected — Boss chose automatic.

## ADR-065 — B2: model first, decide later (Boss decision, 2026-11-29)

- **Status:** decided (procedural, 2026-11-29, Boss). The
  B2 mainnet rule is NOT approved. The decision is to model
  the unmodelled alternatives in the simulator before
  choosing. B2 still gates mainnet.
- **Context:** B2 (first miner and mining burn) has three
  alternatives (`docs/phase11/b/proposal-b2.md`). Only the
  bootstrap epoch is modelled (shape verified in
  `sicash-economics`, Phase 5, ADR-031), and it carries a
  known gap: simulated rewards never become spendable
  balance, and settlement is at epoch e+3 under sim values
  — a 1-epoch bootstrap strands the first miner for epochs
  1–3 with no way to pay burn. The other two alternatives
  (alternative burn funding; protocol-defined initial
  mining transition / collapse into B1) are unmodelled.
  Boss chose "model first, decide later" (2026-11-29
  09:32), following the proposal's recommendation #2.
- **Decision:** model the unmodelled alternatives in
  `sicash-economics` before approving a B2 mainnet rule.
  The modelling covers:
  - (a) Bootstrap epoch with a settlement-aware length:
    the burn-suspension window must cover first-points →
    settlement → spendable balance (≥ 3 epochs after the
    first points under sim values), not just epoch 0.
  - (b) Protocol-defined initial mining transition /
    collapse into B1: no burn during the PoW phase; the
    burn rule starts at the PoS transition, using the same
    hybrid trigger (S OR H) decided in ADR-063.
  - (c) At least one alternative burn funding mechanism
    (burn-on-credit, a visible bootstrap fund, or a
    per-miner waiver — the modelling brief picks the most
    tractable one first).
  - Each scenario is judged against the same bar as the
    bootstrap epoch: a zero-balance first miner earns; the
    burn binds afterwards; supply reconciles.
  - The payout path (rewards → spendable balance) must be
    DESIGNED, not assumed: ADR-031 holds (no mint exists
    anywhere) and the current model never credits a
    balance, so each scenario must state explicitly how a
    reward becomes spendable.
- **Consequences:**
  - No B2 mainnet rule is approved by this decision. The
    modelling results come back to Boss for the actual
    choice.
  - The modelling must be consistent with the B1 decisions
    (RandomX PoW, 60 s blocks, hybrid trigger S/H,
    auto-bonded rewards per ADR-064). In particular:
    auto-bonded rewards are bonded, not spendable — each
    scenario must state how a miner obtains spendable
    SICASH to pay burn (unbonding? burn payable from
    bonded stake? a spendable share of rewards?).
  - The B1 interaction is explicit: if the "collapse into
    B1" scenario is later chosen, the burn start IS the B1
    transition trigger — one rule, one trigger.
- **Alternatives considered (the B2 alternatives
  themselves):** not decided here — that is the point of
  this decision. They will be compared on modelled
  evidence, not on argument alone.

## ADR-066 — B2 mainnet rule: bootstrap epoch, settlement-aware length N = dispute window + 2 (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). The B2 mainnet
  rule is APPROVED. This closes B2 (the rule); the
  implementation (the payout path in the node, the epoch
  counting) is follow-up work, not decided here.
- **Context:** B2 (first miner and mining burn). Boss chose
  "model first, decide later" (ADR-065, 2026-11-29). The
  modelling (commit `58d3b2d`, report
  `docs/phase11/b/b2-modelling-report.md`) modelled all
  three alternatives in `sicash-economics` against the same
  bar (zero-balance first miner earns; burn binds
  afterwards; supply reconciles; payout path stated):
  (a) bootstrap epoch, settlement-aware — PASSES 4/4,
  minimum no-stall N = DISPUTE_WINDOW_EPOCHS + 2;
  (b) collapse into B1 — pure auto-bond STRANDS the miner
  at the transition (0 solutions, bonded 6,000,000 but
  spendable 0); burn-from-bonded fixes it but eats
  validator stake; (c) per-miner waiver — PASSES 4/4, but
  Sybil multiplication demonstrated (2 miners = 120 free)
  and N_min = 60 is model-calibrated, not portable. Boss
  chose (a) (2026-11-29 10:10).
- **Decision:** **burn is suspended for the first N epochs,
  where N = DISPUTE_WINDOW_EPOCHS + 2. Settled point
  rewards credit the spendable balance. From epoch N, burn
  is required for all miners.** The first miner (zero
  balance) earns in epoch 0 and can pay burn from epoch N,
  when epoch-0 rewards have settled and become spendable.
- **Rationale:** the only alternative passing the full bar
  as specified, with no additional rule needed. Its
  parameter derives from the dispute window, so it tracks
  automatically if the window changes. Its failure mode (a
  too-short window) is a recoverable stall, not a strand.
- **Consequences:**
  - The bootstrap length is a RULE, not a constant:
    N = window + 2. Under current sim values (window = 2),
    N = 4. If the dispute window changes, N changes with
    it — the rule must be implemented as a derivation from
    the window, not a hardcoded 4.
  - The payout path is part of the rule: settled point
    rewards credit the spendable balance. This is the
    designed payout path the modelling required (the
    honest gap in the original model is closed by this
    rule, not by assumption).
  - B1 interaction: (a) is independent of the PoW phase —
    it lives in the point/burn layer, while B1's PoW phase
    lives in block production. A miner can earn via PoW
    (auto-bonded, ADR-064) and/or via the point system
    (spendable after settlement). The two layers' payout
    rules (auto-bonded vs spendable) still need one
    coherent statement — that is follow-up work, not
    decided here.
  - The rejected alternatives are recorded with their
    evidence: (b) strands the miner without a fix;
    (c) multiplies Sybil-free solutions. Neither is the
    mainnet rule.
- **Alternatives considered:**
  - *(b) Collapse into B1 (no burn during PoW, burn starts
    at the PoS transition):* as specified it strands the
    first miner at the transition (modelled, not argued).
    With burn-from-bonded it works, but the fix burns
    validator stake. Rejected.
  - *(c) Per-miner waiver (first N solutions free per
    miner):* passes the bar, but Sybil multiplication is
    demonstrated (k identities → k×N free) and N_min is
    calibrated to the model's numbers, not portable.
    Rejected.

## ADR-067 — B5 epoch trigger: block-based, every N blocks (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). The trigger
  mechanism is fixed. The number N (blocks per epoch) is
  still open — the next B5 question.
- **Context:** B5 epoch duration. No production epoch
  trigger exists (`State::advance_epoch` is a test-only
  primitive; the consensus sim harness uses 100
  blocks/epoch as a test convention, not a protocol rule).
  Before a duration could be chosen, the trigger had to be
  decided: epochs advance every N blocks (deterministic,
  consensus-simple, duration floats with block time) or
  every T wall-clock seconds (predictable for humans, needs
  a clock rule — cf. Q-12's MTP discipline).
- **Decision:** **block-based — epochs advance every N
  blocks.** N is not yet set.
- **Rationale:** deterministic and consensus-simple (count
  blocks; no clock rule needed). The natural fit for this
  codebase.
- **Consequences:**
  - Epoch duration floats with block time: at the 60 s
    block target (ADR-062), N blocks ≈ N minutes. If
    blocks slow down, epochs lengthen.
  - All epoch-counted delays get their real-world length
    from N: dispute window (2 epochs), settlement (e+3),
    evidence window (2 epochs), unbonding delay
    (2 epochs).
  - No clock rule is needed for epochs (unlike the
    time-based alternative, which would need MTP
    discipline per Q-12).
  - The B2 bootstrap length (N = window + 2 = 4 epochs,
    ADR-066) is now 4 × N blocks in block terms.
- **Alternatives considered:**
  - *Time-based (every T wall-clock seconds):* predictable
    for humans, human-readable reward schedule, but needs
    a clock rule. Rejected — Boss chose block-based.

## ADR-068 — B5 epoch length: 1,440 blocks (1 day at 60 s/block) (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss).
- **Context:** ADR-067 fixed the block-based epoch trigger.
  The number N (blocks per epoch) was open.
- **Decision:** **N = 1,440 blocks per epoch.** At the 60 s
  block target (ADR-062), that is 1,440 minutes = 24 hours
  = 1 day per epoch.
- **Rationale:** a human-readable daily cycle; a good
  middle ground between fast feedback and slow settlement.
- **Consequences:**
  - Real-world lengths at 60 s/block: dispute window
    (2 epochs) = 2 days; settlement (e+3) = 3 days;
    evidence window (2 epochs) = 2 days; unbonding delay
    (2 epochs) = 2 days; B2 bootstrap (4 epochs) = 4 days.
  - The reward pool is now a DAILY number (1 epoch =
    1 day) — the pool-size decision is a per-day figure.
  - If block time drifts from 60 s, epoch duration drifts
    with it (block-based trigger, ADR-067).
  - The consensus sim harness's 100 blocks/epoch test
    convention is NOT the protocol value (1,440 is).
- **Alternatives considered:**
  - *60 blocks (1 hour):* everything 24× faster (dispute
    2 hours, settlement 3 hours, bootstrap 4 hours).
    Rejected — too fast for human review of disputes.
  - *10,080 blocks (7 days):* settlement 3 weeks, bootstrap
    28 days. Rejected — too slow.

## ADR-069 — B5 emission schedule: Bitcoin-style halving (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). The SHAPE is
  fixed. The parameters (supply cap, halving interval,
  initial pool) are still open — the next B5 questions.
- **Context:** B5 emission. Three shapes (proposal-b5.md):
  (a) constant pool forever (simplest; the simulator
  supports it today; issuance never ends unless a
  halving/cap is added later by fork); (b) Bitcoin-style
  halving (predictable scarcity, needs a supply cap
  decision); (c) decaying pool tied to epochs (smooth,
  needs a decay constant). (b) and (c) need new simulator
  scenarios before they can be compared (proposal).
- **Decision:** **Bitcoin-style halving — the per-epoch
  reward pool halves at a fixed interval (in epochs).**
  The interval, the supply cap, and the initial pool are
  not yet set.
- **Rationale:** predictable scarcity (the Bitcoin model);
  the total supply converges to a finite cap.
- **Consequences:**
  - The total supply is determined by the schedule:
    total = 2 × initial_pool × interval (for infinite
    halvings). The supply cap and the initial pool are
    linked — choosing two determines the third.
  - A supply cap decision is required (the proposal's
    note). The cap is the sum of the schedule, not a
    separate mint.
  - The halving PARAMETERS should be modelled in the
    simulator before final approval (per the proposal's
    recommendation — the same "model first" bar as B2):
    the shape is decided, but the interval/cap/pool
    values need scenarios to compare. This is follow-up
    work, not decided here.
  - The genesis transient (~58,000 epoch-0 solutions at
    floor difficulty) still dilutes early points — under
    halving, the first era's pool is the largest, so the
    transient hits the first era the same way it would
    under a fixed pool.
- **Alternatives considered:**
  - *(a) Constant pool forever:* simplest, simulator
    supports today, but issuance never ends. Rejected —
    Boss chose halving.
  - *(c) Decaying pool:* smooth, but needs a decay
    constant and new simulator scenarios. Rejected —
    Boss chose halving.

## ADR-070 — B5 halving interval: 730 epochs (2 years) (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss).
- **Context:** ADR-069 fixed the Bitcoin-style halving
  shape. The interval was open.
- **Decision:** **halving interval = 730 epochs.** At
  1 day/epoch (ADR-068), that is 730 days = 2 years.
- **Rationale:** faster than Bitcoin's 4 years — rewards
  halve sooner and scarcity arrives earlier. A 2-year
  cycle is a reasonable middle ground for a new chain.
- **Consequences:**
  - The supply equation: total = 2 × initial_pool × 730
    = 1,460 × initial_pool. Choosing the supply cap
    determines the initial pool (initial_pool = cap /
    1,460), and vice versa.
  - The first halving happens at epoch 730 (2 years after
    launch); the second at epoch 1,460 (4 years); and so
    on.
  - The halving parameters (interval + cap + initial pool)
    should be modelled in the simulator before final
    approval (per ADR-069's note — the same "model first"
    bar as B2). This is follow-up work, not decided here.
- **Alternatives considered:**
  - *1,460 epochs (4 years, like Bitcoin):* slower
    scarcity. Rejected — Boss chose 2 years.
  - *365 epochs (1 year):* pool halves every year;
    scarcity arrives fastest. Rejected — Boss chose
    2 years.

## ADR-071 — B5 supply cap 21,000,000; initial pool 14,384/day (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). The supply cap
  and the initial pool are fixed. The halving parameters
  (interval + cap + initial pool) should be modelled in
  the simulator before final approval (per ADR-069's note
  — the same "model first" bar as B2). This is follow-up
  work, not decided here.
- **Context:** ADR-069 fixed the Bitcoin-style halving
  shape; ADR-070 fixed the interval at 730 epochs
  (2 years). The supply equation is total = 2 ×
  initial_pool × 730 = 1,460 × initial_pool, so choosing
  the cap determines the initial pool.
- **Decision:** **supply cap = 21,000,000 SICASH.
  Initial pool = 14,384 per epoch (per day).** Halving by
  integer division (floor), like Bitcoin.
- **Rationale:** 21,000,000 is the Bitcoin cap — familiar,
  scarce, and a clear headline number.
- **Consequences:**
  - The exact initial pool is 21,000,000 / 1,460 =
    14,383.56…, so the integer pool is 14,384/day.
  - The cap is the ASYMPTOTE, not the exact sum: with
    integer halving (floor division, like Bitcoin), the
    actual total issued converges to 20,996,990 over
    14 eras — just under the 21,000,000 cap (the same
    relationship as Bitcoin's 21M cap vs its actual
    ~20,999,999.98 BTC). The continuous formula (2 ×
    14,384 × 730 = 21,000,640) overstates the total by
    640 because it ignores the floor at each halving.
  - The first era (epochs 0–729) issues 14,384 × 730 =
    10,500,320 — just over half the cap, like Bitcoin's
    first era (10.5M of 21M).
  - The reward pool is now a concrete daily number:
    14,384/day in era 0, 7,192/day in era 1, 3,596/day
    in era 2, and so on.
- **Alternatives considered:**
  - *Cap 100,000,000 (initial pool ~68,493/day):* larger
    supply, more issuance per point. Rejected — Boss
    chose 21M.
  - *Cap 1,000,000,000 (initial pool ~684,932/day):*
    much larger supply, points dilute faster. Rejected —
    Boss chose 21M.

## ADR-072 — B5 burn purpose: anti-spam (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). The PURPOSE is
  fixed. The rate (flat amount per solution) is still open
  — the next B5 question.
- **Context:** B5 burn calculation. Two questions: (a) the
  rate — a flat per-solution amount, or tied to the reward
  pool (e.g. burn = x% of expected reward per point);
  (b) the purpose — burn as an anti-spam cost vs burn as a
  supply sink. The purpose determines the rate logic.
- **Decision:** **burn purpose is anti-spam.** The burn is
  a cost to deter spam solutions, not a supply sink. It
  should be small — just enough that submitting a solution
  costs real money.
- **Rationale:** the burn's job is to make spam expensive,
  not to reduce total supply (the halving schedule already
  controls supply, ADR-069/ADR-071). A small burn keeps
  mining profitable for legitimate miners.
- **Consequences:**
  - The burn rate is a FLAT per-solution amount (not a %
    of the reward pool) — a % of reward would scale with
    issuance, which is a supply-sink design, not an
    anti-spam one.
  - The burn is NOT a supply sink: it does not
    meaningfully reduce total supply. The supply cap
    (21M) is controlled by the halving schedule alone.
  - The rate (flat amount) is the next question. The sim
    values (100, 500 per solution) and the B2 modelling
    value (100) are the reference points. At the sim
    target (10 solutions/epoch, pool 14,384/day), the
    expected reward is ~1,438/point — so 100/solution is
    ~7% of expected reward, 500 is ~35%.
  - The burn is charged per solution submitted (per the
    sim: `burn_per_solution`, caps solutions by balance).
    The on-chain charge path does not exist yet (the
    ledgers exist; `BurnCategory::Mining` — the charge
    path does not) — implementation follow-up.
- **Alternatives considered:**
  - *Supply sink:* burn removes a meaningful share of
    issuance (e.g. a % of expected reward per point), so
    net supply falls. Rejected — Boss chose anti-spam.

## ADR-073 — B5 burn rate: 500 per solution (flat) (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). This overrides
  the proposal's recommended 100/solution
  (`proposal-next-directions.md`, commit ab6c080) — Boss
  chose 500. The burn rate is now DECIDED; it is no longer
  part of the pending proposal.
- **Context:** ADR-072 fixed the burn purpose (anti-spam)
  and the form (flat per-solution amount). The rate value
  was open (sim values 100/500; B2 modelling used 100).
  Boss chose 500.
- **Decision:** **burn = 500 SICASH per solution submitted
  (flat).**
- **Consequence — the crossover moves from era 4 to era 2
  (computed from the measured halving table, not a new
  simulation):** the halving modelling report
  (`halving-modelling-report.md`, commit 58873c7) measured
  reward/point at the target rate (10 solutions/epoch) per
  era: era 0: 1,432.7; era 1: 719.2; era 2: 359.6; era 3:
  179.8; era 4: 89.5. With burn 100, the crossover (reward
  < burn) was era 4 (~8 years). With burn 500:
  era 0: 1,432.7 > 500 (profitable, margin +932.7/point);
  era 1: 719.2 > 500 (profitable, margin +219.2/point);
  **era 2: 359.6 < 500 — CROSSOVER at epoch 1,460
  (~4 years in).** At the target rate, era 2 net is
  3,596 − 5,000 = −1,404/epoch (~−1,024,920 over the era);
  era 3 net is 1,798 − 5,000 = −3,202/epoch; era 4 net is
  899 − 5,000 = −4,101/epoch. The same self-balancing
  applies as with burn 100 (a rational miner cuts
  solutions, so reward/point rises until solving pays
  again) — but the equilibrium solution rate falls much
  further, and the crossover arrives 4 years earlier.
  The halving modelling report's burn-100 crossover
  finding is superseded by this decision; the report's
  other findings (emission arithmetic, genesis, solution
  rate) are unaffected (they do not depend on the burn
  rate, except the crossover section).
- **Rationale (as decided):** Boss chose the stronger
  anti-spam cost. At ~35% of the expected reward in era 0,
  500 makes spam substantially more expensive than 100
  (~7%). The trade-off is the earlier crossover (era 2)
  and a thinner era-1 margin.
- **Alternatives considered:**
  - *100/solution (~7%):* sim-tested and B2-modelled;
    crossover in era 4 (~8 years). Rejected — Boss chose
    500. (This was also the proposal's recommendation.)
  - *10/solution (~0.7%):* too small to deter. Rejected.

## ADR-074 — B5 minimum work: keep the sim shape and values (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). Matches the
  proposal's recommendation (`proposal-next-directions.md`,
  commit ab6c080).
- **Context:** the sim numbers (ADR-025/ADR-026) are floor
  8 bits, cap 128 bits, target 10 solutions/epoch, max 4x
  retarget per epoch. The question was whether to keep them
  or raise the floor (e.g. 16 bits, ~65k hash/solution) to
  price points higher and slow the genesis flood.
- **Decision:** **keep the sim values — floor 8 bits, cap
  128 bits, target 10 solutions/epoch, max 4x retarget per
  epoch.**
- **Rationale (as decided):** these values survived the
  simulator's power-jump and contraction scenarios. The
  floor's job is to rule out zero-cost points, not to price
  them (ADR-026) — 8 bits is cheap but not free. The
  genesis flood is a one-time transient (difficulty rises
  to target) and the pool is fixed, so it dilutes early
  points rather than inflating issuance; the halving
  modelling (commit 58873c7) measured the flood's effect as
  ~18% dilution of early points for one epoch only,
  negligible over an era.
- **Alternatives considered:**
  - *Raise the floor to 16 bits:* prices points higher,
    slows the genesis flood, but costs weak miners more
    work per point. Rejected — Boss kept the sim values.

## ADR-075 — B5 concentration: no limit (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). Matches the
  proposal's recommendation (`proposal-next-directions.md`,
  commit ab6c080).
- **Context:** the sim has no concentration limit. The
  collusion scenario (5/50 operators in one group
  self-dealing taking the majority of points) was open.
  The question was whether to limit concentration at the
  protocol level.
- **Decision:** **no per-operator limit on points.**
  Concentration is accepted as Bitcoin accepts mining
  concentration.
- **Rationale (as decided):** self-solving is legitimate
  work under ADR-021, and the protocol cannot distinguish
  a requester solving its own task from anyone else. A
  per-operator cap (option b) punishes legitimately large
  operators and needs a cap value + modelling; diminishing
  returns (option c) needs a curve + modelling. Neither
  is modelled. If concentration becomes a problem in
  practice, model (b)/(c) then. Note: collusion is also
  the B4 area (open) — a limit here would be premature.
- **Alternatives considered:**
  - *Cap per operator/epoch (b):* blunt, needs a value
    and simulator scenarios. Rejected.
  - *Diminishing returns (c):* softer, needs a curve
    and simulator scenarios. Rejected.

## ADR-076 — B5 settlement delay: dispute window 2 epochs (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). Matches the
  proposal's recommendation (`proposal-next-directions.md`,
  commit ab6c080).
- **Context:** dispute window (ADR-028) was 2 epochs in
  the sim; rewards of epoch e pay out at e+3. The question
  was whether to keep 2 or lengthen it (e.g. 5 epochs).
- **Decision:** **dispute window = 2 epochs. Rewards of
  epoch e settle at e+3 (3 days).** This also fixes the
  B2 bootstrap: burn suspended for the first N = window +
  2 = 4 epochs (ADR-066).
- **Rationale (as decided):** verification is
  deterministic — a dispute can only succeed on a
  verification that has become wrong (spec change,
  state-machine bug), which is discovered fast or not at
  all. A longer window buys little safety and delays every
  payout — and, per the B2 finding, lengthens the
  bootstrap a first miner needs (7 days at window 5 vs
  4 days at window 2).
- **Alternatives considered:**
  - *Lengthen to 5 epochs:* buys little safety, delays
    every payout, bootstrap becomes 7 days. Rejected.

## ADR-077 — B5 verifier share: 0% (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). Matches the
  proposal's recommendation (`proposal-next-directions.md`,
  commit ab6c080).
- **Context:** the sim's verifier share (ADR-029) was 10%
  of the pool, simulation-only, with no on-chain path.
  The live rule is "node operation is the incentive".
  The question was whether verifiers get a separate share.
- **Decision:** **verifier share = 0%. Verifiers are NOT
  paid a separate share.**
- **Rationale (as decided):** verification is cheap by
  design — that is what "verifiable task" means
  (verification ~1 ms, measured in the ChainLat work), so
  it needs no separate payment. Consensus already enforces
  verification: a validator must verify for its blocks to
  be accepted and to earn block rewards — the incentive is
  already there, so a separate share would pay twice for
  the same work. A 10% share would dilute the solver pool
  (reward/point in era 1 from 719.2 to 647.3, margin over
  the 500 burn from +219 to +147) and would need a new
  on-chain path that does not exist (who counts as a
  verifier, how to prove verification) — complexity and
  gaming surface. The sim's 10% was a modelling
  placeholder, never validated as necessary.
- **Revisit condition:** if B4 (Tier 2 / AI work) later
  measures verification as actually expensive (re-running
  most of the work), a verifier payment should be decided
  then, with that measurement — not now, not blind.
- **Alternatives considered:**
  - *10% of the pool (sim value, ADR-029):* dilutes
    solvers, needs a new on-chain path. Rejected.

## ADR-078 — B5 evidence window: 2 epochs (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). Matches the
  proposal's recommendation (`proposal-next-directions.md`,
  commit ab6c080).
- **Context:** evidence window (ADR-027) was 2 epochs in
  the sim. The question was whether to keep 2 or lengthen
  it (e.g. 5 epochs).
- **Decision:** **evidence window = 2 epochs (= 2 days).**
  Evidence is kept for the duration of the dispute window.
- **Rationale (as decided):** 2 epochs matches the dispute
  window (ADR-076) — evidence is available for the whole
  period a dispute can be raised, and no longer. A longer
  window keeps evidence longer than needed — more storage
  for no added safety, since a dispute can only succeed on
  a verification that has become wrong, discovered fast or
  not at all.
- **Alternatives considered:**
  - *Lengthen to 5 epochs:* more storage, no added
    safety. Rejected.

## ADR-079 — B5 unbonding delay: 2 epochs (Boss decision, 2026-11-29)

- **Status:** decided (2026-11-29, Boss). Matches the
  proposal's recommendation (`proposal-next-directions.md`,
  commit ab6c080).
- **Context:** unbonding delay (ADR-009) was 2 epochs in
  the sim, a placeholder. The question was whether to keep
  2 or lengthen it (e.g. 7 epochs = 1 week).
- **Decision:** **unbonding delay = 2 epochs (= 2 days).**
- **Rationale (as decided):** consistent with the other
  epoch-counted delays (dispute window 2, evidence window
  2). Short enough that miners can access their stake,
  long enough to deter a quick exit right after
  misbehavior. Tunable if the unbonding rule (ADR-064
  follow-up: can auto-bonded rewards be unbonded, on what
  terms?) needs a longer delay.
- **Alternatives considered:**
  - *Lengthen to 7 epochs (1 week):* safer against a
    quick exit after misbehavior, but miners wait longer
    to access stake. Rejected.
- **B5 is now COMPLETE.** All B5 parameters are decided:
  burn rate 500 (ADR-073), minimum work sim values
  (ADR-074), concentration no limit (ADR-075), settlement
  dispute window 2 (ADR-076), verifier share 0% (ADR-077),
  evidence window 2 (ADR-078), unbonding delay 2
  (ADR-079). Remaining open items are the B1 parameters
  (minimum bond, S, H, cap), the B2 implementation, the
  fresh launch, G4, G1–G3, Q-09, Q-19, Q-15, bucket
  pruning, bridge follow-ups, and ADR-060.

## ADR-080 — B1 parameters: minimum bond 1,000; S 100,000; H 43,200 blocks; cap 100 validators (auto-pick per Boss's 5-minute rule, 2026-11-29)

- **Status:** decided per Boss's 5-minute auto-pick rule
  (2026-11-29 21:14, side chat): "5p không thấy tôi trả
  lời thì chọn phương án tối ưu, đừng đợi nhé". The B1
  batch question (4 recommended values, from
  `proposal-next-directions.md`, commit ab6c080) was sent
  at 21:16 +07; Boss did not reply within 5 minutes, so
  the recommended (optimal) values were recorded as
  decided. Boss can still correct any value later and the
  correction overrides this ADR.
- **Context:** B1 mechanism is decided (RandomX, ADR-061;
  60 s block target, ADR-062; hybrid trigger S-or-H,
  ADR-063; auto-activation, ADR-064). Only the four
  parameters were left open.
- **Decision:**
  - **Minimum bond: 1,000 SICASH** — an early miner
    reaches it within days (era-0 pool is 14,384/day),
    high enough to block junk validators.
  - **Stake threshold S: 100,000 SICASH bonded** —
    ~100 validators at the minimum bond, ~1% of era-0
    issuance.
  - **Height H: 43,200 blocks (30 days)** — long enough
    for distribution + the B2 bootstrap (4 days), but
    bounded.
  - **Initial-set cap: 100 validators** — bounds
    consensus overhead at the transition.
- **Rationale (as recorded):** the recommended values from
  the proposal, unchanged. They are the optimal option
  under the 5-minute rule; no alternative was considered
  in this ADR because the batch was presented as
  approve-as-a-batch or correct-one-value, and Boss
  replied to neither.
- **B1 is now COMPLETE.** Mechanism (ADR-061–064) +
  parameters (ADR-080) are both decided. Remaining open
  items are the B2 implementation, the fresh launch, G4,
  G1–G3, Q-09, Q-19, Q-15, bucket pruning, bridge
  follow-ups, and ADR-060.

## ADR-081 — Phase 12 operator surface: `mine` CLI, `status` transition display, genesis `param` lines (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, implementer
  decision). No mainnet value is decided here — every number
  below is a Boss decision from ADR-061–080, recorded, not
  chosen.
- **Context:** Phase 12 lands the B1/B2/B5 implementation, built
  by parallel workers. The CLI and genesis pieces need a surface
  now, before the RandomX miner, the epoch trigger, the
  transition state machine, and the RPC extensions exist. The
  surface must be honest about what it can and cannot know.
- **Decision:**
  1. **`sicash-node mine` is a surface, not a miner.**
     Arguments: `--datadir` (required), `--rpc` /
     `--rpc-socket` (ADR-050 alternatives), `--address`
     (miner address; default: the node key's address — the
     miner IS the validator identity under auto-bonding,
     ADR-064, exactly as `bond` uses the node key),
     `--threads` (default: machine parallelism, ≥ 1),
     `--run-secs`, `--until-height`. It validates its
     arguments, resolves the chain id from the RPC, prints
     the mining configuration (RandomX, 60 s blocks, DAA,
     H/S, auto-bonding) — and then FAILS with "RandomX mining
     is not yet implemented". It never prints hashes, shares,
     or rewards: there is no miner to produce them.
  2. **`status` shows the transition state as far as the RPC
     exposes it.** New plain-text lines: `epoch_length_blocks`
     (1,440), `epoch_reward_pool_scheduled` (the halving
     schedule for the current epoch — a pure function of the
     epoch, labelled SCHEDULED, never a balance),
     `transition_height_H` (43,200), `height_to_transition`,
     `stake_threshold_S` (100,000), `bonded_stake_total`
     ("unknown (not exposed by RPC yet)"), and
     `transition_state` (PoW below H with the stake half
     reported unknown; PoS at/above H, or when the bonded
     total — once exposed — reaches S), plus
     `bootstrap_epochs` (4, derived from the dispute window
     by the B2 rule, ADR-066). The CLI never guesses
     the bonded total: there is no list-validators RPC to sum.
  3. **Genesis `param` lines record the decided parameters.**
     Format: `param <kebab-name> <value>`, one line per
     parameter, in fixed render order
     (`GenesisParams::render`). Missing lines default to the
     decided values; an unknown name, a bad value, or a
     duplicate is a parse error. The parameters are RECORDED,
     not applied: the state machine has no parameter fields
     yet (same landing rule as `slashed_total`, ADR-060).
     `TestnetGenesis::parse_with_params` / `load_with_params`
     return genesis + parameters together; `parse`/`load`
     keep their signatures (node.rs still calls them) and
     validate-but-do-not-retain `param` lines — see the
     PHASE12-TODO at that site: retaining them on the struct
     also requires updating the struct literal in
     `RealNode::open` (`node.rs`).
  4. **The chain id is always an input.** Genesis generation
     takes it as a parameter (`render_genesis(chain_id, ...)`
     and `TestnetGenesis::new(chain_id, ...)`). No
     fresh-launch chain id is hardcoded anywhere in this
     work; the proposed suffix-`0x03` value is NOT adopted
     here (it is a Boss decision, still open).
  5. **One source of decided values in the node crate:**
     `GenesisParams::decided()` (genesis.rs). The CLI reads
     its display constants from it — no second copy of the
     numbers in `main.rs`.
- **Alternatives considered:**
  - *`mine` exiting 0 while doing nothing:* rejected — a
    success exit with no mining would be a lie the operator
    could mistake for a working miner.
  - *Computing the bonded total client-side by summing
    `get_validator` over known addresses:* rejected — the
    CLI does not know the validator set, so any sum would be
    a partial number presented as a total.
  - *Hardcoding the proposed fresh-launch chain id
    (suffix `0x03`) as a default:* rejected — that value is
    not Boss-decided; the task forbids picking it.
  - *Adding a `params` field to `TestnetGenesis` now:*
    rejected for this phase — it breaks the struct literal
    in `node.rs`, a file outside this worker's scope; the
    retention step is left to integration (PHASE12-TODO).
- **Consequences:**
  - `mine` is safe to run today: it cannot mine, cannot
    spend, and cannot submit anything (it makes only a
    `node_status` read).
  - `status` stays plain text (`key: value`), never JSON —
    recorded in PROTOCOL_SPEC.md §12.4 so no future reader
    greps it for `"healthy":true`.
  - The scheduled-pool display depends on the state's
    `current_epoch`, which on a live chain today does not
    advance by blocks yet (ADR-067/068 trigger not wired) —
    the displayed pool is the schedule for the epoch the
    chain reports, and the spec (§16.3) says so.
- **Amendment (2026-11-30, Phase 12 integration):** three
  items above are superseded by the integration, recorded
  here rather than rewritten (ADRs are immutable):
  1. `mine` no longer fails — it now mines a DEMO solution
     (ADR-087): one RandomX solution for a candidate header
     at tip+1, verified, printed, never submitted. The
     "mine is safe because it cannot mine" consequence is
     replaced by "mine is safe because it only reads the RPC
     and computes locally; it cannot submit or spend".
  2. The `params` field IS now retained on `TestnetGenesis`
     (ADR-088): the struct literal in `RealNode::open` was
     updated in integration, and the emission parameters
     flow into the state. The "recorded, not applied"
     statement in Decision item 3 now applies only to the
     non-emission parameters (minimum bond, S, H, cap,
     burn, windows), which remain code constants.
  3. The epoch trigger IS now wired (ADR-088): the node
     advances the state's epoch from finalized height, so
     `current_epoch` on a live chain advances by blocks and
     the scheduled-pool display is live. The sim mirrors
     the node.

## ADR-082 — Point-reward distribution remainder: leftover to the lowest addresses (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, coordinator
  decision). No mainnet value is decided here — it records
  the rule the economics simulator already used, so the
  node's settlement matches the model exactly.
- **Context:** `distribute_epoch_rewards` pays an epoch's pool
  pro-rata by points (`pool * points_i / total`). Floor
  division leaves a remainder (`pool - sum of floors`,
  always < number of earners). The remainder must go
  somewhere deterministic, or two nodes settle different
  balances for the same epoch.
- **Decision:** floor shares, plus the leftover one unit at a
  time to the lowest addresses (by address bytes, ascending),
  until the leftover is exhausted. The function sorts its
  entries by address internally, so the result does not
  depend on caller order. The paid sum always equals the pool
  when points exist (a `debug_assert` enforces it).
- **Consequences:**
  - Settlement is deterministic across nodes for the same
    epoch points and pool.
  - The rule matches the simulator's `distribute`
    (verified by the `distribute_epoch_rewards_matches_the_
    simulator_leftover_rule` test).
  - The lowest address can receive up to one extra unit per
    leftover unit; the bias is at most (earners - 1) units
    per epoch and is inherent to the simulator's rule.

## ADR-083 — BlockHeader PoW fields and the target conversion (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, coordinator
  decision). No mainnet value is decided here.
- **Context:** PoW needs a nonce and a target in the block
  header, and a conversion from the DAA's difficulty number
  to a 32-byte target. The header encoding is a consensus
  value: every node must encode it identically.
- **Decision:**
  1. `BlockHeader` gains `nonce: u64` and `target: [u8; 32]`;
     `BLOCK_HEADER_LEN` grows 156 → 196. BFT-built headers
     use nonce 0 and target `[0xFF; 32]` (the maximum target
     = no PoW constraint). The encoding appends the two fields
     at the end, after the proposer.
  2. `target_from_difficulty(difficulty: u128) -> [u8; 32]`
     is a power-of-two target: `2^(256-k)` where `k =
     floor(log2(D_real))` and `D_real` is the difficulty as a
     real number (Q64.64 fixed point divided by 2^64).
     `D_real <= 1` saturates to `[0xFF; 32]`; the mapping is
     monotone (a larger difficulty never yields a looser
     target).
  3. The exact-division target `(2^256 - 1) / D_real` is a
     future refinement, NOT implemented: the power-of-two
     target is up to 2x looser than the exact target at the
     same difficulty, which is acceptable for a bootstrap
     DAA but must be revisited before mainnet (recorded in
     OPEN_QUESTIONS.md).
  4. PoW input convention: `encode_without_nonce()` (the
     header bytes without the nonce field) followed by the
     8-byte little-endian nonce — exactly
     `sicash_pow::pow_input`. The target stays inside the
     hashed header, binding the miner to the target.
  5. `hash_meets_target` is big-endian `hash < target`.
     This is deliberate and differs from Monero's
     little-endian comparison; it is documented in
     `sicash-pow` and in the `target_from_difficulty` test.
- **Consequences:**
  - The header change is a consensus-encoding change: it
    lands with the next genesis (fresh launch, new chain
    id), never by upgrade — old headers are 40 bytes short.
  - All pre-existing BlockHeader literals (core, consensus,
    networking, node, bridge tests and helpers) were updated
    to nonce 0 / max target; no BFT behaviour changed.

## ADR-084 — Block DAA choices: ASERT anchor, no D=1 floor, LWMA variant (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, coordinator
  decision). Records the choices the DAA worker made; two
  items are explicitly NOT decided here and stay open.
- **Context:** ADR-062 fixes the DAA shape (F=600 s +
  ASERT-20m, fallback F=600 s + LWMA-MTP) but leaves the
  implementation choices open: the anchor, the floor, the
  timestamp source, the LWMA parameters, the overflow
  behaviour, and the fallback trigger.
- **Decision:**
  1. ASERT is Q64.64 fixed point, integer-only, no floats
     (`block_daa.rs`). The anchor is absolute at genesis:
     `asert_next_difficulty` takes the genesis timestamp and
     the parent height/timestamp and derives the difficulty
     from the anchor — it never takes the previous difficulty
     as an input, so it cannot drift.
  2. **No floor at D=1.** ASERT can take the difficulty
     below the genesis difficulty. Whether a floor is wanted
     is NOT decided here — it is an open question
     (OPEN_QUESTIONS.md): a floor protects against a
     difficulty collapse, but it also changes the DAA's
     response to a hashrate drop.
  3. ASERT uses the raw parent timestamp, not the median
     time past. Timestamp gaming is bounded by the F=600 s
     validation rule (a block more than F in the future is
     invalid), but the bound is a validation rule, not a
     property of the DAA.
  4. LWMA variant: window 60 blocks, solve-time clamp
     [1 s, 6·T], LWMA-2 weights, 4x per-step clamp.
  5. Overflow saturates, never errors: the DAA always
     returns a difficulty.
  6. The ASERT exponent is quantised to 1/65536 (~0.001%
     error) for integer arithmetic.
  7. **Fallback trigger NOT decided.** When the chain uses
     LWMA instead of ASERT (and when it switches back) is an
     open question (OPEN_QUESTIONS.md). Both functions exist
     and are tested; neither is wired to live block
     production yet.
- **Consequences:**
  - The DAA is pure computation (14 tests, in-repo). It is
    not wired to live block production: no PoW blocks are
    produced yet, so the DAA never runs on a live chain.
  - The DAA is algorithm-agnostic (block timing, not the
    hash function) and stands unchanged from the RandomX
    choice (ADR-061).

## ADR-085 — Transition trigger choices: latch, precedence, tie-break, cap (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, coordinator
  decision). Records the choices the transition worker made;
  two items are explicitly NOT decided here and stay open.
- **Context:** ADR-063/080 fix the hybrid trigger (S =
  100,000 bonded or H = 43,200 blocks) and the cap (100
  validators) but leave the evaluation semantics open: what
  happens when the trigger fires and then un-fires, which
  half wins when both fire together, how the initial set is
  chosen, and whether the cap persists.
- **Decision:**
  1. **One-way latch.** `evaluate_transition_from` latches:
     once the state is Transitioned it stays Pos even if
     bonded stake later falls below S. A transition is not
     undone by stake leaving.
  2. **Trigger precedence.** When both halves fire in the
     same evaluation, Stake is reported as the reason.
  3. **Tie-break.** The initial validator set is the top 100
     by bonded stake; ties break by address bytes ascending.
  4. **Cap admission.** Only Bonded validators are admitted
     to the initial set (the same rule as
     `ValidatorSet::from_records`).
  5. **Cap persistence NOT decided.** Whether the 100 cap
     still applies after the transition (or only selects the
     initial set) is an open question (OPEN_QUESTIONS.md).
     The implementation caps at transition only.
     **Correction (Phase 13, final pass, 2026-11-30):**
     that sentence described the Phase 12 state. The
     LANDED Phase 13 `validator_set_for_height` returns
     the capped top-100 at EVERY height `>=
     transition_height` (see ADR-093) — the persistence
     question itself is still OPEN, only the implemented
     behaviour changed.
  6. **Auto-bonded unbonding NOT decided.** Whether
     auto-bonded rewards can be unbonded, and on what terms,
     is an open question (OPEN_QUESTIONS.md) with three
     options recorded: (a) like a voluntary bond (unbond
     after 2 epochs), (b) locked until the transition,
     (c) unbondable with a penalty or a longer delay. (a)
     can slow or stall the S trigger; (b)/(c) strengthen S
     but reduce flexibility.
- **Consequences:**
  - `transition.rs` is pure evaluation (10 tests, in-repo).
    It is not wired to the engine: the engine has no mode
    field and no persisted `TransitionState` yet, so no live
    transition happens. The wiring hook is documented at
    `Engine::advance_height`.
  - The CLI `status` shows the trigger evaluation (both
    halves) from RPC data; it is not the node's phase.

## ADR-086 — `slashed_total` encoding choices (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, coordinator
  decision). Records the choices the ADR-060 worker made.
- **Context:** ADR-060 (Phase 11) decided a cumulative
  `slashed_total` in `State` but left the encoding and
  the implementation to Phase 12.
- **Decision:**
  1. The field is appended at the end of the `State`
     encoding (16 bytes, u128 big-endian) after the bridge
     ledger. The layout change lands with the next genesis
     (fresh launch, new chain id), never by upgrade; old
     bytes are an exact prefix of the new layout.
  2. **No `State::decode` was invented.** None exists in the
     codebase: state is rebuilt by replaying blocks, never
     by loading serialized state. The field is produced by
     `encode` and read back by tests and tooling from its
     documented position.
  3. Both slash paths (`slash_validator`,
     `slash_unbonding`) add exactly the slashed amount via
     `checked_add`, computed before the mutation (so the
     total is only updated when the slash itself succeeds).
  4. Two emission-parameter fields were appended after it in
     the same Phase 12 integration (ADR-088), so
     `slashed_total` now sits at `len-32..len-16`, not at
     the trailing 16 bytes. A third field (`epoch_length_
     blocks`, ADR-088 amendment) was appended after those,
     so `slashed_total` now sits at `len-40..len-24`. The
     round-trip test was updated to read it from the new
     position each time.
- **Consequences:**
  - The supply equation closes: `genesis_total = balances +
    bonded + unbonding + burns + bridge_locked +
    slashed_total`.
  - Follow-ups still open (OPEN_QUESTIONS.md): the
    PROTOCOL_SPEC §2.5 encoding spec for the field, the
    `supply-reconcile.sh` `--slashed` flag (take it from
    state instead of the operator), and the
    `supply_reconcile.rs` test extension (the current test
    still pins the pre-field shortfall of 15,000 — it is now
    a regression test for pre-field behaviour).

## ADR-087 — RandomX toolchain and the demo miner (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, coordinator
  decision). No mainnet value is decided here.
- **Context:** ADR-061 fixes RandomX as the PoW but leaves
  the implementation, the toolchain, the seed-epoch design,
  and the mining surface open. The build must work on the
  dev VM (no network fetch of a C library at build time
  beyond crates.io) and must not fake the PoW.
- **Decision:**
  1. **Crate:** `randomx-rs` 1.6.0 (tari-project) from
     crates.io. The C++ RandomX is vendored inside that
     package — no separate download and no GitHub fetch.
     New workspace member `crates/sicash-pow/`.
  2. **Build requirements:** cmake 3.28.3 and g++ 13.3.0,
     both present on the dev VM. If either is missing, the
     `sicash-pow` build fails with the toolchain error —
     the item is BLOCKED, never substituted.
  3. **Seed epochs:** `SEED_EPOCH_BLOCKS = 2048` is
     PROVISIONAL — it mirrors Monero and must be confirmed
     before mainnet. It is recorded in OPEN_QUESTIONS.md,
     NOT decided here. Seed = SHA-256
     (`"sicash-randomx-seed/v1" || epoch_le_bytes`).
  4. **Comparison:** `hash_meets_target` is big-endian
     `hash < target` — deliberate, and different from
     Monero's little-endian comparison (ADR-083).
  5. **Modes:** light (cache-only VM) is the default for
     miners and verifiers. Full mode (~2.1 GiB dataset) is
     opt-in for production miners. The full-dataset test is
     `#[ignore]`d by default (OOM risk on the VM); run it
     with `cargo test -p sicash-pow -- --ignored` on a
     machine with >2.1 GiB free.
  6. **`sicash-node mine` is a DEMO, not a miner.**
     It fetches the live tip (height + state_root), builds
     a candidate header for tip+1, mines one RandomX
     solution (light mode) at `--target-bits` (default 8),
     verifies it with a fresh light verifier, prints the
     nonce/hash/verification, and does NOT submit. The
     candidate header is not a submittable block (prev_hash
     is zero — the RPC exposes no tip block hash; tx_root
     is empty). This supersedes ADR-081's "mine fails"
     behaviour: the miner now exists, so the command mines;
     the failure mode it replaced no longer applies.
- **Consequences:**
  - `mine` is safe to run: it only reads the RPC and
    computes locally; it cannot submit, spend, or mine a
    real block.
  - A light-mode hash costs ~130 ms on the dev VM
    (recommended flags/JIT ~5.6x faster than FLAG_DEFAULT).
    The default 8-bit demo target (~256 hashes expected)
    normally finishes in well under a minute; the command
    is bounded by a deadline (`--run-secs`, default 300 s).
  - Continuous mining and block submission need the PoW
    block-production path (the mining-mode state machine) —
    open, not implemented.

## ADR-088 — Settlement/burn wiring, State emission parameters, and node epoch driving (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 12, coordinator
  decision). No mainnet value is decided here — every number
  below is a Boss decision from ADR-061–080, recorded, not
  chosen.
- **Context:** the Phase 12 workers delivered the pieces
  (RandomX, DAA, epochs, payout rules, transition
  evaluation, `slashed_total`, CLI/genesis surface) but none
  of them wired the payout rules into the state machine or
  the epoch advance into the node. This ADR records the
  integration choices.
- **Decision:**
  1. **Burn is charged at claim verification** (`state.rs`).
     When a claim verifies and the current epoch is >= 4
     (burn effective, ADR-066/073), charge
     `min(500, claimant's spendable balance)` to
     `BurnCategory::Mining`. A zero balance charges zero
     and the claim still verifies. The capped charge is
     inline — `apply_burn` is not used, because it errors
     when the amount exceeds the balance or is zero.
  2. **Settlement is computed on-the-fly in
     `advance_epoch`.** When the chain reaches epoch e+3,
     epoch e settles from the (possibly dispute-adjusted)
     point buckets via `distribute_epoch_rewards` (ADR-082),
     so a revoked point is never paid. **No
     `pending_payouts` ledger is added.** This is valid
     because `advance_epoch` is strictly sequential (one
     epoch at a time), so each epoch settles exactly once.
     If bucket pruning (Q-16(b)) ever lands, it must settle
     before pruning — recorded in OPEN_QUESTIONS.md.
  3. **`State::credit_block_reward(miner, pubkey, reward)`**
     credits a PoW block reward as bonded stake (creating
     the validator record if absent, as `bond` does) and
     returns true when the credit crosses the minimum bond
     (1,000). The reward AMOUNT is a caller parameter: its
     value and source (share of the daily pool vs separate
     issuance) are undecided — an open question for Boss.
     No issuance exists yet: no PoW block is produced, so
     nothing calls this function on a live chain.
  4. **State carries three genesis parameters** (ADR-070/071
     for the first two, ADR-067/068 for the third):
     `halving_interval_epochs` (default 730),
     `initial_pool_per_epoch` (default 14,384), and
     `epoch_length_blocks` (default 1,440), set from the
     genesis params, committed to by the state root, and
     appended to the encoding after `slashed_total`.
     `settle_epoch_rewards` uses the first two (via
     `daily_pool_for_epoch_with_params`); `advance_to_height`
     uses the third. The other decided values (burn 500,
     windows, minimum bond, S, H, cap) remain compile-time
     constants in the state machine — the params mechanism
     covers only the values the settlement path and the epoch
     driver need. A genesis that overrides them is a
     test-only chain.
  5. **The node drives epochs from finalized height**
     (`apply_block_and_advance`, BEFORE `apply_block`): the
     target epoch is `epoch_of_blocks(height,
     epoch_blocks)` and the state advances one epoch at a
     time until it matches, so a block's transactions are
     evaluated at the block's own epoch. `epoch_blocks`
     comes from the genesis params (decided 1,440). The sim
     mirrors the node with the protocol constant (1,440).
- **Amendment (2026-11-30, Phase 12 testnet — the height-20
  consensus split):** item 5 as written above is WRONG and
  was replaced during testnet verification. Driving the
  epoch in `apply_block_and_advance` (before `apply_block`)
  made the validators advance while the proposer
  (`build_block`) did not — the proposer's header root was
  computed without the advance, the validators' with it,
  and height 20 (the first epoch boundary with a 20-block
  test epoch) failed with `WrongStateRoot` on all four
  nodes, halting the chain. The advance now lives in
  `State::apply_block` itself (on its scratch, atomically
  with the block) via `State::advance_to_height(height)`,
  and every block builder (`RealNode::build_block`,
  `SimNode::build_block`, the bridge's `build_block_at`,
  the test helpers) advances its scratch the same way
  before computing the header's state root. The epoch
  length is a third `State` genesis parameter
  (`epoch_length_blocks`, default 1,440, committed to by
  the state root) so the proposer and every validator
  advance on the same schedule. `apply_block_and_advance`
  (node and sim) no longer advances — doing it there would
  both duplicate the advance and leave the state advanced
  if the block then failed to apply. Two regression tests
  pin the rule (`block_at_epoch_boundary_applies_with_
  advanced_epoch`,
  `block_without_epoch_advance_is_rejected_at_the_
  boundary`). The `mine` demo and the rest of this ADR are
  unaffected.
  6. **RPC `node_status` carries `bonded_stake_total`**
     (decimal string, u128 does not fit JSON i64). CLI
     `status` shows it and evaluates both halves of the
     hybrid trigger (ADR-063).
  7. **Test-only overrides are genesis-file `param` lines,
     not env vars.** The earlier plan's debug-gated env-var
     overrides (`SICASH_TEST_EPOCH_BLOCKS`, …) were dropped:
     the genesis file is the explicit, auditable label for
     a test chain, and the params are already parsed and
     validated there. No debug-only code path exists in the
     node for this.
- **Consequences:**
  - Epochs now advance on a live chain; settlement and burn
    run live. The Phase 12 testnet script exercises them
    with short params (epoch 20 blocks, halving interval 5
    epochs).
  - Still open (OPEN_QUESTIONS.md): the PoW block reward
    amount and source; the mining-mode state machine (live
    transition + block production); the Q-16(b) pruning
    interplay; the supply-reconcile follow-ups.

## ADR-089 — PoW block reward: 5/block from the daily pool, PoW phase only (Boss decision, 2026-11-30)

- **Status:** decided by Boss (tap on the options widget,
  2026-11-30 19:45 +07, side chat), following the proposal
  in the same chat. Boss can still correct any value later
  and the correction overrides this ADR.
- **Context:** the PoW block reward amount and source were
  the last undecided B1 item after Phase 12
  (`State::credit_block_reward` takes the amount as a
  caller parameter; no PoW block is produced yet, so no
  issuance exists — ADR-088, OPEN_QUESTIONS.md Phase 12
  open items). Two sources were on the table: (a) a share
  of the daily pool, (b) separate issuance on top of the
  pool. The reward is newly minted SICASH either way:
  there is no fee revenue, no treasury, and no pre-mine;
  the pool is a per-epoch issuance budget and what is not
  earned is not minted.
- **Decision:**
  - **Amount: 5 SICASH per block**, fixed, during the PoW
    phase only.
  - **Source: the daily pool** (ADR-071: 14,384/day,
    halving every 730 epochs, cap 21,000,000). Per epoch
    (1,440 blocks) that is 7,200 to miners and 7,184 left
    for point rewards — a 50/50 split for at most the
    30-day PoW phase.
  - **Stops at the transition.** When the chain flips to
    PoS (S or H, ADR-063), PoW block rewards stop and the
    full pool goes to point rewards.
- **Rationale (as recorded):**
  - The cap holds: total issuance stays inside the decided
    20,996,990. Separate issuance would have broken the
    21M cap and forced ADR-071 and the halving model to be
    re-decided.
  - S is reachable by mining alone: 100,000 / 5 = 20,000
    blocks (~14 days at the 60 s target), so the stake
    trigger is real and H (43,200 blocks) stays a fallback
    rather than the only trigger. At 2/block S would need
    50,000 blocks — past H — and the hybrid trigger would
    be height-only in practice.
  - A solo miner reaches the minimum bond (1,000) in 200
    blocks (~3.3 hours) and becomes a validator.
  - Total PoW issuance is bounded at 5 × 43,200 = 216,000
    (~1% of the cap).
  - Point rewards stay healthy: era-0 reward/point at the
    target rate (10 solutions/epoch) is 7,184 / 10 = 718.4,
    above the 500 burn — coincidentally equal to the era-1
    full-pool reward/point (719.2), so point earners in the
    first month are not worse off than in era 1.
  - Rejected: 10/block (the whole pool — point rewards
    would be zero during the bootstrap); 0 (nobody mines,
    PoW decorative, the validator set never grows by
    mining).
- **Consequences:**
  - Closes the "PoW block reward amount and source" open
    item (OPEN_QUESTIONS.md Phase 12 open items, ADR-088
    consequences). Implementation is Phase 13: wire the
    amount into the mining-mode state machine (the caller
    passes 5 while in PoW mode, 0 after the transition)
    and the live transition.
  - No halving interaction: the PoW phase ends (max 30
    days = 30 epochs) long before the first halving at
    epoch 730, so the block reward never halves.
  - Still open: the PoS validator incentive after the
    transition (new Q-22 — no block reward is defined for
    PoS block production yet); auto-bonded unbonding terms
    (a/b/c); cap persistence; D=1 floor; DAA fallback
    trigger; seed epoch; exact division.

## ADR-090 — Phase 13 mode/state machine: `transition_height` persistence, evaluation point, one-way latch (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 13, implementer
  decision). No mainnet value is decided here — S, H, the
  minimum bond and the cap are Boss decisions from
  ADR-063/080, recorded, not chosen. The trigger rule
  itself (ADR-063/085) is unchanged; this ADR records how
  the live state machine implements it.
- **Context:** Phase 12 left the transition as a pure
  evaluation (`crates/sicash-consensus/src/transition.rs`,
  ADR-085): the engine had no mode field and no persisted
  transition state, so no live transition could happen.
  Phase 13 needs the chain's mode to be a deterministic
  function of replayed state — the same on every node, with
  no wall clock and no separate persistence file — so that
  a node restarting mid-PoW or mid-PoS resumes in the
  correct mode.
- **Decision:**
  1. **`State` carries `transition_height:
     Option<u64>`** — the first PoS height. `None` = not
     transitioned yet. Encoded in `State::encode` as `u64`,
     `u64::MAX` = None, appended at the END (append-only
     rule, after `epoch_length_blocks`). Committed to by
     the state root. Default `None`.
  2. **Genesis parameters plumbed into `State`** (same
     pattern as `epoch_length_blocks`):
     `transition_stake_threshold: u64` (default 100,000)
     and `transition_height_threshold: u64` (default
     43,200). Plumbing: `GenesisParams` (already has both
     fields) → `TestnetGenesis::into_state` → core
     `Genesis` (add the two fields) → `State`.
     **Naming warning:** `GenesisParams.transition_height`
     is the H THRESHOLD (43,200); `State.transition_height`
     is the FIRED height (`Option`). Do not confuse them.
  3. **Evaluation point:** at the start of applying /
     building a block at height `h`, from the PRE-block
     state: if `transition_height` is `None` and
     (`total_bonded >= S` OR `h >= H`) then this height IS
     the transition height — set `transition_height =
     Some(h)` and block `h` is the FIRST PoS block
     (BFT-proposed, no PoW, no reward). If the trigger
     does not fire, block `h` is a PoW block.
  4. **Crossing-block rule (pin in a test):** a block
     whose own reward or Bond tx pushes bonded over S does
     NOT itself trigger the transition; the NEXT height
     does. The crossing block is the last PoW block.
  5. **One-way latch:** once `transition_height` is
     `Some`, it is never cleared, even if bonded later
     falls below S (unbonding). All heights `>=
     transition_height` are PoS.
  6. **The derived-state concept is realized WITHOUT a
     `State::transition_state_at` method — that method was
     named in the first draft and was NEVER implemented.**
     What exists: the core predicate
     `State::transition_fires_at(height)` (pure, from the
     pre-block state), the latched `State.transition_height`
     field, and the consensus `TransitionState` enum +
     `evaluate_transition_from` /
     `evaluate_transition_from_thresholds`
     (`transition.rs`). The mode at a height is derived by
     `Engine::mode_for_height` (consensus), `mode_at_height`
     (node) and `State::transition_fires_at` (core) — one
     derivation, three call sites (see the revision note
     below). A cross-crate consistency test MUST pin that
     core and consensus agree.
  7. **New core API (exact names):**
     - `payout::POW_BLOCK_REWARD: u64 = 5` (ADR-089).
     - `State::evaluate_transition_for_height(&mut self,
       height: u64) -> bool` — evaluates the trigger from
       the pre-block state, sets `transition_height` if it
       fires, returns `true` iff this height is PoS.
       Called by BOTH `apply_block` and `build_block`
       (same helper, no drift).
     - `State::block_reward_for_height(&self, height: u64)
       -> u64` — 5 if this height is a PoW block, 0 if
       PoS. **ORDER: call AFTER
       `evaluate_transition_for_height`.**
     - `State::pow_blocks_in_epoch(&self, epoch: u64) ->
       u64` — count of heights `h` in the epoch with `h <
       transition_height.unwrap_or(u64::MAX)`.
     - `State::transition_fires_at(&self, height: u64) ->
       bool` — the pure predicate (for the consistency
       test).
  8. **`minimum_bond` stays the `payout::MINIMUM_BOND`
     const (1,000).** Do NOT plumb it as a parameter
     (scope control).
- **Rationale:**
  - The mode at height `h` is a pure function of the
    state after height `h-1` plus `h` — replaying
    `chain.log` rebuilds it, so mode survives restart
    with no separate persistence file and no divergence
    between nodes (ADR-088 lesson: one helper, called by
    both paths, or the proposer and the validators drift).
  - Evaluating from the PRE-block state is what makes the
    crossing-block rule deterministic: the trigger sees
    only settled bonded stake, never the block being
    built. A block that crosses S is still a PoW block and
    still earns its 5 — the miner is paid for the work
    that crossed the line.
  - The latch is the ADR-063 one-way rule made live:
    unbonding after the transition cannot drag the chain
    back into PoW, where there would be no designated
    proposer and no mining loop to resume from.
- **Revision (final pass, 2026-11-30) — one mode
  derivation, from the STATE's thresholds (integration
  fix, coordinator):** `Engine::mode_for_height` now
  derives the mode via the new
  `evaluate_transition_from_thresholds(previous,
  total_bonded, height, stake_threshold,
  height_threshold)` in
  `crates/sicash-consensus/src/transition.rs`, passing the
  state's own genesis-plumbed thresholds. The old
  constants version `evaluate_transition_from` delegates
  to it with S = 100,000 / H = 43,200. The same
  derivation is shared by the engine
  (`mode_for_height`), the node (`mode_at_height` in
  `sicash-node`) and the core
  (`State::transition_fires_at`). The pre-fix divergence:
  deriving from the decided constants made a test chain
  (e.g. the Phase 13 testnet's S = 100 / H = 200) fire in
  the core but not in the engine. Pinned by
  `core_and_consensus_transition_agree`'s custom-threshold
  case (S = 100 / H = 200: `Transitioned` at h = 11 on
  the stake arm, at h = 200 on the height arm,
  `PowMining` at h = 199).
- **Revision (final pass, 2026-11-30) — landed order is
  evaluate → advance:** `apply_block` evaluates the
  transition from the pre-block state FIRST
  (`evaluate_transition_for_height`), THEN advances the
  epoch (`advance_to_height`), then applies txs, then
  credits the reward — and `build_block_parts` (node),
  the core `build_block` test helper and the bridge
  `build_block_at_as` mirror that order exactly. The
  design contract §6 said advance → evaluate; the landed
  order is the reverse. Behaviorally equivalent: the
  epoch advance never touches bonded stake, so the
  trigger sees the same bonded total either way. This ADR
  records the landed order, not the contract's.
- **Consequences:**
  - `transition_height` is committed to by the state
    root: a node that disagrees about the transition
    height disagrees about the state root, and the split
    is visible, not silent.
  - Open, carried forward: cap persistence (ADR-093);
    Q-22 (no PoS block reward); the "too few bonds at
    the transition" case (PROTOCOL_SPEC §16.6); the
    voting-set admission observation (ADR-093).

## ADR-091 — Phase 13 block header change: `proposer_pubkey` (196 → 228 bytes) — BREAKING, fresh chain required (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 13, implementer
  decision). This is a breaking wire/state change, recorded
  as such — not a Boss value decision.
- **Context:** `State::credit_block_reward` needs the
  miner's pubkey to create the `ValidatorRecord` on first
  credit (ADR-064 auto-bonding: the miner becomes a
  validator with no bond tx). The pubkey must be
  recoverable from the block alone — replay has no network
  sender to ask. Today the header carries only the
  proposer's address (`proposer`), which cannot be reversed
  into a pubkey.
- **Decision:**
  1. Add `pub proposer_pubkey: [u8; 32]` to `BlockHeader`,
     after `proposer`, before `nonce`. Header length
     **196 → 228 bytes**. Update `encode` /
     `decode_from` / `encode_without_nonce` /
     `BLOCK_HEADER_LEN`, and fix every fixture/test that
     builds a header (the Phase 12 networking test
     fixture, sim tests, etc.).
  2. The pubkey IS in the PoW input
     (`encode_without_nonce`): it binds the miner's
     identity into the solution, so a solution cannot be
     replayed under a different miner's identity.
- **Rationale:**
  - Address-only headers were sufficient while blocks
    were BFT-proposed by known validators; they are not
    sufficient once an arbitrary miner can propose a PoW
    block and must be credited as a validator from the
    block alone.
  - Putting the pubkey in the PoW input (rather than
    beside it) costs nothing and closes the
    solution-reuse hole at the same time.
- **Consequences — BREAKING:**
  - **A chain on this binary needs a fresh launch** (like
    Phase 12). Headers, state roots and block hashes from
    any earlier binary are incompatible.
  - **The live Part C chain (chain id
    `6001401926297059331`, bootstrap 147.5.119.52:9333)
    is NOT compatible with this binary and is NOT
    touched.** Phase 13 work is local only; the Part C
    chain keeps running on the Phase 12 binary until a
    Boss-ordered relaunch.
  - The 32-byte cost per header is permanent wire/state
    overhead; no second identity field may be added
    without a new ADR.

## ADR-092 — Phase 13 reward wiring: 5 in PoW / 0 after, per-epoch split, supply accounting (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 13, implementer
  decision). Amount and source are Boss-decided (ADR-089:
  5/block from the daily pool, PoW phase only); this ADR
  records only the wiring.
- **Context:** ADR-089 decided the amount and source, but
  `State::credit_block_reward` still takes the amount as a
  caller parameter and no PoW block is produced, so no
  issuance exists. The wiring must also keep the per-epoch
  pool whole: the pool is a per-epoch issuance budget
  (ADR-071), and what is not earned is not minted
  (ADR-089) — so the point pool for an epoch is the daily
  pool MINUS what PoW mining took from it.
- **Decision:**
  1. **`payout::POW_BLOCK_REWARD: u64 = 5`.** The caller
     passes 5 while in PoW mode, 0 after the transition
     (`State::block_reward_for_height`, ADR-090 — call
     AFTER `evaluate_transition_for_height`, or the
     transition block itself would be paid).
  2. **Per-epoch split (the ADR-089 split, derived — no
     extra state):** in `settle_epoch_rewards`, the point
     pool for epoch `e` is `daily_pool(e) -
     POW_BLOCK_REWARD * pow_blocks_in_epoch(e)`
     (saturating at 0), THEN distributed as today
     (ADR-082: floor pro-rata + leftover to the lowest
     addresses). A full PoW epoch (1,440 blocks) splits
     7,200 to miners + 7,184 to points; a transition
     epoch splits by its actual PoW-block count; a pure
     PoS epoch pays the full pool to points.
  3. **Supply accounting:** PoW rewards credit BONDED
     stake only (ADR-064), so they land in the `bonded`
     term of the supply equation (`genesis_total =
     balances + bonded + unbonding + burns +
     bridge_locked + slashed_total`, ADR-060/086). The
     reconcile check closes with no new term: the pool
     minus the PoW take is exactly what settlement pays.
     Total PoW issuance is bounded at 5 × 43,200 =
     216,000 (~1% of the cap), and the cap holds
     (ADR-089).
  4. **Zero reward is a no-op BEFORE pubkey validation
     (W1, landed):** `State::credit_block_reward` returns
     `Ok(false)` immediately when the reward is 0, before
     checking that the pubkey derives to the miner — so a
     PoS block (reward 0) with a zero `proposer_pubkey`
     applies. A positive reward still requires the pubkey
     to derive to the miner (`PubkeyAddressMismatch`
     otherwise). The 0 is still called explicitly from
     `apply_block` (not skipped) so the mode stays visible
     in the code.
- **Rationale:**
  - Saturating at 0 is belt-and-braces: at protocol
    values the PoW take can never exceed the pool (a
    full epoch is 7,200 of 14,384), but a test genesis
    with a short epoch or a small pool must not underflow
    the point pool into a panic or a wrap.
  - Deriving the split from `pow_blocks_in_epoch`
    (which reads `transition_height`) instead of storing
    a per-epoch PoW count keeps settlement a pure
    function of replayed state — no second ledger to
    diverge.
- **Consequences:**
  - No halving interaction: the PoW phase ends (max 30
    days = 30 epochs) long before the first halving at
    epoch 730, so the block reward never halves
    (ADR-089).
  - The transition epoch's point pool is smaller than a
    full PoS epoch's by exactly 5 per PoW block in it —
    the Phase 13 testnet (M3) pins this exactly
    (epoch-0 point pool = 14,384 − 5×12 = 14,324 under
    the test params).
  - Open, carried forward: Q-22 (no PoS block reward
    added — after the transition the full pool goes to
    point rewards and validators earn only via point
    rewards if they also do work).
  - **Supply-reconcile evidence (Phase 13 testnet, M3,
    final pass):** `scripts/phase13-testnet.sh` asserts
    the reconcile excess equals `settled_mints +
    block_rewards_total` exactly — 57,536 == 57,476 + 60
    in the passing run (settled point mints 57,476, PoW
    block rewards 60, total burn 3,000). The supply
    equation itself still does NOT close as-is (the
    excess is the issuance the equation has no term
    for); a cumulative-issuance ledger in state remains
    the follow-up (open item).

## ADR-093 — Phase 13 live transition: capped initial set, engine PoW proposal rule, sync trusts finality (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 13, implementer
  decision). No mainnet value is decided here; the trigger
  (ADR-063/080/085) and the cap (100, ADR-080) are
  Boss-decided, recorded, not chosen.
- **Context:** With the state machine (ADR-090) the engine
  must know, per height, whether it is in PoW mode (any
  miner may propose) or PoS mode (only the designated
  proposer), and the node must select the right validator
  set at the transition. Sync must also decide what it
  re-verifies: re-running RandomX on every synced block
  would make catch-up pay the full mining cost of history.
- **Decision:**
  1. **PoW proposal rule:** in PoW mode at height `h`, a
     proposal is acceptable from ANY proposer whose block
     carries a valid PoW solution. The
     designated-proposer check is SKIPPED in PoW mode
     (all rounds — a mined proposal is acceptable at
     whatever round the engine is on; rounds still
     advance on the 2 s timeout, unchanged).
  2. **PoW validity** (checked in
     `validate_proposal_block` or an equivalent path, on
     receipt — never trust an unverified proposal):
     (a) `header.target == expected DAA target` for this
     height (the shared §4 function:
     `block_daa::pow_target_for_height`, ASERT primary);
     (b) `PowVerifier::for_height(h).verify(
     header.encode_without_nonce(), nonce, target)` is
     true (light verifier — fast; full mode is NOT used
     for validation).
  3. **PoS mode:** the existing designated-proposer rule
     is UNCHANGED, and a proposal with `nonce != 0` or
     `target != [0xFF; 32]` is rejected (mode-mismatch).
  4. **Validator-set selection helper** (in consensus):
     `validator_set_for_height(state: &State, height: u64)
     -> ValidatorSet` — if the trigger fires at `height`
     (from the pre-block state) OR the state already
     transitioned → `initial_validator_set(records)`
     (capped top-100, ADR-085); else
     `ValidatorSet::from_state(state)`. The node calls
     this in `apply_block_and_advance` (the single funnel:
     replay + live) and at `open()`.
  5. **Sync trusts finality:** `sync_finalized` /
     `adopt_finalized` do NOT re-verify PoW. A finalized
     block carries a 2/3 finality proof from validators
     who verified the proposal. The state transition is
     deterministic and still re-checked — `apply_block`
     re-applies every tx — only the RandomX work itself
     is trusted via finality.
  6. **DAA target (shared function, ONE definition):**
     `block_daa::pow_target_for_height(genesis_timestamp:
     i64, parent: &BlockHeader) -> [u8; 32]`, from
     `target_from_difficulty(asert_next_difficulty(
     genesis_timestamp, parent.height,
     parent.timestamp))`. Height 0 always uses target
     `[0xFF; 32]` (max); ASERT applies from height 1.
     The miner (ADR-094) and the proposal validator MUST
     use this one function; the engine never invents its
     own target — the node computes the expected target
     for the current height from finalized history and
     supplies it to the engine.
- **Rationale:**
  - Skipping the designated-proposer check in PoW mode is
    forced: in PoW mode there is no designated proposer —
    the miner IS the proposer, and which miner finds the
    solution first is unknowable in advance. The 2 s
    round timeout still bounds a height (ADR-085's
    round-advance behaviour is unchanged).
  - Trusting finality for PoW work (but not for state) is
    the same trust already placed in finality for tx
    validity: a 2/3 quorum of validators verified the
    proposal before finalizing it. Re-verifying RandomX
    on sync would make a new node redo every hash of
    history for no additional safety — the work is
    already attested, and the resulting state is still
    re-derived and checked against the state root.
  - Selecting the capped set at the firing height (not
    one height later) is what makes the first PoS block
    BFT-proposable at all: the transition block itself
    needs its validator set, and it is the capped initial
    set.
- **Consequences:**
  - **Cap persistence: OPEN, not decided — and the
    LANDED behaviour is NOT "cap at the transition
    only".** `validator_set_for_height` returns the
    capped top-100 at EVERY height `>= transition_height`
    (the contract's literal rule); that is identical to
    `from_state` whenever at most 100 validators are
    bonded, so the difference only shows past 100 bonded
    validators. Whether the cap should persist long-term
    or later heights should re-admit via `from_state`
    remains undecided. Pinned by
    `validator_set_for_height_stays_capped_after_transition`
    (150 bonded records: height 10 still returns the
    capped top-100, not the uncapped 150).
  - **Admission observation (pre-existing, NOT changed):
    `ValidatorRecord::status()` is `Bonded` iff
    `bonded_stake > 0` — ANY positive bonded stake admits
    a record to the voting set, not just `>= MINIMUM_BOND`
    (1,000). So a miner joins the voting set with power 5
    after their first block.** The "active validator at
    1,000" rule and the voting-set admission rule are
    different thresholds; do not silently change
    admission.
  - **PoW-proposal race / multi-miner deadlock note
    (W3):** with D≈1 every miner finds a solution in ~1
    hash, so simultaneous miners fork every height; worse,
    2 simultaneous miners can DEADLOCK finality at trivial
    difficulty — each prevotes its own block, no polka
    forms, and the height never finalizes. The single-miner
    Phase 13 testnet avoids it (node 0 mines, nodes 1–3
    `--no-mine`); at real difficulty collisions are rare.
    The deadlock is an observed behaviour at trivial
    difficulty, not a fixed bug — no fix is recorded here.
  - Open, carried forward: D=1 floor (no-floor behaviour
    kept, ADR-084); DAA fallback trigger (HOOK comment
    only where the target is chosen — do NOT implement
    switching); seed epoch 2,048 PROVISIONAL (ADR-087);
    exact-division target (power-of-two kept, ADR-083);
    the "too few bonds at the transition" case
    (PROTOCOL_SPEC §16.6).

## ADR-094 — Phase 13 mining loop: `run` mines by default, `--no-mine`, `mine` CLI stays a demo (implementer decision, 2026-11-30)

- **Status:** accepted (2026-11-30, Phase 13, implementer
  decision). No mainnet value is decided here.
- **Context:** Phase 12's `mine` CLI is a demo (one
  solution, never submitted — ADR-087, amended into
  ADR-081) and the node has no block-production path. A
  live PoW phase needs the node itself to mine: prepare a
  header, grind RandomX, and propose the solution through
  the engine — while staying a validator (voting) when
  mining is off, and handing over cleanly to BFT at the
  transition.
- **Decision:**
  1. **Mining is ON by default in PoW mode; `run
     --no-mine` disables it** (the node still
     validates/votes). `--mine` explicitly enables it.
  2. **Main loop prepares a mining JOB when:** mode is
     PoW at the current height, mining enabled, no active
     job for the current tip. Job = header template
     (height, prev_hash, tx_root + state_root from a
     mempool snapshot with the reward credit applied via
     the §2 helpers, timestamp `now`, DAA target from the
     shared function (ADR-093), proposer = my address,
     proposer_pubkey = my pubkey) + the exact tx list.
  3. **A background miner thread grinds RandomX** (light
     mode, `PowMiner::for_height_light`, chunked nonces —
     check job currency between chunks; a light hash
     costs ~130 ms on this VM) and sends solutions to the
     main loop on a channel. The main loop verifies the
     job is still current (same height/tip), rebuilds the
     block from the job's tx list (deterministic — same
     roots), sets the nonce, and proposes at the engine's
     current round. **RandomX cache init is slow, not
     ~1 s:** `Engine::warm_pow_verifier` builds the light
     verifier's cache at `open()`, before the consensus
     loop starts, so the first proposal validation does
     not block the loop mid-round. Observed on this VM:
     ~30–48 s under load; ~6.7 s CPU in a quiet
     single-node run. (The `~1 s` figure in the
     engine's `pow_verifier_for` doc comment is stale
     against these observations.)
  4. **`build_block_parts` mirrors `apply_block` EXACTLY**
     (ADR-088 lesson): `evaluate_transition_for_height`
     → `advance_to_height` → mempool txs → reward credit
     with the real pubkey → header fields (`nonce`/`target`
     from the mined solution in PoW mode; `nonce: 0,
     target: [0xFF; 32]` in PoS mode as today). Both the
     node's PoS path (`build_block`) and its PoW path
     (`build_block_from_job`, which rebuilds from the
     job's tx list) go through `build_block_parts` — the
     same §2 helpers as `apply_block`, no second
     implementation. (The first draft of this item listed
     the order as advance → evaluate; the LANDED order is
     evaluate → advance — see ADR-090's revision note.
     Behaviorally equivalent: the epoch advance never
     touches bonded stake.)
  5. **`mine` CLI stays a DEMO** (one solution, never
     submits — submitting from a separate process would
     race the node's own mining). Say so in the code
     comment + docs; do not rewire it.
  6. **Status/RPC:** `node_status` carries the mode +
     transition height + block reward for the current
     height (5/0); CLI `status` shows them in plain text.
     `health` unchanged.
  7. **Restart:** mode derives from
     `State.transition_height` (replayed from `chain.log`)
     — no separate persistence file. Restart is tested in
     PoW mode and in PoS mode (Phase 13 testnet, M4).
  8. **One job per height (W3):** the mining job stays
     FIXED across rounds at one height — only the
     consensus round on the Proposal moves. A fresh job
     every round stranded locks: a locked hash that is
     never re-proposed can never finalize
     (`finalize_by_hash` only finalizes the CURRENT
     proposal), and the height livelocked (observed: 29
     rounds, 0 finality). The job is replaced only when
     the tip advances (or the proposal is rejected).
  9. **`propose_round()` (W3):** a PoW proposal goes at
     max(own round, highest round seen from a peer),
     capped at own round + 64. A node whose main loop
     stalled (e.g. first RandomX verifier init, tens of
     seconds) falls many rounds behind its peers; a
     proposal for a past round is rejected by every peer,
     so proposing at the network's round is what lets a
     lagging miner rejoin. The +64 cap bounds how far an
     unauthenticated peer round claim can push the u32
     round counter.
  10. **Mining-job timestamp is fixed at preparation
      (W3, known limitation):** the job template's
      timestamp is set when the job is prepared and reused
      by the rebuilt block. If a height lasts past MTP,
      the block fails the timestamp rule and needs a fresh
      job — unhandled, and unreachable at ~1 block/s.
- **Rationale:**
  - Default-on mining is what makes the S trigger real:
    a node that joins the network mines, earns 5/block,
    and drives bonded stake toward S (ADR-089) without
    operator action. Default-off would leave the PoW
    phase dependent on operators discovering a flag.
  - Chunked nonces with a currency check between chunks
    is what keeps a ~130 ms light hash from becoming a
    stale-block machine: a solution for a superseded tip
    is discarded, never proposed.
  - Rebuilding the block deterministically from the job's
    tx list (instead of trusting the thread's header)
    means the proposed block's roots are exactly the
    roots the state machine computed — the ADR-088
    split-chain lesson applied to the mining path.
- **Consequences:**
  - A node run with `--no-mine` in PoW mode still
    validates proposals and votes; it simply does not
    propose mined blocks.
  - The `mine` demo and the node's miner share the
    RandomX light path but never interact; the demo
    remains safe to run against a live node because it
    only reads the RPC and computes locally.
  - Open, carried forward: Q-22 (no PoS block reward —
    after the transition the miner thread is idle and
    validators earn only via point rewards if they also
    do work).
  - **Implementation note — `RealNode` is not `Send`
    (W3):** the engine holds a raw-pointer RandomX
    verifier, so the node cannot move to a spawned thread
    (test nodes run on the test thread). A consequence,
    not a bug — no fix is recorded here.
  - **OPEN observation — run-5 slow-start stall (final
    pass, NOT a known bug, NOT fixed):** one 4-node run
    stalled at height 0 for the full 600 s budget with
    miner threads idle after ~6.7 s CPU (cache build +
    first solve); cause undetermined. NOT reproduced on
    the immediate re-run (height 133 at 75 s, full PASS).
    Likely a slow-start flake under contention — unproven.
    Recorded as an open observation only.
  - **Verification evidence (final pass,
    2026-11-30):** `cargo test --workspace --release
    --jobs 1` = 525 passed / 0 failed / 1 ignored
    (baseline at e56c885 was 492/0/1); `cargo test -p
    sicash-consensus --release` = 93/0 (incl. the
    custom-threshold pins); `cargo test -p sicash-core` =
    239/0. End-to-end: `scripts/phase13-testnet.sh`
    EXIT=0 — 4 nodes, chain id `0x5349434153480013`,
    test params epoch 60 / halving 730 / S = 100 /
    H = 200, genesis stake 10×4 (total 40); final height
    361, all nodes agree on state root
    `fc8071cff5032614923a66a8de46bf28e628959a0439b4a15a9e1fc1008e82fc`;
    live M2 capture at height 20: bonded total 100, mode
    pos, transition_height 12, block_reward 0; headers:
    12 PoW-form (target == DAA target), 349 PoS-form;
    M3 balances EXACT (agent0 47,371; agent1 9,105); M4
    restarted node 3 resumes in PoS mode at the same root
    and height. Full log:
    `~/workspace/goals/sicash-agent-native-chain-design/phase13-testnet-run.log`.

## ASSUMPTION (Phase 13, NOT a decision) — Auto-bonded unbonding terms = default (a)

- **Status: ASSUMPTION, not a decision.** Phase 13
  implements against this assumption because the mining
  loop and the live transition need SOME unbonding
  behaviour for auto-bonded stake, and (a) is the existing
  path. It is recorded here PROMINENTLY so no future
  reader mistakes it for a Boss decision. **It needs a
  Boss decision (ADR, not code) to become a decision.**
- **Assumption (a) — default:** auto-bonded stake unbonds
  through the EXISTING `State::unbond` path (2-epoch
  delay, ADR-079), no special lockup. An auto-bonded miner
  unbonds exactly like a voluntary bond: request, wait 2
  epochs, withdraw. Nothing in Phase 13 distinguishes
  auto-bonded stake from voluntarily bonded stake at
  unbond time.
- **What (b) would change:** (b) locked until the
  transition — auto-bonded stake could not unbond before
  `transition_height` is set. This would strengthen S
  (bonded stake could only grow during the PoW phase, so
  the stake trigger could not be slowed or stalled by
  early unbonding) but would reduce flexibility (a miner
  who changes their mind before the transition cannot exit)
  and would need a new state rule distinguishing
  auto-bonded from voluntary stake at unbond time.
- **What (c) would change:** (c) unbondable with a penalty
  or a longer delay — auto-bonded stake could unbond
  before the transition but at a cost (a slash/penalty on
  the unbonded amount, or a delay longer than 2 epochs).
  This would partially strengthen S while keeping an exit,
  but would need a penalty amount (or delay) decided, a
  rule for where the penalty goes (burn? pool? nobody?),
  and the same auto-bonded/voluntary distinction as (b).
- **Consequence of assuming (a):** under (a), unbonding
  during the PoW phase reduces the bonded total and can
  slow or stall the S trigger (ADR-085 already notes this);
  H (43,200) remains the hard fallback, and the one-way
  latch (ADR-090) protects a transition that has already
  fired. If Boss later picks (b) or (c), the unbond path
  gains a branch and the S-trigger dynamics change — the
  mining loop, the reward wiring and the transition
  evaluation themselves do not.
- **Verified against the landed code (final pass,
  2026-11-30):** `State::credit_block_reward` creates an
  ordinary `ValidatorRecord` for a first-time miner (no
  auto-bonded marker), and `State::unbond` has no
  auto-bonded branch — the assumption above is what the
  code actually does. No code change is needed if Boss
  later picks (a); (b) or (c) would need the new
  distinction described above.

---

## ADR-095 — Miner-idle deadlock fix (implementer decision, 2026-12-01)

- **Status:** accepted (2026-12-01, Phase D worker W0, implementer decision). Node-local scheduling only; no consensus, block-format, or DAA change.
- **Context:** Part D live stall, 2026-12-01, height 179, 11+ min. Both nodes healthy, no errors, no "own proposal rejected" in either log. Decisive measurement: BOTH miner threads at 0 CPU ticks over a 5–10 s sample (VM node `sicash-miner` TID 8089: 18557 → 18557 in 10 s; bootstrap TID 36827: 31558 → 31558 in 5 s). The miners were BLOCKED waiting for a job, not starved of cycles (host load 0.20, 389 MB free). The "CPU throttling" hypothesis for the earlier stall is NOT supported by this evidence. Recovery proven live: restart the VM node only — height 179 → 181 within 15 s, → 189 in ~75 s, → 196 with both nodes agreeing on root `c623d005…`; miner back to ~93% of a core. The bootstrap's miner stayed idle (same deadlock) — the VM node's miner alone produced blocks and the bootstrap voted/finalized them. Production DAA target at the stall was D=256; a demo `mine` at that target found a solution in 9.5 s (~24 H/s single-threaded). Hashrate was fine — the miners simply were not running.
- **Mechanism:** `miner_thread` (`node.rs`): after finding a solution it sends it on the channel and blocks on `job_rx.recv()` for the next job. `maybe_prepare_mining_job` (main loop, every tick): returns early — no new job — while `self.mining_job` still holds a job for the current height with the same `prev_hash`. So: miner solves → solution proposed → block does not finalize promptly → height never advances → no new job is ever sent → miner idles forever. A liveness deadlock. Both miners hit it at the same height (both had solved a job for 179).
- **Decision:** re-prepare the job on a timer while the height is unchanged, keyed on tracked miner-idle state. New tracked state: `RealNode::miner_idle_since: Option<Instant>` — "the miner thread holds no job, since this instant". Set when the main loop drains a `MinerEvent::Solved` for the current job, or a `MinerEvent::Idle` for the current job. New channel event: `MinerEvent::{Solved(MinedSolution), Idle { job_id }}` replaces the bare `MinedSolution` on the miner→main channel. `Idle` is sent when the miner drops a job WITHOUT a solution (RandomX init failure, or a mining error) — the same idle shape with a different trigger, previously unobservable to the main loop and equally deadlocking. The `job_id` on `Idle` (and the existing id check on `Solved` via `solution_is_current`) is load-bearing: a stale event arriving after its job was replaced must NEVER mark the miner idle, or the main loop would retire a job the miner is still grinding. New constant: `MINER_IDLE_REJOB_DELAY = 30 s`. `maybe_prepare_mining_job`: when the active job is for the current height/prev_hash AND the miner has been idle on it longer than the delay, retire the stale job (`mining_job = None`, `pending_solution = None`) and fall through to prepare a fresh job for the SAME height. While the grace runs, the old block keeps being re-proposed every round (ADR-014 honoured while it can still finalize); only after many rounds with no finality is it abandoned. The fresh job is proposed in a LATER round, never the same round: `proposed_round` is NOT reset on retirement, preserving one proposal per round per proposer (no equivocation-shaped behaviour). The miner's `Stop` path is unchanged (no `Idle` is sent on `Stop`), and the tip-advance path still clears the job and sends `Stop`.
- **Why 30 s:** `ROUND_TIMEOUT` is 2 s; a healthy block finalizes within a few rounds (≤ ~5 s). 30 s is ~15 rounds of re-proposal — far beyond any healthy finalization, yet far below the 11-min observed stall and the >10 min watchdog threshold. Retiring earlier would churn jobs on slow-but-healthy heights; retiring later just lengthens the stall. Even if a healthy block were retired at 30 s, the consequence is only a fresh proposal (new timestamp) — progress, not a correctness violation.
- **Why retiring is safe under ADR-014:** during the 30 s grace the value stays fixed and is re-proposed every round — ADR-014 is honoured for as long as the block has any realistic chance to finalize. A quorum lock on the old block would have finalized it: a lock needs 2/3 prevotes, and the lockers then precommit the locked value, which is itself a quorum. A block unfinalized after ~15 rounds has no quorum lock; abandoning it strands nothing. This is also what the live restart did, and the chain moved.
- **Alternatives considered:**
  - *Clear `self.mining_job` as soon as its solution is sent:* breaks the re-proposal path — `act()` rebuilds the block from `self.mining_job` every round, so clearing it on solution arrival would leave the pending solution unproposable (at most one proposal, strictly worse for finalization).
  - *Re-issue the SAME job (same header bytes):* the miner would deterministically find the same nonce again — busywork that produces nothing proposable.
  - *Keep the old block as the proposed value while the miner grinds fresh jobs "speculatively":* the fresh solutions could never be proposed without abandoning the old value, so the chain would stay stuck.
  - *Timer-only, without tracking miner-idle state:* job age alone cannot distinguish "miner grinding" from "miner idle after init failure". Retiring on age would discard healthy in-progress work (at high D a solve takes longer than any reasonable grace).
- **Consequences:** after solving, the miner idles at most ~30 s (plus solve time) before a fresh job arrives; the chain keeps receiving fresh proposals until one finalizes — the restart recovery, automated, without a restart. The watchdog's >10 min restart remains as a backstop, but should no longer fire for this cause. `MINER_IDLE_REJOB_DELAY = 30 s` is a judgment value; Boss may revise it. The mechanism does not depend on the exact number.
- **Open:** the consensus-layer question of WHY the two live proposals split votes for 11 min (two competing blocks for 179, neither reaching quorum) is not answered by this fix and not in W0's scope. If it recurs, it needs a consensus-side look (vote-split / lock behaviour under competing proposers), not a miner-side one. Q-22 and the unbonding terms are explicitly NOT decided here.
- **Verification:** regression test `solved_unfinalized_job_is_reprepared_after_idle_grace` (`node.rs` tests module) — genesis with TWO equal validators (10 + 10) but only this node running: its block can never reach a prevote quorum (10 of 20 < 14), so the proposal is accepted and re-proposed but finality never comes — the live stall's shape at the scheduler layer. Asserts: no fresh job before the grace (ADR-014 window preserved); after aging `miner_idle_since` past the grace, a fresh job for the SAME height is prepared, stale job + solution retired, miner grinds it, and the fresh block is proposed at the next round while the stale round-0 block is never proposed again. PASS (release, 14.75 s). Sensitivity check (isolated checkout of HEAD 457dd77 + only this item's 17 diff hunks): the regression test PASSES with the fix and FAILS with the fix neutered (`idle_stale = false`) — i.e. the test detects exactly the deadlock (no fresh job ever). `mine` 4 PASS; `restart_in_pos_mode_keeps_transition_height` 1 PASS. No local testnet run: `scripts/phase13-testnet.sh` is single-miner by design (only node 0 mines), so it cannot reproduce the two-proposer stall shape, and the stall is timing-dependent (both miners solving for the same height near-simultaneously, once in ~179 blocks) and NOT reliably reproducible on a local testnet. The regression test is the reproducible evidence; the mining end-to-end test (`mined_blocks_finalize_and_restart_in_pow_mode`, passing) is the live-mining smoke check.
- **Full record:** `docs/phase-d/w0-miner/adr-miner-idle-fix.md`.

---

## ADR-096 — Fork tooling: `export-state`, fork-genesis builder, `verify-fork-genesis` (G4) (implementer decision, 2026-12-01)

- **Status:** accepted (2026-12-01, Phase D worker W1, implementer decision). No mainnet value is decided here. Closes gap G4 (Phase 11). Numbered ADR-096 by the coordinator at integration (written as ADR-095; W3 had also claimed 095 provisionally for Q-09, which became ADR-098).
- **Context:** ADR-056 decides recovery as a community-coordinated fork: operators agree out-of-band on a fixed binary (a new protocol version), "restart from an agreed height and state, and re-launch". The Phase 11 recovery exercise exercised everything around that sentence — wrong-chain rejection, partition stall + heal by sync, wrong-version rejection — but NOT the sentence itself, because it was not executable: no command exported the state at an agreed height, no command built a fork genesis from exported state (`scripts/make-public-genesis.sh` builds from operator-supplied pubkeys/funds, not from state), and no command verified the agreed state offline. The gap draft (`docs/phase11/e/adr-drafts/draft-fork-tooling-gap.md`) proposed the three commands; this ADR specifies and builds them. No consensus change is implied: the tooling is operator-side.
- **Decision:**
  1. **`export-state --datadir <path> --height <n> --out <file>`** (`crates/sicash-node/src/fork.rs`, `export_state_at`): replays the node's `chain.log` onto its genesis state exactly the way `RealNode::replay` does — same `State::apply_block` path, same evidence slashes in the same order, each evidence key at most once — and writes a snapshot of the state at height `n`. The height must be finalized (`chain.log` holds finalized blocks only) and present in the log (`0..=tip`); a height beyond the tip is an error that prints the tip. The node MUST be stopped first: there is no lock file, and exporting from a live node can read a log mid-append. A torn tail in the log is an error, not a silent truncation — the operator re-runs export after the node re-syncs those heights.
  2. **Snapshot format** (`sicash-fork-snapshot/1`, line-based like the genesis file): `format`, `source_chain_id`, `source_height`, 11 `param` lines (source genesis params), `state_root` (SHA-256 of the `state` bytes), `state` (hex). The snapshot carries the FULL canonical state encoding (`State::encode`, PROTOCOL_SPEC.md §2.5 as implemented), not a `fund`/`validator` subset. Only the full encoding rebuilds to the same state root: a fund/validator-only genesis silently drops nonces, points, claims, tasks, burns, and the bridge ledger, and the fork would start from a different root with replayable transactions (a reset nonce re-admits already-applied transactions). The chain id is NOT part of the state encoding, so the same bytes rebuild to the same root under the new chain id — that is what makes `verify` a meaningful equality check across the fork boundary. The snapshot also carries the source chain's 11 genesis parameters, so the parameters the state does NOT carry (minimum bond, validator cap, burn, windows) survive the fork unchanged.
  3. **`make-fork-genesis --snapshot <file> --chain-id <n> --out <file>`:** builds a fork genesis from the snapshot under a NEW chain id. Refuses a new chain id equal to the source id or zero — a fork that reuses the old chain id is a silent split of the old chain, not a fork (ADR-056: a chain is identified by its genesis). Refuses a snapshot whose recorded `state_root` does not match SHA-256 of its `state` bytes, or whose bytes do not round-trip through decode + re-encode (non-canonical bytes are rejected, never trusted). The new protocol version is NOT stamped in the file: the version is carried by the fixed binary the fork announcement names (ADR-056); the genesis carries the state, the binary carries the rules.
  4. **Fork-genesis form: a `snapshot <hex>` line in the genesis file** (`crates/sicash-node/src/genesis.rs`). When present, `fund`/`validator` lines MUST be absent (the snapshot already holds every balance and bond — mixing the two would be ambiguous; parse is an error), and `TestnetGenesis::into_state` restores the decoded state instead of funding + bonding. The four state-carried parameters (epoch length, halving interval, initial pool, transition thresholds S/H) are cross-checked against the file's `param` lines; a mismatch is an error, never silently resolved in either direction. The fork chain restarts height numbering at 0 with the exported state as its genesis state; the source height is recorded in the snapshot header for audit only.
  5. **`verify-fork-genesis --genesis <file> --state-root <hex> [--snapshot <file>]`:** checks the genesis builds to exactly the agreed state root, and (with `--snapshot`) that it carries exactly that snapshot's state bytes and that the snapshot's recorded root matches the expected root. Prints PASS on success; any mismatch names expected vs got and exits failure. This is the check operators run on each other's artifacts before restarting — two operators who agree on (height H, root R) can each verify the same genesis file offline, with no node running.
  6. **Decoder** (`fork::decode_state`): the exact inverse of `State::encode`, field for field, reusing core's existing decoders where they exist (`ValidatorRecord::decode_from`, `BridgeLedger::decode_from`, `TaskSpec::decode_from`, `sicash_core::modules::decode_task_record`'s streaming form for tasks) and mirroring `ClaimRecord::encode` field for field for claims (core has no claim decoder — state is rebuilt by replay, never by loading serialized state). Trailing bytes are an error. The decoder tracks `State::encode`'s append-only rule: a later phase that appends a field must extend this decoder in the same position, and the decode + re-encode check catches any drift loudly (a fork that silently rebuilt a different state would be worse than no fork tooling at all). At writing time the layout includes the Phase D `issued_total` ledger (ADR-105) appended last; the decoder reads it as the final field.
  7. **What is NOT decided here:** whether claims/points carry over in a fork — they DO, mechanically (the full encoding carries them), because dropping them would silently rewrite the reward ledger; a fork announcement that wants them dropped must say so explicitly and the tooling would need a separate, announced transform (not built here). Q-22 and the auto-bonded unbonding terms are untouched. No fork of any live chain was executed: the tooling is exercised only on a local testnet (below).
- **Alternatives considered:**
  - *Hand-assemble the fork genesis from pubkeys/funds (current `make-public-genesis.sh` path):* works for a small validator set with known pubkeys, but does not carry over general balances/claims, and every entry is a manual transcription — the exact step where a mistake silently forks the fork. Rejected as the mechanism; `make-public-genesis.sh` stays the fresh-launch path.
  - *Replay `chain.log` instead of exporting state:* the new chain could start by replaying the old chain's log to height H and then continuing — but that is not a fork genesis, it is the old chain; the version/chain-id change needs a genesis boundary, which is what the export + builder provide. Rejected.
  - *Snapshot as a fund/validator-only genesis (balances + bonds only):* simpler and human-readable, but the rebuilt state root differs from the agreed root (nonces reset, points/claims/tasks/burns/bridge dropped), so `verify` could never be an equality check — the one property that makes the procedure trustworthy. Rejected.
  - *Leave the procedure as prose:* the pre-existing state. Acceptable while no fork is needed; dishonest the moment a fork is needed under time pressure. Rejected by building the tooling.
- **Consequences:** no consensus, networking, mining, or state-machine change. `genesis.rs` gains one optional line type; `node.rs` gains one struct-literal field (`snapshot: None` for the no-genesis-file path); `main.rs` gains three CLI commands; `fork.rs` is new. Core, consensus, networking, and the modules/bridge crates are untouched. Known limitations (open, not hidden): (a) *epoch clock vs restarted heights:* the fork restarts height numbering at 0 while carrying the source `current_epoch`. Epochs are height-derived (`advance_to_height` only moves forward), so if the source height is past an epoch boundary, the fork's epoch does not advance until fork heights reach that epoch's range — settlements are delayed, not skipped. Prefer exporting within epoch 0 for a clean fork, or accept the delay and say so in the announcement. (b) *Claim verified in epoch 0:* the canonical encoding stores `verified_epoch` as `u64` with `0` = `None` (pre-existing, core), so such a claim decodes as never-verified. `points_awarded` round-trips exactly (the economically material field); only the dispute-window anchor is affected. (c) *Snapshot is binary-versioned, not self-describing:* a snapshot is only consumable by a node binary whose `State::encode` matches the writer's. The fork announcement must name the binary hash alongside the snapshot hash; operators verify with that binary. (d) *Error carrier wart:* core's `StateError` has no generic genesis variant, so a snapshot failure inside `TestnetGenesis::into_state` is reported as `InvalidTransaction(InvalidTaskSpec(..))`. The real gate is the parse-time check in `parse_with_params`, which returns the full `GenesisError::Parse` detail. (e) *Export has no lock file:* it trusts the operator to stop the node first.
- **Fork procedure (operator checklist):** integrated into `docs/testnet/DEPLOYMENT_CHECKLIST.md` §3 and PROTOCOL_SPEC.md §6/§9 from `docs/phase-d/w1-fork-tooling/protocol-spec-fork-text.md`. In short: (1) announce the fork height H (finalized), the new chain id, the new protocol version + fixed binary hash; (2) every operator stops their node, exports at H, and publishes the snapshot hash — all hashes must match; (3) one operator builds the fork genesis and publishes it; (4) every operator runs `verify-fork-genesis` against the agreed root (and the snapshot) before restarting; (5) operators restart on the fork genesis with fresh data dirs (never reusing the old `chain.log`).
- **Verification:** unit tests (`fork::tests`, release): 15 passed, 0 failed — canonical decode round-trips a rich synthetic state; decode rejects trailing bytes and truncation; snapshot render/parse round-trips and its root check catches tampered bytes and a tampered recorded root; a fork genesis built from a snapshot verifies to the same root under a new chain id; building with the source chain id (or zero) is refused; verify catches a wrong expected root and a mismatched snapshot; a snapshot genesis with fund lines is a parse error. End-to-end exercise (`scripts/fork-testnet.sh`, release binary, localhost only, ports 9633+/9743+ — never the live Part D ports): **FORK-TESTNET PASS** — 4-node source chain finalizes to height 6; export state at finalized height 5 from node 0 (root `4f759b36…88b169`); build a fork genesis with a new chain id; verify it to the exported root (with and without `--snapshot`); init 4 fresh nodes on the fork genesis; all finalize to height 3 and agree on the state root (`cd57d0c8…cd13c03`); fork node 0's balance matches the snapshot (999900). Negative checks in the same run: export refuses a height beyond the tip, building with the source chain id is refused, verify rejects a wrong root. Passing run 2026-12-01; artifacts in `docs/phase-d/w1-fork-tooling/evidence/`. 4 nodes (not 2) because a 2-node chain needs 2-of-2 votes every height and finalizes ~30 s/height on this VM (measured); even 4-node finalization varies with VM CPU contention — one run stalled at height 4 for 138 s (rounds to 70, competing mined proposals) and passed on re-run.
- **Full record:** `docs/phase-d/w1-fork-tooling/adr-fork-tooling.md`; procedure text: `docs/phase-d/w1-fork-tooling/protocol-spec-fork-text.md`.

---

## ADR-097 — G1–G3 diagnosability: chain id in the Hello, named handshake / rejection diagnostics (implementer decision, 2026-12-01)

- **Status:** accepted (2026-12-01, Phase D worker W2). Supersedes the Phase 11 drafts `docs/phase11/e/adr-drafts/draft-hello-chain-id.md` and `docs/phase11/e/adr-drafts/draft-log-version-and-chain-rejections.md`.
- **Context:** the Phase 11 recovery exercise (`docs/phase11/e/evidence.md`, scenarios A and C) found three diagnosability gaps, all reproduced live on a local testnet: (1) **G1:** a node on the wrong chain id *peered successfully* (`peers: 1` on the joiner, `peers: 4` on the bootstrap) because the Hello carries peer id, listen address, and protocol version but no chain id. Rejection happened only later, at consensus. (2) **G2:** the majority side logged *nothing* about the wrong-chain peer (the proposal path dropped `WrongChainId` silently), while the joiner logged `sync block rejected: finality proof: bad precommit signature` 468–584 times in ~30 s — a signature error caused by chain-bound vote signatures, not by any signature attack. (3) **G3:** a wrong-`PROTOCOL_VERSION` node was rejected correctly, but the server side logged nothing and the dialer saw only `dial … failed: bad hello: I/O error: peer closed connection without sending TLS close_notify` — a generic TLS EOF that looks like a certificate/transport failure. The `check_protocol_version` reason string reached neither log.
- **Decision:**
  - **G1 — the Hello carries `chain_id`, covered by the Hello signature:** `WireMessage::Hello` gains `chain_id: u64`, encoded after the signature, and the Hello signature now covers `domain || peer id || listen address || protocol version || chain id` (`hello_sign_payload`, `sign_hello`, `verify_hello` all take the chain id). Same pattern as `protocol_version` (ADR-049): a signed Hello for one chain cannot be replayed as another. `TcpNetwork` takes the node's chain id at `bind` time, stamps it into every Hello it sends, and checks every Hello it receives (`check_chain_id`) before verifying the signature, so the rejection reason names the chain, not the signature: `unsupported chain id {got} (this node is on chain {expected})`. A version-1 Hello (encoding ends at the signature, no chain id) still *decodes*, with `chain_id == 0`, and is rejected with `hello carries no chain id (peer runs a pre-G1 build whose Hello has no chain id)` — a decode failure would have hidden the reason. A truncated chain id (1–7 trailing bytes) or extra trailing bytes is still a decode error.
  - **G3 — a rejected Hello is answered with the reason, on both sides:** new wire message `HelloReject { reason: String }` (tag `0x08`, never gossiped). When a node rejects a Hello — wrong version, wrong chain id (including "no chain id"), bad signature, TLS certificate mismatch — it logs `hello rejected from peer {addr}: {reason}` and sends a `HelloReject` carrying the reason inside the TLS session before closing. The dialer side: receiving a `HelloReject` instead of a Hello returns `BadHello("peer rejected our hello: {reason}")`, which the node's dial loop already prints as `dial {addr} failed: bad hello: …`. A failed verification of the *peer's* Hello is likewise answered with our own `HelloReject`, so the peer's operator sees why we dropped them. A peer that closes without sending a rejection (an older build, or a non-SICASH peer) now produces `{addr} closed during hello without sending a rejection (peer may run an older build; check protocol version and chain id match)` instead of the bare TLS EOF. A `HelloReject` received mid-connection (in `read_loop`) logs `peer {id} rejected our hello: {reason}` and drops the connection; the node's `handle_inbound` also has a `HelloReject` arm as defense in depth. A rejected peer is never registered, never scored as a consensus fault — it may simply run old code. *Limit:* the reason is sent in-band over TLS *before* the close; a peer that never completes the TLS handshake gets no reason (there is no channel yet), and a peer that RSTs the connection may not receive the frame. The rejecting side always logs the reason locally, so at least one side of every rejection records it.
  - **G2 — rejections are logged with a specific reason, rate-limited:** proposal path (`handle_inbound`, Proposal arm): a rejected proposal is now logged on the receiving node — `rejected proposal from peer={id} height={h} round={r} proposer={addr}: {engine reason}` (e.g. `block chain id {got}, expected {expected}`). Previously this arm dropped silently. Sync/finality path (`sync_finalized`): the block's chain id is checked *before* the finality proof, so a wrong-chain block fails with `block chain id {got} does not match this node's chain id {expected} (wrong genesis? the block's finality proof is chain-bound and cannot verify here)` instead of `bad precommit signature`. A proof that still fails signature verification carries the hint `(checked against chain_id {n}; a peer on another chain produces chain-bound signatures that cannot verify here)`; other proof failures carry the chain id checked against. The Finalized and SyncResponse arms log `rejected finalized block height={h} from peer={id}: {e} (this node chain_id={n})` / `sync block rejected from peer={id} height={h}: {e} (this node chain_id={n})`. Rate limiting: proposal and sync rejection lines are logged at most once per peer per 10 s (`REJECTION_LOG_INTERVAL`, `rejection_log_last: HashMap<PeerId, Instant>` on `RealNode`). The Phase 11 joiner generated hundreds of identical lines in 30 s; an unbounded warn per attempt would be its own problem, and a wrong-chain peer is persistent by nature. Finalized-block rejections are not rate-limited: they also strike the peer, so a spammer is disconnected after `MAX_STRIKES`. No consensus or scoring change: logging only. Rejected proposals still do not strike (unchanged behaviour); rejected finalized blocks still strike (unchanged).
- **Wire break, and the version number says so:** the Hello format change rides with a `PROTOCOL_VERSION` bump, 1 → 2 (this worker's change; a concurrent Phase D worker has since bumped it further to 3 for the Q-15 gossip lane — ADR-100). A v1 node cannot decode a v2 Hello (trailing bytes after the signature) and a v2 node rejects a v1 Hello (no chain id, and the version check). The two builds **cannot peer at all** — there is no mixed-version network, and no silent downgrade: the version check and the chain check happen before any gossip, proposal, or sync traffic. *Consequence for the live chain:* the Part D public testnet (chain `6001401926297059332`) runs the v1 binary. Nodes on this build cannot peer with it. Adopting this build on the public testnet requires a coordinated upgrade or a fresh launch (new chain id), a Boss/coordinator decision — this ADR does not make it. The consensus-layer chain check (`WrongChainId` in `validate_proposal_block`, ADR-056) is unchanged and stays as defense in depth behind the handshake.
- **Alternatives considered:**
  - *Log only, no wire change (G1):* fixes the operator's confusion but leaves the wrong-chain peer connected and retrying sync forever. Rejected — the peering itself was the footgun.
  - *Chain id in the TLS certificate:* rejected in the Phase 11 draft and again here — it couples network identity to chain identity and complicates key reuse across chains.
  - *Reject at the TLS layer without a reason frame (G3):* the server-side log alone would have fixed G3's "one side records the reason" minimum, but the dialer — the side the operator is usually watching when a join fails — would still see a bare EOF. The `HelloReject` frame costs one tag byte and one small message; both sides now see the reason.
  - *Keep `PROTOCOL_VERSION` at 1 with the new Hello format:* rejected — v1 would then denote two incompatible Hello encodings, and the version check could never run on a v1 Hello because the decode fails first. The bump makes the wire break explicit and diagnosable.
- **Verification:** networking suite (`cargo test -p sicash-networking --release --lib`): **24 passed, 0 failed** (20 before this change). New tests: `wrong_chain_id_hello_is_rejected`, `legacy_hello_without_chain_id_is_rejected_by_name`, `dial_to_wrong_chain_node_reports_chain_id`, `dial_to_wrong_version_node_reports_version`; the existing `wrong_protocol_version_hello_is_rejected` and `impersonating_peer_with_mismatched_tls_cert_is_rejected` now assert the `HelloReject` reason instead of a bare drop; the Hello signature test asserts the chain-id binding and `check_chain_id` (including 0); `wire_message_roundtrips` covers `HelloReject`. Node suite: `cargo test -p sicash-node --release --bin sicash-node`: **84 passed, 0 failed**. Recovery exercise (`scripts/phase11-recovery-exercise.sh`, release build, ports 11333+/11443+; live Part D chain untouched): **full PASS, exit 0** — run 2026-12-01, kept dir `/tmp/sicash-recovery-22199`, log `/tmp/w2-exercise-abc2.log`. Scenario A PASS (wrong-chain node rejected at the handshake, peers 0, explicit chain-id lines on both sides, zero `sync block rejected` spam; main net kept finalizing). Scenario B partition PASS (3-node side finalized to 11, 1-node side frozen at height 10, root `f8a27ecd…f82381` — no divergent finalized history) and heal PASS (node 3 synced to height 11 with the same state root). Scenario C PASS (live, foreign-version binary from `~/workspace/sicash-v2-worktree`, `PROTOCOL_VERSION` 4 vs the tree's 3): v2 log shows `dial 127.0.0.1:11333 failed: bad hello: peer rejected our hello: unsupported protocol version 4 (this node speaks 3)`; node0 log shows `hello rejected from peer …: unsupported protocol version 4 (this node speaks 3)`; v2 node never finalized (height `0`); main net advanced 11 → 12 while the v2 node was dialing. This is the Phase 11 failure mode fixed: before, the joiner saw only a bare TLS EOF and the majority logged nothing. The script now builds the node in release mode, has hard diagnostic assertions for A/C, load allowances (300 s waits, wait-loop observations, same-height root comparison), `wait_port_free` before restarts + one retry on immediate bind failure, and scenario C's window widened 180 → 300 s. Flakes found on the way (diagnosed, not hidden): ADR-094 height-0 stall (one run stuck at height 0, rounds 120+, zero finalizations in 300 s — a consensus-liveness flake under load, not a G-item defect; re-run passed); `cannot bind RPC` EADDRINUSE ~2 s after the old pid was confirmed gone (root cause NOT reproduced in 3/3 manual rounds — mitigated in the script, not explained); first C run livelocked the 3-node net at height 7 (round 84, ADR-094 family) for the whole 180 s window (window widened to 300 s and the re-run passed).
- **Open:** `SyncRequest`/`SyncResponse` carry no chain id (a peer serving blocks to a foreign-chain requester still answers with blocks the requester cannot use — harmless, wasted work; needs a further wire change — coordinator decision). The 10 s rejection-log interval is an implementation choice (a constant, not a consensus parameter) and the coordinator may tune it.
- **Full record:** `docs/phase-d/w2-diagnosability/adr-g1-g3.md`.

---

## ADR-098 — Q-09: Tier 1 node contribution definition (PROPOSED, not accepted, 2026-12-01)

- **Status:** proposed (Phase D worker W3, 2026-12-01). NOT accepted: the definition below is ready to accept, but the conversion of participation into points/rewards (§5 of the worker file) is a Boss decision and is presented as a decision pack, not decided here. Numbered ADR-098 by the coordinator at integration (written as ADR-095 provisionally; W1's fork tooling took ADR-096 after the collision was resolved).
- **Closes (as a definition):** OPEN_QUESTIONS.md Q-09 (open since Phase 2; narrowed by Phase 2, Phase 3, Phase 6; reward side left to Phase 4 and still open).
- **Related:** ADR-003 (point-based rewards), ADR-011 (proposer selection), ADR-012 (downtime is not slashable), ADR-013 (equivocation-excluded quorums), ADR-014 (lock rule / re-proposal), ADR-021 (one task, one point), ADR-080 (min bond 1,000; S 100,000; H 43,200; cap 100 validators), ADR-089 (PoW block reward 5/block), Q-07 (only cheaply verifiable problems earn points — relay explicitly never awardable), Q-22 (PoS validator incentive after transition — OPEN, not decided here).
- **Context:** Q-09 asks: if operating a Tier 1 node (validating, proposing, relaying, storing) is itself rewarded, what exactly is the verifiable contribution of one node? Without a definition, node rewards cannot be distinguished from idle-agent farming. Two halves were already settled before this ADR: the Sybil half (ADR-003 — agents cost real money, and only bonded validators count at all, minimum bond 1,000, ADR-080, so the population being measured is the validator set, not an open crowd); the measurable half was half-built (Phase 2 defined consensus participation in principle; Phase 3 showed relay is observable in principle but attribution is undefined; Phase 6 confirmed the agent runtime earns points only through Tier 2 tasks and consensus participation still converts to nothing). What remained was the positive definition: for each candidate contribution — consensus participation, relay, storage — a verifiability rule, a measurement, and a conversion rule (or an explicit "does not earn").
- **Decision — the definition:** a Tier 1 node's verifiable contribution is **consensus participation, measured over finalized blocks only**, as follows: proposing a finalized block COUNTS (the finalized block's header names the proposer; the header is covered by the block hash and the finality proof) — measured as `blocks_proposed` per validator per window. Precommitting a finalized block COUNTS (the finality proof holds the validator's signed precommit for that block's hash and height; signatures are verified by `verify_finality_proof` before adoption) — measured as `precommits_signed` per validator per window; rate = signed / heights in the validator set. Prevoting does NOT count — NOT verifiable after the fact: prevotes are not in the finality proof, and the engine's local vote tables are cleared at `advance_height`. Only live, self-reported observation could count a prevote, and self-report is not verification. Relaying (gossip forwarding) does NOT count, earns nothing — NOT verifiable: gossip is flood with a seen-set; a forwarded message is byte-identical to the originator's, with no relay signature or attribution field. A forwarder is indistinguishable from the originator. `PeerScores` tracks only misbehavior (strikes, bans), never positive relay. Storing (keeping `chain.log`, serving sync) does NOT count, earns nothing — NOT verifiable: no storage proof exists. Keeping `chain.log` is locally observable only by the node itself; serving a `SyncResponse` is observable by the requester but unattributed (same problem as relay). Finalizing (as a separate act) is NOT a separate contribution — finalization is the *outcome* of the quorum of precommits, not an act by one node. **The rule in one sentence:** a bonded validator earns Tier 1 credit only for proposing finalized blocks and for precommitting finalized blocks, both read off finalized chain data that any node can recompute independently; everything else a node does is either unverifiable or not an act, and earns nothing.
- **Why precommits, not prevotes:** a precommit is the vote that finalizes. It is signed, bound to one block hash and height, and preserved in the finality proof that every syncing node verifies. Counting it needs no trust in anyone's report — the evidence is the finalized chain itself. A prevote is also signed, but it is *not preserved anywhere durable*: it lives only in each node's live vote tables, which are cleared when the height advances. After finalization there is no record of who prevoted. The practical consequence is small: a validator that is live and honest prevotes and then precommits the same block (the engine precommits only after a prevote quorum, and a node that prevoted for the block is the normal precommitter). The measurable loss is the corner case of a validator that prevotes and then goes offline before precommitting — and that validator *did* fail to complete the act that finalizes, so counting nothing for it is the correct outcome, not a gap.
- **The participation window and the rate:** window = a run of finalized heights (e.g. one epoch, 1,440 blocks, ADR-068). The tally is a pure function over that window. Denominator: for each validator, the number of heights in the window at which it was in the validator set (`validator_set_for_height`, transition-aware). A validator that joins mid-window is measured only over the heights it was in the set; a validator that was never in the set has no rate (undefined, not zero). Rate: `precommit_rate = precommits_signed / heights_in_set`, reported in per-mille (0–1000) by `Participation::precommit_rate_per_mille`. Proposals are a count, not a rate: a validator is designated proposer for a stake-weighted share of heights (ADR-011), so the expected proposal count is proportional to stake; the tally reports the raw count and any comparison against expectation is the caller's job, not the tally's. Only finalized heights count. A proposal for a block that never finalizes earns nothing; a precommit for a block that never finalizes is likewise uncounted — the precommit is only evidence once the block it commits to is final.
- **Measurement (implemented):** `crates/sicash-consensus/src/participation.rs` (new module, exported from `lib.rs` as `tally_participation` and `Participation`). Tally rules (pinned by tests): (1) one finalized block contributes one proposal credit to its header proposer and at most one precommit credit per voter; (2) a precommit counts only when it is a precommit (not a prevote) for this block's height and hash; nil precommits, wrong-height, wrong-hash, and duplicate-voter entries are ignored; (3) the tally does NOT verify signatures: a `FinalizedBlock` reaches it only after adoption, which requires `verify_finality_proof` (re-verifying would double the cost for no gain — callers must feed it finalized blocks only, never unfinalized proposals); (4) the function is pure and deterministic — the same finalized window tallies identically on every node, so any reward computed from it is reproducible and disputable from chain data alone. What was checked before adding anything: the engine tracks live vote tallies per round but clears them at `advance_height` and exposes no per-validator history; the node tracks no participation counters; gossip tracks only negative peer scores. The tally therefore had to be a function over finalized blocks — which is also the only place the evidence is durable. **What is NOT implemented:** no RPC endpoint, no `status.json` field, no payout wiring. The tally is a library function; any consumer (status display, epoch reward computation) calls it with the finalized window it holds. Wiring it into a surface is a follow-up once the conversion is decided — building the display before the rate is decided would be work on an undecided number.
- **Relay and storage — why "not verifiable" is final, not "not yet":** both fail for the same structural reason — the evidence that would prove the act does not exist in the protocol, and adding it would create a new game rather than close one. Relay: to attribute a relay you would need either (a) relay signatures chained onto each message (changes the wire format, grows every message with the path, and is gameable: two colluding nodes can bounce a message between themselves to mint relay credit), or (b) peer attestation ("I received it from X first" — a claim by the receiver, unverifiable and tradable). Both add a protocol mechanism whose only product is a new farming surface, for a contribution whose value is already paid for indirectly: a validator that does not relay promptly still has to receive proposals and votes to precommit, so liveness already punishes bad relay. Consistent with Q-07. Recommendation: do not design relay rewards at all; if relay ever needs incentivizing, that is a new protocol proposal, not a measurement task. Storage: a real storage proof (proof-of-storage / proof-of-replication with periodic challenges) is a research item on the scale of a phase, not a measurement. Until such a mechanism exists and is accepted, storage earns nothing. Storage is also cheap relative to the bond: the bond (≥1,000) already prices commitment to the chain far above the cost of a disk file, so there is no incentive gap that a storage reward would need to fill.
- **Conversion to points/rewards — DECISION PACK (not decided):** the definition says *what counts*. It deliberately does not say *what it pays*. That is a Boss decision, for three reasons: it spends issuance (interacts with the 21M cap and the daily pool, ADR-071), it sets the PoS-phase validator incentive (interacts with open Q-22), and it picks winners between stake-weighted and flat rewards. The questions, with a recommendation for each:
  - **Q-09-D1 — Does consensus participation earn points at all?** Options: (a) No — participation earns no points; the only Tier 1 issuance is the PoW block reward (5/block, ADR-089), which stops at the transition, and the PoS incentive is then entirely Q-22's problem. (b) Yes — participation converts to points (or direct issuance) from the daily pool, in PoS phase (and/or PoW phase, see D3). Recommendation: (b), but only in PoS phase and only as a *liveness* payment, not a second block reward. Rationale: after the transition there is no PoW reward, no fee revenue, and no other issuance to validators; a validator set that earns nothing for being live will shrink to the nodes whose operators have outside reasons to stay, which is a liveness risk the protocol should not accept silently. But the payment should be small and tied to the measured rate, not a per-block mint — otherwise it re-creates the "pay per node" shape ADR-003 rejected. Boss question: *Does Tier 1 consensus participation earn anything beyond the PoW block reward — yes or no?*
  - **Q-09-D2 — Flat per validator, or stake-weighted?** Options: (a) Flat: every validator meeting the liveness threshold earns the same participation credit per epoch, regardless of stake. (b) Stake-weighted: credit proportional to bonded stake. (c) Stake-weighted for proposals and flat for precommits. Recommendation: (a) flat, with the threshold in D4. Rationale: stake already earns through proposer frequency (ADR-011) and through voting power; weighting the participation payment by stake again double-counts the same stake, and concentrates the payment in the largest validators — the concentration ADR-075 accepted for *solving* does not need to be re-created for *showing up*. The cost being compensated is running a node, which is roughly flat per validator, not per unit of stake. Boss question: *Flat per qualifying validator, or stake-weighted?*
  - **Q-09-D3 — Does a proposal earn extra, and does anything change in the PoW phase?** Options: (a) Proposals earn nothing extra — the precommit rate is the whole measure; proposing is part of being live. (b) A finalized proposal earns a small bonus on top of the participation credit. (c) In the PoW phase, nothing changes: the miner already receives 5/block (ADR-089) for the finalized block it proposed, so a proposal bonus there would double-pay the same act. Recommendation: (a) in general, and (c) as a hard rule for the PoW phase: **no participation payment of any kind during the PoW phase** — the 5/block reward already pays the proposer, and validators' precommits in that phase are part of the BFT finalization of mined blocks, not a separately paid service. In PoS phase, (a): no proposal bonus. A proposal bonus would pay stake-weighted-by-proxy (proposer frequency is stake-weighted, ADR-011) and reintroduce D2's problem through the back door. Boss question: *Proposal bonus — yes or no — and is the PoW phase excluded from participation payments (no double-pay with the 5/block reward)?*
  - **Q-09-D4 — Liveness threshold: what rate qualifies?** Options: (a) No threshold — any precommit earns proportionally (rate × flat credit). (b) Threshold: a validator earns only if its precommit rate over the epoch is at or above a bar (e.g. ≥ 2/3 of heights in set — the same fraction as quorum), with nothing below the bar. (c) Threshold plus proportional above it. Recommendation: (b) with the bar at 2/3 (667 per-mille). Rationale: downtime is explicitly not slashable (ADR-012), so the only lever on liveness is the reward side — and a lever that pays a node at 5% uptime the same per-precommit rate as a node at 99% uptime is no lever at all. The 2/3 bar is not arbitrary: it is the quorum fraction, so it says "you were present for at least as much of the epoch as finality needs from the set as a whole". The tally already reports per-mille, so the bar is a one-line comparison. Boss question: *Liveness threshold — none, or 2/3 of heights in set, or another bar?*
  - **Q-09-D5 — Source of funds: from the daily pool, or separate?** Options: (a) From the daily pool (ADR-071: 14,384/day in era 0), sharing the pool with point rewards — which reduces reward/point and must be sized so the burn crossover (ADR-073) and the era-1 comparison still hold. (b) Separate issuance on top of the pool — breaks the 21M cap unless ADR-071 is re-decided (the same reason ADR-089 chose the pool). Recommendation: (a) from the pool, if participation pays at all, and sized small: the pool is the only issuance budget, and ADR-089 already set the precedent that new issuance comes from it. The exact share is a B5 numbers question for the coordinator once D1–D4 are answered — this worker does not propose a number here, because the number depends on how many validators qualify (cap 100) and on the point-reward arithmetic it would dilute. Boss question: *If participation pays, does it come from the daily pool (and if so, the share is set later by B5 arithmetic) — or is there any case for separate issuance?*
  - **Interaction with Q-22 (not decided here):** Q-22 asks what PoS validators live on after the transition (no PoS block reward is defined). If D1 is answered "yes", this ADR's participation payment *is* (part of) the Q-22 answer — but Q-22 may also involve other income (e.g. a share of point rewards for verifying, ADR-077 set the verifier share to 0%, or future fee revenue, of which there is currently none). This worker does not decide Q-22; it only notes that D1's answer constrains it, and that a "no" on D1 leaves Q-22 with no candidate income at all, which should be understood as a decision to have validators run at a loss in PoS phase until Q-22 is answered some other way.
- **Alternatives considered:** count prevotes via live observation (rejected — self-report, ADR-003; peer attestation unverifiable and tradable); count participation by stake-weighted presence (rejected — quorum membership is a property of the set, not of the validator; it cannot attribute credit); pay for uptime measured by the node itself (rejected — self-report; and uptime without precommits is exactly idle-agent farming, the thing Q-09 exists to exclude); reward relay/storage with a future proof mechanism (deferred, not rejected in principle — either would be a new protocol proposal with its own ADR, not a measurement task); no definition / leave Q-09 open (rejected — the tally is mechanical and the "does not earn" verdicts for relay/storage are forced by the protocol as it stands).
- **Consequences:** if accepted, Q-09 is closed as a definition: the protocol has a positive, verifiable Tier 1 contribution (propose + precommit finalized blocks), a measurement (`tally_participation`), and explicit "earns nothing" verdicts for prevotes, relay, and storage. The conversion questions (D1–D5) remain open as a decision pack for Boss; no issuance changes until they are answered. In particular, **nothing in this ADR mints, pays, or promises payment.** The tally is usable immediately for diagnostics (an operator or an auditor can compute any validator's participation from a chain log) with no chain change and no protocol version bump — it reads finalized data. If D1 is answered "no", the definition still stands as the audit rule: it is what "a validator did its job" means, usable for monitoring, for the Q-22 discussion, and for any future reward rule — the definition does not depend on the payment.
- **Verification:** `cargo test -p sicash-consensus --release participation` — 4 passed, 0 failed (`tally_counts_proposals_and_precommits`, `tally_ignores_non_matching_and_duplicate_precommits`, `precommit_rate_per_mille_values` including `None` for zero heights-in-set and the 1000 cap, `tally_empty_window`).
- **Full record:** `docs/phase-d/w3-q09-finality/adr-q09-tier1-contribution.md`.

---

## ADR-099 — Q-19 gate items (2) code loading and (3) filesystem sandbox (implementer decision, 2026-12-01)

- **Status:** accepted as mechanisms (2026-12-01, Phase D worker W4). Items (2) and (3) are CLOSED as mechanisms. The GATE itself is **NOT fully met** — third-party modules stay **NOT accepted** until the gate is fully met (ADR-054). Item (1) (node-binary wiring) was DONE before this task.
- **Scope:** `crates/sicash-core` (`sandbox.rs` new, `module_store.rs` new, `modules.rs`, `lib.rs`), `crates/sicash-modules` (three one-line manifest fixes), `crates/sicash-node/tests/module_worker_end_to_end.rs` (one new test). No change to `main.rs` CLI dispatch and none to `agent.rs` (outside this worker's area — see the open integration step below). No new dependency: `Cargo.lock` and every `Cargo.toml` are untouched (verified by `git status`).
- **Context:** ADR-054 closed the *execution* half of Q-19 (one worker process per foreign-module call, stdio IPC, parent-side timeout + RSS kill) and left three gate items. Item (1) (node-binary wiring) is DONE. What remained: (2) the runner executes code but does not load it — a foreign module's code still had to be compiled into the binary; (3) the worker runs as the same uid and can read any file that uid can read if it guesses the path.
- **Decision — (2) code loading / distribution: the on-disk module store.** A foreign module is a **hash-pinned worker executable in an on-disk store**, not code compiled into the node binary. Layout: a store is a directory tree `<dir>/<namespace>/<name>/<version>/` holding `manifest.txt` (the module's `ModuleManifest` in canonical text form) and `worker` (the module's executable — any language, any build — that speaks the existing SICW worker protocol on stdio: one frame in, one frame out, plus the `SICASH-MODULE-WORKER-READY` line on stderr). The directory names are the index and must match the manifest's id and version; a mismatch fails the load. Pin: the manifest gains one optional line, `code-sha256: <64 hex chars>` (`ModuleManifest.code_sha256: Option<[u8; 32]>`; `None` for builtin modules, which have no on-disk code to pin). The store refuses a manifest without a pin. The pin is verified at load time **and** re-verified by the runner at spawn time: the runner reads the worker file once, checks its SHA-256, and under Full sandboxing copies exactly those bytes into the sandbox scratch dir and executes the copy — there is no window where a file swapped after load runs unchecked. (Under Standard/Minimal the verified bytes are checked and the store path is spawned directly; the residual TOCTOU window there is recorded below.) Runner: `IsolatedRunner::with_module_store(store)` attaches a store. Resolution is registry-first, always: an exact (id, version) is looked up in the registry, then the store; a by-kind lookup consults the store only when no registered module serves the kind (and the solver rule — latest non-deprecated with the `solve` permission — is mirrored for the store, so a store module can never shadow a builtin). A store hit spawns the store's executable with **no argv** — the executable IS the module — instead of re-executing the node binary with `module-worker`. Distribution (the story): the store is deliberately dumb: the operator places a reviewed package (manifest + worker) into the directory, having checked the manifest against the review that approved it (an ADR, like any other module promotion). The pin is what ties the bytes on disk to the reviewed manifest: anyone who rewrites the worker without updating the manifest gets a hash mismatch, not a running module. There is no network fetch, no signature scheme, and no auto-update in this phase — those are process questions for the promotion rule (ADR-037), not code this store needs. A store module is never consensus-visible: consensus still runs only the builtin registry, and a module becomes consensus-visible only by code change + ADR + review (ADR-037 unchanged). Fail-closed loading: `ModuleStore::load` fails the whole load on any declared module that fails verification (bad manifest, missing pin, missing or non-executable worker, hash mismatch, layout mismatch). A version directory without a manifest is ignored, not an error (staging in progress). A missing store directory is an empty store, not an error. Worker files are capped at 64 MiB when read.
- **Decision — (3) filesystem sandbox: the strongest std-only sandbox available.** Three levels, attempted in order, with the achieved level recorded on the runner (`IsolatedRunner::sandbox_level()`). The default mode is `Auto`: try Full on every call and fall back to Standard for that call when the kernel refuses the setup. The fallback is never silent — the level is stored on the runner and the node is expected to log it at startup. `RequireFull` fails a call loudly instead of falling back; `Standard` and `Disabled` select a level directly. **Full** (Linux, unprivileged user namespaces available — verified present on this VM): in `pre_exec` the child enters a new user namespace (the node's uid mapped to 0 inside), a new mount namespace and a new network namespace, then is chrooted into a fresh per-call scratch directory (mode 0700, removed when the call ends) containing only the worker executable and **read-only** bind mounts of `/lib`, `/lib64`, `/usr/lib`, `/usr/bin`, `/etc/ld.so.cache`. Inside there is no `/proc`, no host file, and no network (the new net namespace has no interface up). On top: `RLIMIT_FSIZE = 0` (the worker cannot create a file anywhere), `RLIMIT_NOFILE = 64`, `RLIMIT_CORE = 0`, `RLIMIT_AS = 2 GiB` (measured `VmSize` of the node binary and of a Python worker is ~15 MiB each — the cap is a backstop against address-space exhaustion, not the metering mechanism; the parent's RSS polling is), an `RLIMIT_CPU` backstop scaled from the call timeout (`max(30s, 8 × timeout)`, hard = soft + 5s — the parent's wall-clock kill is the real enforcement), `no_new_privs`, a seccomp filter (below), and closing every fd ≥ 3. The worker executable reaches the chroot by bind-mount (the node's own binary / test binary — no copy, no TOCTOU question) or by copy-after-hash-verify (external store workers). **Standard** (no user namespaces, or Full refused): no namespace/chroot, but the worker still runs in a fresh empty per-call working directory (no relative path reaches the node), with the same rlimits, seccomp filter, `no_new_privs`, and fd closing. It **can** still read host files by absolute path — that is the documented difference from Full, and the reason Full is attempted first. **Minimal**: the ADR-054 behaviour (cleared environment, cwd `/`) with no sandboxing. Used only when the operator disables the sandbox, or on a non-Linux system. **Seccomp filter** (x86_64 syscall numbers; on any other arch the arch check returns ALLOW, i.e. no filtering there): refuses with EPERM the syscalls that would let the worker reach the parent (same uid) — `kill`, `tkill`, `tgkill`, `pidfd_send_signal`, `ptrace`, `process_vm_readv`, `process_vm_writev`, `pidfd_getfd`. Everything else is allowed. It is installed after `no_new_privs`. Full requires all layers: if any setup step fails, the spawn fails and Auto falls back to Standard (the filter is not silently skipped inside Full). Implementation notes: the child-side setup runs in `pre_exec` (between fork and exec), where the allocator may be inconsistent (another thread could have held its lock at fork). It therefore uses only raw syscalls with stack buffers — no allocation, no `std::fs`, no panicking indexing; all paths are fixed-size byte arrays built by the parent. The `open` libc symbol is declared variadic with `#[link_name]` (rustc rejects a non-variadic `open` declaration). The sandbox base defaults to the system temp dir and is overridable (`with_sandbox_dir`); a `noexec` mount there makes Full fail and Auto fall back to Standard. The prototype was validated in the shell first (`unshare -Urm` + bind mounts + chroot + seccomp via ctypes) before any Rust was written, including the finding that the seccomp filter's arch-check jump must skip the ALLOW on match (an inverted jump silently allowed everything — caught by the prototype, not by the suite).
- **Alternatives considered:** *Wasm runtime — NOT reintroduced:* ADR-054 rejected Wasm for this phase (dependency tree + build weight + new audit surface, against ADR-005), and the rejection still holds: the store answers the loading question without a runtime, and the process boundary already meets the execution need. Nothing found in this work changes that judgement. If a future loading story needs code that arrives over the wire, Wasm becomes the natural vehicle then — this ADR does not foreclose that. *Dynamic loading (dlopen) — rejected again:* same audit-surface and ABI problem as in ADR-054, with weaker isolation (loaded code shares the node's address space, so a spinning module is back to the ADR-038 problem). *Pin in a sidecar file instead of the manifest — rejected:* one document that pins the code is easier to review and to publish alongside an ADR than two files that must agree. *Signature scheme for store packages — deferred:* a signature answers "who approved this", which is currently answered by the operator placing the file after review. Signatures add a key distribution problem the project does not have yet; revisit if stores are ever fetched over a network.
- **What (2) does NOT cover (recorded, not hidden):** the node does not yet *load* a store: no node code constructs a `ModuleStore` from `<datadir>/modules/` or hands it to the agent loop's runner — see the open integration step in the verdict. Until that lands, a foreign module runs through the runner only in tests / library use, not on a live node. Under Standard/Minimal sandboxing the runner verifies the bytes and then spawns the store path directly, so a file swapped in the instant between verification and exec would run unchecked. Full sandboxing closes this (the verified bytes are copied and the copy is executed). The review gate is a process, not code: the pin ties bytes to a reviewed manifest; it does not review them.
- **What (3) does NOT cover (recorded honestly):** **Fork bombs.** Each child gets its own `RLIMIT_CPU`; the aggregate CPU of a forking worker is not capped. `RLIMIT_NPROC` is deliberately NOT set: it counts per uid and would break the node's own forks. **Orphaned children.** `pdeathsig` does not survive `exec`, so it cannot be set from `pre_exec`; if the node dies mid-call, a worker (and its children) can outlive it. The parent's wall-clock/RSS enforcement dies with the parent. **Kernel bugs in user namespaces** would be a sandbox escape; user namespaces are a large, historically buggy attack surface. Standard mode does not depend on them. **Seccomp is x86_64-only** (other arches get no filtering) and covers the eight listed syscalls: a worker could still, e.g., `perf_event_open` or exploit a same-uid signal path outside the list. The list is the direct parent-reach set, not every conceivable channel. **Full needs the worker to run on system libraries only** (`/lib`, `/lib64`, `/usr/lib`, `/usr/bin`): a worker needing libraries elsewhere fails loudly in Full (and works in Standard). No `/dev` is provided (neither the node binary nor a Python worker needs it here); a future worker that does needs an explicit allowance. **Same-uid kill of the parent is blocked by seccomp, not by uid separation**: an unprivileged node cannot spawn a worker as a different uid (that needs privilege the node does not have), so uid separation is not available in this deployment shape.
- **Verdict on the Q-19 gate:** item (1) node-binary wiring: DONE (before this task). Item (2) code loading: CLOSED as a mechanism (store + pin + runner + tests). Item (3) filesystem sandbox: CLOSED as a mechanism (Full achieved and tested adversarially on this VM; Standard/Minimal behaviour pinned by tests). **The gate is NOT fully met.** The remaining gap is a node integration step, not a mechanism gap: the node does not yet load `<datadir>/modules/` at startup or hand the store to the agent loop's runner, and the agent loop currently solves in-process from `builtin_registry()` — it does not use `IsolatedRunner` at all. That wiring touches `main.rs` (`run`) and `agent.rs`, both outside this worker's area, and switching the agent loop to isolated solving changes its timing behaviour, so it is a deliberate integration task, not a drive-by edit. Until it lands, a foreign module runs through the runner only in tests / library use, not on a live node — and **third-party modules stay NOT accepted** (the Phase 9 position stands, per ADR-054). The ADR-037 promotion rule (consensus visibility only by code change + ADR + review) is unchanged throughout.
- **Still open (follow-up):** (1) node integration for item (2): load `<datadir>/modules/` at `sicash-node run` startup, hand the store to the runner, and decide how the agent loop uses isolated solving (it currently solves in-process from `builtin_registry()`). This is the step that turns the mechanism into third-party modules actually running on a node. (2) The review-gate process for store packages (who reviews, how a manifest is published alongside an ADR, whether a signature scheme is ever wanted) — process, not code. (3) A per-module sandbox override if a future worker ever needs libraries outside the Full chroot's bind list.
- **Verification:** 18 new tests, all passing (4 sandbox unit + 8 store unit + 1 manifest pin + 5 foreign/sandbox integration). Store unit tests (8): missing dir is an empty store; load verifies the pin and resolves; hash mismatch / missing pin / layout mismatch rejected; a directory without a manifest ignored; by-kind prefers the latest non-deprecated version; pin parsing rejects bad values. `manifest_code_sha256_roundtrip`: the pin round-trips through `to_text`/`parse`; bad pins rejected. `foreign_module_verify_through_store`: a **Python** worker (code the node never compiled) in a store verifies right evidence and rejects wrong evidence (`HashMismatch`) identically through the runner, under the default Auto sandbox — and the runner reports `sandbox_level() == Full`. `foreign_module_by_kind_when_no_builtin_serves_it`: by-kind discovery reaches the store when no builtin serves the kind, and the builtin still wins when it does. Node end-to-end `foreign_module_from_store_runs_through_runner`: the same story driven from the node's own test suite. The foreign worker is Python because the SICW protocol is language-agnostic by design; the tests skip gracefully (with a note) on a machine without `python3` on PATH. Sandbox tests assert what the sandbox actually stopped (the foreign worker's solve path reports its probes as budget-spent bits — bit 0 host-file read, bit 1 network, bit 2 `kill`, bit 3 file creation): `sandbox_full_blocks_host_read_network_kill_and_write` (`RequireFull`): mask == 0 — every probe failed; the sentinel file is byte-identical afterwards and no probe file was created. `sandbox_standard_blocks_kill_and_write_but_not_host_read`: mask & 0b1101 == 0b0001 — the host read **succeeds** (proving the level distinction is real, not assumed) while `kill` and file creation fail; the network bit is not asserted (Standard shares the host network, so it depends on the machine). `sandbox_minimal_blocks_nothing`: mask & 0b1101 == 0b1101 — read, kill, and write all succeed, proving the probes detect an absent sandbox. The pre-existing isolated suites are the regression net for the sandbox default: every existing isolated test in `sicash-core` (timeout kill, memory kill, panic, unknown module, malformed frames) and in `sicash-modules` now runs under Auto (Full on this VM) and still passes. `cargo test -p sicash-modules --release`: **20 passed, 0 failed**. `cargo test -p sicash-node --release --test module_worker_end_to_end`: **2 passed, 0 failed** (original item-1 test + new foreign-module test). `cargo check --workspace --release`: clean (2 pre-existing warnings in files this worker did not touch). `rustfmt --check` clean on all files this worker touched. No new dependency (`Cargo.lock`, every `Cargo.toml` untouched).
- **Full record:** `docs/phase-d/w4-q19/adr-q19-gate.md`.

---

## ADR-100 — Q-15 gossip priority lane (real gossip path) (implementer decision, 2026-12-01)

- **Status:** accepted (2026-12-01, Phase D worker W5). Wire version 3. NOT live: the live Part D chain speaks wire version 2 and cannot peer with this build. Decides Q-15 (implementation half). The finality-delay decision is a separate pack (another worker) and is NOT decided here.
- **Context:** ADR-053 established the rule in the consensus simulator: double-sign evidence (a vote conflicting with a vote from the same voter already seen) travels on a priority lane — minimal delay, never duplicated — so every node learns of an equivocation before a quorum can form on the equivocator's votes, and the ADR-013 exclusion bites. The sim's `Faults::evidence_priority` models that policy, and the adversarial sim test (`sim_evidence_priority_gossip_closes_race_under_random_delay`) shows the race is real without the lane and closed with it. But the sim's lane was harness fiction: the real gossip path (`crates/sicash-node/src/node.rs` + `gossip.rs`) had no priority lane at all. A conflicting vote travelled as an ordinary `Vote` message, forwarded like any other, and a node that missed the first vote could not build the evidence from the second vote alone — it had to wait for the first vote to arrive (or for a proposer to carry the evidence in a proposal) before it could exclude the equivocator.
- **Decision:** evidence is a first-class gossip message, and it travels first. (1) New wire message `WireMessage::Evidence(DoubleSignEvidence)` (tag 0x09). The bundled pair — both signed votes — is the message. It is self-verifying: any node holding it can check both signatures and the conflict with no trust in the reporter (`verify_double_sign_evidence`). A node that missed the first vote records the double-sign the moment the pair arrives, via the existing `Engine::record_evidence` — the path the engine's own docs anticipated ("a future evidence-gossip message (both votes bundled) would use [this]"). (2) One gossip identity per violation. `GossipId::Evidence` is keyed by the violation (`voter, height, round, vote_type`), not by either vote's hash. Two nodes bundling the same pair produce the same identity, and the seen-set forwards each violation at most once per node: the lane never duplicates evidence. (The two bare votes keep their own identities and still propagate as before — tallying and the engine's own double-sign detection are unchanged.) (3) The gossip layer classifies evidence (`Gossip::classify`). The node remembers the first-seen vote hash per (voter, height, round, vote type) — the sim's `seen_votes` harness table, as node state — so a bare vote conflicting with one already seen is recognised as evidence on arrival. The table is pruned by height with `prune_below`, like the seen-set, and cleared with it under the 50k cap. (4) Evidence is forwarded first, in both directions: on `VoteOutcome::DoubleSign`, the node broadcasts the bundled `WireMessage::Evidence` FIRST, then the bare vote as before. On receiving `Evidence`, the node verifies the pair (bad pair = misbehavior, one strike, like a bad-signature vote), records it in the engine, and forwards it (unless already seen). A pair that verifies but is about a future height is NOT misbehavior — the sender may simply be ahead — and is still forwarded; the engine records only what is about its own height or earlier. The run loop drains the inbox into a batch and handles evidence first (stable sort, so order within each class is kept). `net.broadcast` is synchronous per peer with no outbound queue, so in-tick reordering is the whole of the "priority" available in the real path; there is no separate socket or channel for evidence. (5) Wire version 2 → 3. A version-2 node rejects tag 0x09 as an unknown tag, so the version is bumped (same lockstep rule as the version-2 break): v2 and v3 cannot peer at all.
- **Limits (kept, not fixed):** **Same-batch race.** Classification reads the first-seen table as of the start of a tick's batch: a vote conflicting with another vote in the SAME batch is not classified as evidence until the first vote in the batch has been marked seen. The second vote still reaches the engine immediately afterwards in the same tick (and the `DoubleSign` outcome broadcasts the bundled pair), but the sim's batch pre-scan is not replicated here. The sim test shows the cross-step race is closed; the within-tick ordering is a best effort. **Adversary-controlled delivery.** As ADR-053 already states, no gossip priority can help against an adversary that controls delivery order — the priority lane assumes the network, not the adversary, schedules messages. The adversarial-delay sim test demonstrates exactly this limit. **No finality delay.** This ADR implements the lane only. Whether finalization should additionally wait for evidence (the finality-delay question) is a separate decision pack.
- **Consequences:** new nodes gossip evidence at most once per violation, with minimal delay, and can act on a pair without ever seeing the first vote bare. Wire break: v3 nodes cannot peer with the live Part D chain (v2). This lands with the next genesis / fresh chain, never by upgrade — the coordinator decides when. `Gossip` grows one bounded table (`seen_votes`, pruned by height). This implements option C of the finality-delay decision pack (the evidence path + first-class evidence message). The Δ measurement step can proceed once this binary is on a testnet; the delay decision (A vs B) still awaits Boss.
- **Verification:** `sicash-networking --release`: 24 passed (incl. the existing Hello/version and TLS gossip tests; no new networking test was needed — the round-trip is covered by the node test below). `sicash-node --release gossip::`: 6 passed — dedup keeps conflicting votes distinct, classification (conflicting vote and bundled pair are evidence; same vote / other voter are not), violation-key dedup of the bundled pair (including the swapped-order pair), prune dropping old vote records. `sicash-node --release evidence_message_records_double_sign_without_first_vote`: 1 passed — a node that never saw the first vote records the double-sign from the bundled pair alone; a non-conflicting pair records nothing; a duplicate pair still leaves exactly one engine entry; the bare votes arriving afterwards resolve to the same single entry. `sicash-consensus --release evidence_priority`: 2 passed — the adversarial sim test still closes under random delay (40 seeds, priority on) and still demonstrates the race with the lane off; the next-step delivery mechanism test passes. Finished in 777.69s (the runtime is dominated by per-engine RandomX cache init, ~7s CPU each × 320 sim engines under load — a pre-existing property of the test, not of this change; the sim code was not touched). Two earlier attempts were killed by cell/runtime restarts before finishing, with no failure observed.
- **Full record:** `docs/phase-d/w5-gossip-pruning/adr-gossip-priority-lane.md`.

---

## ADR-101 — Bucket pruning: settle-then-prune (Q-16(b) follow-up) (implementer decision, 2026-12-01)

- **Status:** accepted (2026-12-01, Phase D worker W5). Consensus change: the state root changes. NOT live: the live Part D chain cannot adopt it in place. Decides Q-16(b) follow-up — per-epoch point buckets are pruned.
- **Context:** `State::epoch_points` is a `BTreeMap<(epoch, Address), u64>` holding every point ever earned, per epoch and claimant. It is committed by the state root (count + entries in the encoding), so pruning it is a consensus change, not local bookkeeping: every node must prune the same buckets at the same advance or the roots diverge. The buckets grow without bound — one entry per (epoch, claimant) forever, roughly one epoch per day — while only the last few epochs' buckets are ever read: `settle_epoch_rewards(epoch)` reads ONLY epoch `epoch`'s buckets, at the advance to `epoch + 3` (`SETTLEMENT_DELAY_EPOCHS = 3`); a dispute that revokes a point (`ClaimDispute`, upheld re-verification) subtracts from the bucket of the claim's `verified_epoch` — but only while the dispute window is open: `current_epoch <= verified_epoch + DISPUTE_WINDOW_EPOCHS` (`DISPUTE_WINDOW_EPOCHS = 2`). Nothing else in the state machine reads old buckets. The `points` map (lifetime points, separate) is untouched by this ADR.
- **Decision:** settle-then-prune, in the same deterministic advance. In `State::advance_epoch`, at the advance to `new_epoch`, the epoch `settle = new_epoch - 3` is settled first (`settle_epoch_rewards(settle)`), then its buckets are pruned immediately (`prune_epoch_points(settle)` — retain buckets with epoch strictly greater than `settle`). This is safe exactly because the dispute window has already closed: at the advance to e+3, `current_epoch` becomes e+3, so no dispute for a claim verified in epoch e can be accepted afterwards, and settlement has already read the buckets. There is no window in which a bucket is needed after it is pruned, and no pending ledger is needed — the design the constraint required. Pruning happens inside `advance_epoch`, the single choke point every node applies identically (`apply_block` via `advance_to_height`, and block builders on scratch state), so every node prunes the same buckets at the same block and computes the same state root. A node replaying from genesis prunes at the same advances and lands on the same roots. **Bound.** After the advance to epoch N, the retained buckets are epochs N-2, N-1, N (the two unsettled epochs plus the current one). Bucket storage is O(3 epochs × claimants per epoch) however long the chain runs. Buckets are only ever created for the current epoch (`ClaimVerify`) or adjusted for epochs inside the dispute window, so nothing outside that window can appear. **What is lost.** Per-epoch point totals for pruned epochs are no longer queryable from state — only the paid-out balances remain. Consequences, accepted deliberately: `settled_points_in_epoch` is DELETED. With pruning it could only ever report 0: it returned the total once `current_epoch > epoch + 2`, but the advance to `epoch + 3` settles and prunes that epoch in the same step. Settlement is now asserted on the balances (the money moved), which is the stronger check anyway. `points_in_epoch` / `epoch_points_total` return 0 for pruned epochs. The RPC view that iterates `epoch_points` shows only retained epochs. No settled-totals ledger was added. One entry per epoch forever would have preserved the query, but it would re-introduce unbounded (if slow) growth to save a query with no production consumer. If a future need for historical per-epoch totals arises, it belongs in an archive/index outside consensus state, not in the state root.
- **Alternatives considered:** prune without settling first (prune at e+2, settle from a snapshot): rejected — it needs the pending ledger ADR-088 ruled out, or it pays revoked points. Prune later (e.g. at e+10): keeps more history queryable but the same consensus change for a weaker bound; the dispute window closes at e+2, so e+3 is the earliest safe point and the natural one — settlement already visits the epoch then. Never prune, archive off-chain: leaves unbounded state-root growth; rejected for a chain meant to run for years.
- **Consequences:** consensus change: the state root after the first prune differs from the pre-prune binary's root for the same logical state. A live chain cannot adopt this in place; it lands with the next genesis (fresh chain, new chain id). A node migrating from an old snapshot converges on prune at its next advance, but its root differs from a fresh node until then — migration by snapshot is NOT supported; the coordinator must do a fresh launch. Interaction with ADR-105's `issued_total` (same tree, concurrent work): settlement records issuance in the cumulative ledger in the same call that precedes pruning. The two changes compose — pruning touches only `epoch_points`, issuance only `issued_total` — and the long-run test below verifies balances, which both changes affect, stay exact.
- **Verification:** `sicash-core --release per_epoch_point_buckets_and_settlement`: 1 passed — updated to assert settlement on balances (epoch 0 pays 3-of-5 points pro-rata at the advance to epoch 3; epoch 0's buckets are pruned, epoch 1's survive). `sicash-core --release epoch_point_buckets_stay_bounded_over_a_long_run`: 1 passed — 40 epochs, one claimant (1 point) per epoch: bucket count stays at 2 (epochs 38, 39 retained; 0..=37 settled and pruned) instead of 40; every settled epoch's claimant balance equals exactly the formula pool (daily pool minus 5 per PoW block in the epoch); unsettled epochs paid nothing; an identical second run lands on the same state root.
- **Full record:** `docs/phase-d/w5-gossip-pruning/adr-bucket-pruning.md`.

---

## ADR-102 — Relayer incentives (B6) (implementer decision, 2026-12-01)

- **Status:** mechanism decided (simulation) (2026-12-01, Phase D worker W6). Fee VALUES and set-update funding are a DECISION PACK for Boss (see below). Do NOT treat the numbers below as decided — the policy defaults to zero and every number in the simulation is a test parameter. The bridge stays simulation/testnet-only (ADR-045): nothing here authorizes real value.
- **Context:** B6 (OPEN_QUESTIONS.md). The relayer was a stub with no fees (ADR-042): withholding a certificate is safe but illiquid, and liveness is unmodelled. ADR-055 added a second incentive question: set-update liveness — a destination that stops updating its tracked set is exposed to forgery by a rotated-out set within its 100-height staleness window. The bound forces the issue (mints stop unless the set is refreshed); it does not solve a destination that never refreshes. This ADR decides the fee mechanism and names what it does not decide.
- **Decision:** sender-pays, quoted at lock/burn time, fixed per message. The locker (lock direction) or the burner (burn direction) pays the delivery fee. The fee is `flat + amount * bps / 10_000`, capped at `max_fee` when one is set, computed once when the message is created and never repriced while it is in flight. A fixed quote is what makes the escrow exact: the payer knows the cost before locking, and the relayer knows the reward before delivering. Escrowed in native, on the escrowing chain, as ordinary transfers. The fee moves payer → pair-owned escrow account at lock/burn time, and escrow → delivering relayer on the first successful delivery. The escrow account is an ordinary account on the chain; there is no new ledger and no state-machine change, so the supply books still close (the fee is a balance, like any other). The fee for a lock is escrowed in source-native on the source chain; the fee for a burn is escrowed in destination-native on the destination chain. Paid on first delivery only. The mint/release that first applies the message pays the fee. A duplicate delivery is rejected as a replay by the state machine and pays nothing — there is no double-pay by construction, and no second relayer can claim the same fee after the first delivery lands. Reclaimable after 100 heights with no delivery. If nobody delivers within `BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS = 100` heights on the escrowing chain, the payer may reclaim the fee. The timeout mirrors the light-client staleness bound (100 heights), so a fee outlives any certificate that can still be delivered under the tracked set, and no longer. A delivery after reclaim still mints/releases — the message is still valid — it just pays no fee. The reclaim bounds the locker's loss from withholding to the lock's illiquidity, never the fee. Withholding earns nothing. A relayer that withholds a certificate forgoes the fee and the payer reclaims it. Withholding is not slashed (it is safe-but-illiquid, not a fault — see ADR-103); it is priced out, not punished. Liveness is a race, in production. Delivery is permissionless: any relayer may deliver any certificate, and the first valid delivery wins the fee. That race is what buys liveness — a withholder is routed around by the next relayer, not waited on. The simulation has ONE relayer identity, so the race degenerates to "delivery wins"; the multi-relayer race itself is not modelled (see below).
- **What the simulation implements:** in `crates/sicash-bridge` (`pair.rs`; no state-machine change): `FeePolicy { flat, bps, max_fee }` with `fee_for(amount)` (saturating, capped). Default is zero — with the default policy the pair behaves exactly as before. `BridgePair::set_fee_policy`, `fee_escrowed_total()`, `fees_paid_total()`, `escrow_address()`. `lock` / `burn` escrow the fee first (after a balance pre-check: the locker must cover amount + fee, refused before anything lands), keyed by the message id the lock/burn will carry — the lock/burn nonce is known before the transfer (the transfer consumes nonce `n`, the lock nonce `n + 1`), so the escrow is recorded under the exact id the certificate will have. If the lock/burn then fails (unreachable after the balance check, barring a state-machine bug), the fee stays escrowed under that id and is reclaimable after the timeout — never lost, never silently kept. `mint` / `release` pay the fee on the first successful delivery (`pay_fee`); a failed payment keeps the escrow in place (retryable, reclaimable) and never fails the delivery that already landed. `reclaim_fee(message_id)` — refused before the timeout (`FeeNotYetReclaimable`), missing afterwards (`FeeEscrowNotFound`), pays the payer in full at/after the timeout.
- **What this does NOT close:** **Multi-relayer race.** One relayer identity in the simulation. A second relayer identity (separate key, separate submission path, competing for the same fee) needs pair support for multiple submitters and is follow-up work. **Set-update liveness.** A set update is also a transaction someone must submit — and the fee above does NOT cover it: the fee is per lock/burn message, and a set update carries no message and no payer. A destination whose set goes stale stops minting even when relayers are paid. See the decision pack, question (2). **Fee values.** Flat / bps / cap are policy parameters, not decided values. The simulation uses flat 10 and (5 + 1%, cap 12) only as test numbers. **Production fee payment.** In production the fee cannot be two separate transactions (lock, then fee transfer): a lock visible before its fee is escrowed can be delivered before the fee exists. The production form is one atomic step — a `BridgeOp::Lock` carrying a fee field, with the state machine moving amount + fee in the same transition. The simulation's two-step is an approximation; do not carry it into a real bridge. **Deduct-from-mint alternative.** The fee is paid ON TOP of the amount (the recipient gets the full amount). The alternative — deduct the fee from the minted amount (recipient gets amount − fee) — needs a state-machine change to the mint transition and is not implemented. See the decision pack, question (4).
- **Decision pack — needs a Boss decision (NOT decided here):** (1) **Fee values.** Flat, bps, and cap per message — in what token units, and who sets them (fixed protocol constants? per-pair governance? market-priced by relayers?). The economics (relayer operating cost vs. locker willingness to pay vs. dust-message spam) cannot be derived from the mechanism alone. (2) **Who funds set-update delivery.** Options: (a) the chains' treasuries pay a per-update bounty; (b) a per-pair subscription (lockers pre-fund an update pot at pairing); (c) the relayer who delivers a set update takes a cut of the next mint fee; (d) no incentive — updates are a public good validators run themselves. Each has a different failure mode (a starves if the treasury empties; b needs a funding transaction; c delays the update until the next mint; d is the status quo that ADR-055 already flagged). No recommendation is made here — the failure mode is the decision. (3) **Timeout value.** 100 heights mirrors the staleness bound. Confirm it, or re-derive it from the source chain's block time and the relayer market's actual delivery latency once either is measured. (4) **On-top vs deduct-from-mint.** On-top is implemented (simpler, no consensus change). Deduct-from-mint makes the recipient pay and needs the state machine to split the mint. The choice is economic (who bears the cost) as much as technical.
- **Alternatives considered:** *Deduct the fee from the minted amount:* rejected for this phase — it changes the mint transition (consensus change) for a question that is economic first. Revisit if on-top proves unworkable (e.g. lockers refuse to pre-fund fees for large locks). *Bond/slash relayers for withholding:* rejected — withholding is safe-but-illiquid, not a fault; there is no attribution (a relayer that never saw the certificate is indistinguishable from one that withheld it), and a bond without attribution punishes the honest. Liveness is bought by the race, not by punishment. *Protocol-funded relayer subsidy (treasury pays per delivery):* rejected — there is no treasury and no issuance earmarked for it, and a subsidy without a payer is a liability, not an incentive. *No fee (status quo):* rejected — it leaves liveness unmodelled, which is exactly the B6 gap this ADR was asked to close.
- **Verification:** 5 new tests in `pair.rs`: `fee_paid_on_first_delivery_only`, `fee_proportional_and_capped`, `fee_withheld_stays_escrowed_and_reclaimable_after_timeout`, `zero_fee_default_unchanged`, `locker_who_cannot_cover_fee_is_refused_before_anything_lands`. (Coordinator note: W6's final report was lost to a runtime error, not a worker failure; the coordinator verified the work product on disk — the code, tests, and ADR files are complete — and the full release suite at integration is the verification of record.)
- **Full record:** `docs/phase-d/w6-bridge-reconcile/adr-relayer-incentives.md`.

---

## ADR-103 — Bridge fraud handling and recovery (B6) (implementer decision, 2026-12-01)

- **Status:** mechanism decided (simulation) (2026-12-01, Phase D worker W6). In-state fraud evidence, halt authority, and bridge-fault slashing are a DECISION PACK for Boss (see below). The bridge stays simulation/testnet-only (ADR-045): nothing here authorizes real value.
- **Context:** B6 (OPEN_QUESTIONS.md). The state machine already rejects forged certificates — field binding (the message must match the signed source transaction), Merkle inclusion, finality proof against the tracked set, replay protection — so a forged mint cannot land whether or not anyone is watching. What did not exist: (a) a record that a fraud attempt happened (evidence), (b) any consequence for the forger (slashing), (c) any procedure for a halted bridge (what "halted" means, who halts, how recovery proceeds). This ADR decides (a) and (c) at the simulation level and names (b) as undecided.
- **Decision — fraud evidence: the rejected certificate IS the evidence.** A fraud attempt is a certificate that fails verification — at the orchestrator gate (`verify_certificate`) or in the state machine (field binding, inclusion, finality) — recorded as `(message_id, rejection)`. The rejection is the evidence: it names exactly which check caught the forgery (empty proof, bad signature, unknown voter, no quorum, stale set, certificate mismatch, inclusion failure). The forged certificate itself is preserved with the entry (the pair holds the certificate the caller submitted), so the evidence is independently re-checkable: anyone can re-run the same verification and get the same rejection. **A replay is NOT fraud.** A duplicate delivery of a valid certificate is expected behaviour (relayers retry; networks duplicate) and is rejected as a replay by the state machine. Logging replays as fraud would drown the log in noise and let anyone frame an honest relayer by re-delivering its certificate. The log records verification failures only. **A halt refusal is NOT fraud.** Refusing delivery because the bridge is halted says nothing about the certificate. It is not logged. **The state machine is the enforcement point, the log is observability.** A forged certificate cannot mint whether or not anyone logs it. The log exists so an operator can see the attempt, attribute it, and decide whether to halt — it does not make the rejection any stronger.
- **Decision — halt: an operator circuit breaker that gates delivery only.** `BridgePair::halt(reason)` refuses every `mint` / `release` with `BridgeHalted` until `resume()` is called. The halt gates delivery ONLY: locks, burns, and set updates keep working while halted. That asymmetry is deliberate — a halt that also stopped locks would strand lockers with no way to act, and a halt that stopped set updates would make recovery impossible (recovery needs a set update; see below). The halt is an operator judgment call, not an automatic trigger. A single forged certificate must NOT halt the bridge automatically: forging a certificate is cheap (anyone can submit a bad one), so an automatic halt on first fraud would let anyone halt the bridge at will — a denial-of-service with a one-transaction cost. The operator halts on a pattern (repeated forgeries, a suspected compromised validator set, a stalled source chain), not on one entry. The halt reason is recorded (`halt_reason`) so a later reader knows why delivery stopped.
- **Decision — recovery procedure (the drill).** When the bridge is halted, recovery proceeds in this order — each step is exercisable in the simulation, and the drill test runs all of them: (1) **Halt.** `halt(reason)`. Delivery stops; the backlog of undelivered certificates keeps growing on the source chain (locks keep landing). (2) **Diagnose.** Read the fraud log (what was forged, which check caught it), run `reconcile()` (do the books balance?), and check the tracked set's age (is the destination's set stale for the source chain's current height?). (3) **Refresh or rotate the set.** If the diagnosis points at the validator set — a rotation the destination has not learned, or a set old enough that its keys may be compromised — deliver a set update (`refresh_*_tracked_set`, or `rotate_*_validators` + update). This step works while halted, by design. If the diagnosis points elsewhere (a single forged certificate, a relayer bug), skip it: the set is fine. (4) **Resume.** `resume()`. Delivery is allowed again. (5) **Drain the backlog.** Deliver the pending certificates in order (the relayer's queue is untouched by the halt). Each delivery re-verifies against the (possibly refreshed) set; any certificate that no longer verifies is rejected and logged, not forced through. (6) **Post-mortem.** The fraud log entries from the incident are the post-mortem's input: which messages were forged, whether any valid message was caught in the halt, and whether the books balanced throughout (`reconcile().balanced` at every step).
- **A staleness trap in step 3 (found while writing the drill):** a refresh taken AFTER later locks land makes the tracked set newer than the earlier locks' headers — and the staleness bound refuses a header older than the tracked set ("a set from the future cannot have finalized that header"). So the refresh must be taken at the height of the oldest undelivered lock, or the backlog must be drained in height order with a refresh before each height band. In the drill: refresh first (current as of the first lock's height), then lock the second message, then resume and drain both. A recovery runbook that refreshes "to latest" and then drains old locks will fail closed — correctly, but confusingly if the operator does not know why. This trap is a property of the symmetric staleness bound (ADR-055), not of the halt, and it belongs in the runbook.
- **What the simulation implements:** in `crates/sicash-bridge` (`pair.rs`; no state-machine change): `FraudAttempt { message_id, error }` and `BridgePair::fraud_log` (recorded by `mint` / `release` on verification or submit failure, except replays and halt refusals). `BridgePair::halt(reason)` / `resume()` / `is_halted()` and `BridgeError::BridgeHalted`. Tests (`pair.rs`): `forged_finality_is_logged_as_fraud` (empty proof → `LightClient(EmptyProof)`, logged), `tampered_message_is_logged_as_fraud` (amount 400 → 900 → `BridgeCertificateMismatch`, logged), `replay_is_not_fraud` (double mint → replay error, log stays empty), `halted_bridge_refuses_delivery_and_recovers` (halt → refusal, refresh + lock-while-halted, resume, drain both, books balanced).
- **What this does NOT close:** **In-state fraud evidence.** The log lives in the pair (the orchestrator), not in consensus state. A node that bypasses the orchestrator and submits a forged mint directly gets rejected by the state machine — but the rejection leaves no in-state record. Whether a `FraudEvidence` transaction should exist (and what it would do) is decision (1) below. **Bridge-fault slashing.** There is no slashing for bridge faults: no offense is defined, no stake is attributable, no amount is set. See the decision pack, question (3). Note the attribution problem: a forged mint certificate is submitted by whoever submits it, and submission is permissionless — the forger is not necessarily a validator, and the submitting relayer may be an innocent carrier of someone else's forgery. Slashing the submitter punishes the messenger. **Halt authority.** In the simulation the operator halts by calling a method. In production "the operator" needs a definition (a key? a validator vote? an automatic rule with a threshold?). See the decision pack, question (2). **Validator equivocation as a bridge fault.** A validator that double-signs precommits IS slashable through the existing equivocation path (ADR-013/ADR-015) — that is consensus evidence, not bridge evidence. What the light client does not do yet is TRACK equivocation (see ADR-104): a set update attested by a quorum that includes a known equivocator is still accepted. The fraud log does not cover that case; the equivocation design does.
- **Decision pack — needs a Boss decision (NOT decided here):** (1) **Should a `FraudEvidence` transaction exist in-state, and what does it do?** Options: (a) record-only (the evidence is committed to by the state root, for later adjudication, with no immediate effect); (b) record + halt (submitting valid fraud evidence halts delivery until an operator resumes); (c) no in-state evidence — the orchestrator log plus the state machine's rejection is enough. (b) is the dangerous one: if anyone can submit evidence, anyone can halt the bridge — the same DoS as automatic halt, one transaction cheaper. If (b), evidence submission needs its own authorization (a bond? a validator signature?). (2) **Who may halt?** Options: (a) a single operator key (simple, centralised, the key is a target); (b) a validator vote (decentralised, slow — a halt that needs a vote may arrive after the damage); (c) automatic on a threshold (e.g. N fraud attempts in M heights — needs the threshold decided, and the DoS analysis from "Halt" redone for the threshold). No recommendation is made here. (3) **Bridge-fault slashing: what offense, whose stake, how much?** Candidate offenses: (i) a validator whose precommits attest a forged set update (equivocation-adjacent — already covered by the equivocation path, not a new offense); (ii) a relayer that delivers a certificate it knew was forged (unknowable — knowledge cannot be proven from the certificate); (iii) none — the bridge's safety comes from verification, not punishment, and the only consequence of fraud is the failed delivery. The honest assessment: (iii) is the coherent default given the attribution problem, and (i)/(ii) need a proposer to show how attribution works before they are decided.
- **Alternatives considered:** *In-state pause flag (a consensus `BridgeOp::Pause`):* rejected for this phase — it is a consensus change that needs the governance design of decision (2) first. The orchestrator halt models the procedure; the enforcement point can move in-state once the authority is decided. *Automatic halt on first fraud:* rejected — one forged certificate is cheap to produce, so it hands any attacker a one-transaction bridge halt (denial-of-service). Halt stays an operator judgment call. *Slashing the submitting relayer:* rejected — submission is permissionless and the submitter may be an innocent carrier; punishing the messenger does not attribute the forgery and discourages honest relaying. *No fraud log (rejection is enough):* rejected — without a record the operator cannot distinguish one probe from a campaign, and cannot write the post-mortem the recovery procedure needs. The log is cheap and the rejection is unchanged.
- **Full record:** `docs/phase-d/w6-bridge-reconcile/adr-bridge-fraud-recovery.md`.

---

## ADR-104 — `next_validators_hash` header field + light-client equivocation tracking (B6 / ADR-055 follow-up) (DESIGNED, NOT IMPLEMENTED, 2026-12-01)

- **Status:** designed, NOT implemented (2026-12-01, Phase D worker W6). This is a follow-up note with a complete landing spec, not a landed change. Do NOT deploy it: it is a BREAKING header change that needs a fresh launch (see below). One mechanical piece IS implemented: the canonical validator-set hash (`TrackedValidatorSet::hash()`, below).
- **Context:** ADR-055's honest limits. The light client cannot check that a claimed new set is the set the attesting header's state root commits — the destination holds no source state. A set update is attested by a precommit quorum of the previously tracked set over a header whose state root commits the new set; the trust is in that quorum, the same trust a Tendermint light client places in the set it already trusts to attest the next set. A `next_validators_hash` header field would close the gap. Equivocation is likewise not tracked by the light client: a precommit quorum is counted as-is, without excluding double-signers (cf. ADR-013, which applies inside the engine's own tallies), so a set update attested by a quorum that includes a known equivocator is accepted.
- **Design — the field:** `BlockHeader` gains `next_validators_hash: Hash` (32 bytes), appended at the END of the canonical header encoding, after `target`: `... || nonce(u64 BE) || target(32) || next_validators_hash(32)`. Total: 228 → 260 bytes; `BLOCK_HEADER_LEN` 228 → 260. **Value semantics (Tendermint-style):** the hash of the validator set that will be active at `header.height + 1`, computed from the state AFTER the block at `header.height` is applied — i.e. the set the header's own `state_root` commits. The block builder computes it from the post-block state; it is not a free-form annotation. **Canonical set hash (IMPLEMENTED):** `TrackedValidatorSet::hash()` in `sicash-core::bridge` — `SHA-256(b"sicash-validators-v1" || count(u32 BE) || per validator, in address order: address(32) || public_key(32) || power(u128 BE))`. The chain id and `as_of_height` are deliberately NOT hashed: the hash commits to the SET, and the height is checked separately. The set is stored in address order, so the same set always hashes the same way regardless of the order it was built in. **The check it enables (in `SetUpdate` handling, `sicash-core::bridge`):** `hash(new_set) == header.next_validators_hash` AND `new_set.as_of_height == header.height + 1`. Note the second half CHANGES the current rule: today `new_set.as_of_height == header.height` (ADR-055). With the field, the attesting header at height `h` commits the set active at `h + 1`, so the update's set is current as of `h + 1`. Both halves must change together — checking the hash against the old `as_of_height` rule would accept a set the header does not commit. **Why the header must carry it (and not the transaction):** the mint/release transaction already carries the header. If the set hash were carried in the transaction instead, the submitter could claim any hash — the check would be self-attested. In the header, the hash is committed by the source chain's own block production (and by the precommit quorum that finalizes the block), so a destination that trusts the quorum for finality can trust the hash for the set.
- **Design — equivocation tracking (design only):** **Evidence:** two precommits from the same voter, same height, same round, different block hashes (with valid signatures over both votes). Either precommit is already verifiable with the existing vote-signing payload; the evidence is the pair. **Submission:** a new `BridgeOp` variant carrying the evidence pair, OR consensus evidence carried in the block (the engine already tracks double-sign evidence for its own set, ADR-013/ADR-015). Which carrier is a decision for the landing worker — the bridge op keeps it destination-local, the consensus path reuses the engine's evidence store. Not decided here. **State:** the set of proven equivocators per tracked source chain, in the destination's bridge ledger (alongside `tracked_sets`). **Verification rule (proposed, not decided):** an equivocator's power is excluded from the NUMERATOR only — their precommits never count toward quorum — while the quorum threshold (denominator) is unchanged. A proof that needs equivocator power to reach quorum is rejected. Consequence, stated plainly: a set with more than one-third equivocating power can never reach quorum again, so the bridge halts for that pairing until a set update moves to a clean set. That is fail-closed and consistent with the halt/recovery procedure (ADR-103), but it is a liveness trade — the landing worker must confirm the rule, not just implement it. **What it does NOT do:** it does not slash anyone. Slashing for bridge faults is a separate decision (see ADR-103, decision (3)); equivocation proven to the light client is evidence for a future slashing decision, not a slash by itself.
- **What is implemented now:** `VALIDATOR_SET_HASH_DOMAIN` (`b"sicash-validators-v1"`) and `TrackedValidatorSet::hash()` in `crates/sicash-core/src/bridge.rs`, with the test below. This is the pure, self-contained half: it depends on no header change and no block-builder wiring, and the future `SetUpdate` check will call it. It does not by itself close the gap — nothing checks the hash yet, because there is no field to check it against.
- **Why it is NOT implemented now:** **The field is not a clean encoding change within this worker's area.** `BlockHeader { ... }` is constructed literally at 36 sites in 14 files: `sicash-core/src/state.rs` (10), `sicash-node/src/node.rs` (5), `sicash-core/src/types.rs` (5), `sicash-consensus/src/engine.rs` (5), `sicash-core/src/bridge.rs` (3), `sicash-node/src/store.rs` (1), `sicash-node/src/main.rs` (1), `sicash-networking/src/lib.rs` (1), `sicash-core/src/block_daa.rs` (1), `sicash-consensus/src/sim.rs` (1), `sicash-consensus/src/codec.rs` (1), `sicash-bridge/src/pair.rs` (1), `sicash-bridge/src/chain.rs` (1), `sicash-consensus/src/participation.rs` (1). Every one needs the field — including `node.rs` and `main.rs`, which are outside this worker's area, and the consensus engine, which owns block building. **A zero field is worse than no field.** The value must be populated by block builders from the post-block state (node/engine). Adding the field with a zero default would make every set update fail its hash check — or, if the check tolerated zero, would teach the light client to accept an unchecked set, which is worse than the current quorum-trust. The field and its population must land together, in one change, with the builders. **The check changes `SetUpdate` semantics** (`as_of_height == header.height + 1`), which needs its own test updates (the rotation/refresh tests in `sicash-bridge` assume the current rule).
- **Landing spec (for the worker that implements it):** (1) `sicash-core/src/types.rs`: add `next_validators_hash: Hash` to `BlockHeader`; append it to `encode()` and `encode_without_nonce()` (the PoW input binds the miner to the set hash too — the field is part of the header the miner's solution commits to); update `BLOCK_HEADER_LEN` to 260 and the encoding doc comment; update every `BlockHeader { ... }` literal (36 sites). (2) Block builders (`sicash-node/src/node.rs`, `sicash-consensus/src/engine.rs`, `sicash-bridge/src/chain.rs` for the simulation): compute the field from the post-block state as `TrackedValidatorSet::hash()` over the state's validator set at that height. The simulation's `SimChain::tracked_set()` already builds the set; its hash is the field value for sim blocks. (3) `PROTOCOL_VERSION` 1 → 2 (ADR-056: exact equality; a breaking change bumps it). A node rejects a block whose version differs. (4) `sicash-core/src/bridge.rs` `SetUpdate` handling: add the hash check + the `as_of_height == header.height + 1` rule; update the ADR-055 text that states the current rule. (5) `PROTOCOL_SPEC.md` §2 (header encoding) and §14 (bridge): add the field, the set-hash formula, and the new `SetUpdate` rule. (6) Tests: rotation end-to-end with the hash check on (a forged `new_set` with a valid quorum proof is now rejected by the hash, not just by the quorum); a set update with a stale `as_of_height` is rejected; `BLOCK_HEADER_LEN` and round-trip encode tests. (7) **BREAKING — fresh launch required.** A header change is not adoptable in place: the live Part D chain (chain `6001401926297059332`) is NOT compatible and is NOT touched. The field lands with the next genesis / protocol version, like the Phase 13 header change (196 → 228 bytes), never by upgrade.
- **Alternatives considered:** *Carry the set hash in the mint/set-update transaction instead of the header:* rejected — self-attested (see above). The header is the only place the source chain itself commits the value. *Hash the full post-block state instead of just the validator set:* rejected — the destination cannot verify a state hash without the state; the point of the field is a compact commitment to exactly the set the light client needs. *Keep quorum-trust (status quo):* the honest fallback — the gap is bounded (the attesting quorum is the set the destination already trusts; a forged set needs a quorum of the trusted set to sign for it). This ADR does not claim the gap is actively exploitable; it records the design so the close is specified when a header change is next scheduled anyway.
- **Verification (implemented half):** `validator_set_hash_is_deterministic_and_set_sensitive` PASS (same set / reordered input → same hash; chain id / height → same hash; different power, member, or subset → different hash; the count is hashed first, so no prefix collision).
- **Full record:** `docs/phase-d/w6-bridge-reconcile/adr-next-validators-hash.md`.

---

## ADR-105 — Cumulative-issuance ledger (`issued_total`) + supply-reconcile follow-ups (ADR-060/086) (implementer decision, 2026-12-01)

- **Status:** accepted (2026-12-01, Phase D worker W6, integrated by the coordinator). Closes the supply-reconcile follow-ups from ADR-060/086. State-encoding change: the state root changes; lands with the next genesis (fresh launch, new chain id), never by upgrade.
- **Context:** ADR-060 introduced the cumulative `slashed_total` ledger (Phase 12) so the supply equation could account for slashed stake, but the other side of the equation — cumulative issuance — was not in state: the operator-facing `supply-reconcile.sh` took `--slashed` from the operator (an input that could be wrong), and there was no in-state record of how much native supply the state machine had ever created. The Phase D brief asked for: PROTOCOL_SPEC §2.5 spec for `slashed_total`; `supply-reconcile.sh --slashed`; a `supply_reconcile.rs` test extension; and a cumulative-issuance ledger in state.
- **Decision:** a new state field `State::issued_total: Amount` (u128), appended LAST in `State::encode` after the transition fields (append-only rule). Every unit of new native supply the state machine creates — the settled point rewards (`settle_epoch_rewards`) and the PoW block rewards (`credit_block_reward`) — adds exactly the credited amount here, via `checked_add` computed before the mutation (so the total only moves when the credit itself succeeds). It never decreases and starts at zero at genesis. It counts what was actually credited, never the scheduled pool: an epoch whose pool is never paid (no points, or a zero pool) issues nothing, and a zero block reward credits nothing and records nothing. Field positions (for tooling; there is no `State::decode` — state is rebuilt by replaying blocks, ADR-086): `slashed_total` is the 16 bytes at `len-80..len-64` (64 bytes follow it: three Phase 12 genesis parameters, three Phase 13 transition fields, `issued_total`); `issued_total` is the trailing 16 bytes, `len-16..len`. Both are big-endian `u128` and both are committed to by the state root. The supply equation (§2.5) is now: `genesis_total + issued_total = SUM(all account balances) + SUM(all bonded stake) + SUM(all unbonding stake) + total burned (mining + fee + bridge ledgers) + bridge locked native (still native supply, just locked) + slashed_total`. Wrapped bridge balances are a separate token and never enter this equation (ADR-040). PROTOCOL_SPEC.md §2.5 is updated with the full encoding tail from `slashed_total` onward, the field positions, and the equation (spec text: `docs/phase-d/w6-bridge-reconcile/supply-reconcile-spec-text.md`). `scripts/supply-reconcile.sh --slashed` is NOT operator-supplied any more: the state carries the cumulative `slashed_total` ledger, and the script reads both `slashed_total` and `issued_total` from the node's `node_status` RPC. `--slashed N` remains as an explicit override only; if the node does not expose `slashed_total`, the script dies loudly and tells the operator to pass `--slashed` explicitly — it never assumes 0.
- **Integration note (coordinator):** appending `issued_total` after the Phase 13 transition fields shifted the encoding tail, which broke the pre-existing test `state_encode_roundtrip_with_transition_fields` (it read the transition fields from the last 24 encoding bytes and saw 43,200 — the height threshold — where it expected `u64::MAX`). The coordinator fixed the test at integration to read the transition fields from `len-40..len-16` and to assert the trailing 16 bytes (`issued_total`) are zero by default. The `slashed_total` round-trip test already read from the corrected position (`len-80..len-64`). W1's fork decoder (`fork::decode_state`) reads `issued_total` as the final field, so it composes with this change.
- **Verification:** `issued_total_encode_roundtrip_and_state_root` and `issued_total_starts_zero_and_counts_block_rewards` (new, `sicash-core`); the `supply_reconcile.rs` test extension and the `supply-reconcile.sh` `--slashed` behaviour are covered by the full release suite at integration. (Coordinator note: W6's final report was lost to a runtime error, not a worker failure; the coordinator verified the work product on disk and the full release suite at integration is the verification of record.)
- **Full record:** `docs/phase-d/w6-bridge-reconcile/supply-reconcile-spec-text.md` (spec text integrated into PROTOCOL_SPEC.md §2.5); code in `crates/sicash-core/src/state.rs` (`issued_total` field, encode, `credit_block_reward`, `settle_epoch_rewards`), `crates/sicash-node/src/rpc.rs` (`node_status` exposes both ledgers), `scripts/supply-reconcile.sh`, `crates/sicash-node/tests/supply_reconcile.rs`.

---

## ADR-106 — Vote-split liveness fix: (block hash, round) proposal gossip identity + randomized PoW proposal delay (implementer decision, 2026-12-02)

- **Status:** accepted (2026-12-02, vote-split fix worker). Two-part fix; engine rules untouched.
- **Context:** the live Part D public testnet (chain `6001401926297059332`) stalled at height 732 on 2026-12-01 18:27 UTC and never recovered: both nodes agree on height 732 and state root `e03c7c12…` (no fork), bonded 2,425 / 2,335 (total 4,760, quorum 3,174 — neither node alone can finalize), and the bootstrap journal shows 31× `own proposal rejected: a different proposal (…) was already accepted for this round` in the stall window, each with a distinct proposal hash. Investigation (`docs/vote-split-investigation/code-analysis.md`, `log-forensics.md`): in PoW mode the designated-proposer check is skipped, so each node accepts its own solved block first in every round (per-round first-seen-wins, `engine.rs:1033–1039`), prevotes it, and neither tally reaches quorum — nil precommits, round+1, repeat forever. The escape — a valid proposal for a higher round moving the engine to that round (`jump_to_round`, `engine.rs:1041`) — was sealed by gossip: a proposal's identity was its block hash only (`GossipId::Proposal(p.block.hash())`), and `handle_inbound` drops already-seen proposals before the engine sees them (`node.rs:1843–1845`). Since each node re-proposes the SAME solved block every round, after first sight every re-proposal was dropped at any round. The system had exactly one acceptance chance per block hash.
- **Clock check (Step 0, done first):** wall clocks compared back-to-back 2026-12-02 05:32 UTC — VM `1796189529`, bootstrap `1796189532`, VM again `1796189532` (SSH round-trip ~2.5 s): skew ≤ ~3 s. The Layer-2 future-drift suspect (`is_too_far_in_future`, `MAX_FUTURE_DRIFT_SECS = 120`) is RULED OUT — no NTP fix is needed, and the 120 s policy is unchanged. Height-731 header timestamp recovered from a read-only copy of the VM chain log (`/tmp/partd-chain-copy.log`, parsed by the documented header layout): genesis `1796120164`, height 731 `1796149614` (2026-12-01 18:26:54 UTC), Δt = 29,450 s → ASERT D_real ≈ 4,120, k = 12, ~4,096 hashes per solution — confirming the code-analysis DAA estimate (k = 11–12) and ruling DAA out as a contributor.
- **Decision — part 1 (gossip identity):** a proposal's gossip identity is now (block hash, round): `GossipId::Proposal(Hash, u32)` (`crates/sicash-networking/src/lib.rs:539–541,567`). A re-proposal of the same block at a NEW round is a new identity and reaches the peer engine again; the same block at the SAME round is still one identity, so a genuine duplicate in the same round is still dropped exactly once. The engine's per-round first-seen rule is NOT weakened — it is the safety property, and it now gets a fresh chance to apply every round instead of once per block hash. `Gossip::prune_below` updated for the 2-field variant (`Proposal(..)`); nothing else matches on the variant.
- **(a)-alone failure (observed on the local testnet, not assumed):** part 1 alone is NOT reliably convergent, and the fix worker says so explicitly. On the 2-node reproduction testnet the (a)-only binary stuck at height 2 for 6+ min (~200 rounds): its re-proposals DID reach the peer engine every round (38 `rejected proposal` lines per node — the dedup seal was open), but every one was rejected as `DuplicateProposal` because each node still fed its own block to its own engine first in every round. Both nodes tick every 100 ms with 2 s rounds and started together, so their tick phases stay aligned forever and the pre-act inbox window never opens — the per-round chance part 1 re-opens is quasi-static, ~0% per round, not the ~5% an independent-phase model predicts. The unmodified binary behaved the same way (stuck at height 1 for ~6 min), so (a) alone showed no measurable improvement in the instant-solve regime. In the LIVE regime (k = 12, ~3 min per solution) part 1 would likely have sufficed via solve-time asymmetry + the 30 s re-job, but "likely" is not a fix — hence part 2.
- **Decision — part 2 (randomized PoW proposal delay):** in PoW mode only, a node waits a per-round random delay before proposing its own solved block: `pow_propose_delay(seed, height, round)` (`crates/sicash-node/src/node.rs`), uniform in `[0, 1000 ms)`, deterministic splitmix64 mix of the node's per-process OS-entropy seed and the (height, round), drawn fresh every round. The delay is below `ROUND_TIMEOUT` (2 s), so a node with no peer proposal still proposes within the round. Mechanics (the symmetry argument): with independent per-round delays, the earlier node's proposal reaches the peer before the peer's delay expires (transit ~1 ms local, ~100 ms over the live tunnel, vs delays spread over 1,000 ms), the peer accepts it — it holds no proposal yet — and both prevote the same block; the loser then drops its competing job on its own engine's `DuplicateProposal` rejection (`act()`). A round splits only when the two delays fall within one transit of each other (~0.2% per round local, ~19% per round at 100 ms transit), and the next round re-draws — expected resolution ~1 round, not minutes. This is the same idea as Raft's randomized election timeouts: randomize the timing that breaks the symmetry of a repeated split vote. It is local timing policy, not consensus: nodes may run different jitter ranges without forking anything, and the engine, wire format, vote rules, and outsider-mining rule are all unchanged. PoS mode is untouched (designation already prevents the race there).
- **Why this restores liveness (convergence mechanics, assessed before committing):** (1) Solve-time asymmetry — the dominant path at live difficulty (k = 12, ~3 min per solution per node): a node with NO pending solution accepts the first solver's block on arrival in any round and prevotes it, so both nodes prevote the same block and the height finalizes; both nodes hold solutions simultaneously only in the ~2 s round where the second solve lands. (2) Per-round re-delivery (part 1): every round re-opens the first-sight window, and a higher-round re-proposal lets a lagging node `jump_to_round` and adopt the peer's block — the restart round-gap trap's escape, previously sealed by dedup. (3) Randomized proposal order (part 2): the per-round chance from (2) is actually sampled instead of phase-locked at ~0%. (4) The loser drops its competing block: once a node holds the peer's block, its own re-proposal is rejected by its own engine (`DuplicateProposal`), and `act()` DROPS the job and pending solution on that rejection (`node.rs`), so it cannot re-split until it solves a fresh job. (5) The ADR-095 30 s miner re-job bounds any residual split: a fresh job means a fresh block hash and a fresh solve race. Liveness is probabilistic (as in any asynchronous round protocol — no deterministic guarantee is claimed), with expected delay of ~1 round per contested height instead of forever.
- **Alternatives considered:** *(b) Designated proposer in PoW mode (full):* rejected — it would break the tested Phase 13 contract rule that an outsider miner (never bonded, not in the validator set) may propose in PoW mode (`pow_proposal_from_non_designated_miner_accepted`, `engine.rs:2750`): a new miner with no bond could never propose its first block to earn rewards (chicken-and-egg vs ADR-064 auto-bonding). It is also a consensus-rule change, where (a)+(f) is local policy + dedup. The deterministic alternative is recorded for a Boss/coordinator decision if deterministic convergence is ever required — it needs the outsider-mining model decided first. *(b') Designated proposer for validators only (node-level self-gating):* rejected — fixes the 2-validator case but degrades small bonded miners (a 1% miner's designated rounds come ~100 rounds apart, past the 30 s re-job, so its solutions would usually expire unproposed) while an outsider with no bond proposes freely — a perverse asymmetry — and it is a convention the engine does not enforce. *(c) Lock persistence across restart:* rejected — no lock ever forms in the stalled state (a lock needs a prevote quorum first, and none can form in a 51/49 split); persisting it would change nothing. *(d) Round synchronization:* rejected — rounds are already tracked (`highest_round_seen` / `propose_round` exist) and the jump path works at the engine level; sync alone does not change which block each node holds. *(e) Weakening the engine's per-round first-seen rule:* rejected outright — that rule is the safety property; the fix restores its chance to apply, it does not relax it. *(f') Timeout jitter instead of proposal jitter:* considered and not needed — randomizing the round timeout would also decorrelate phases, but only to ~5% per round (the window is ~100 ms of a 2 s round) and it slows uncontested round turnover; proposal jitter gives ~99% per-round convergence locally and leaves the timeout alone.
- **Consequences:** NOT wire-breaking and NOT consensus-breaking. The wire format of `Proposal` is unchanged (it already carries `round`); `GossipId` is a local seen-set key, never serialized, and the engine's acceptance rules are untouched; the proposal delay is local timing, not a rule any peer can observe or disagree on. BUT liveness requires ALL validators on the fix: an old node still dedups by hash alone and proposes with no delay, so an old+new pair can still wedge from the old node's side. The live chain runs the pre-ADR-095 binary anyway and needs a fresh launch (new chain id) regardless — this fix lands with that launch, never by upgrade. Costs: one seen-set entry per (block, round) instead of per block — at 2 s rounds the 50,000-entry clear still takes ~28 h of stalling to hit, and entries are pruned by height as before (proposals carry no height in the identity, unchanged); the proposal delay adds on average 500 ms before a node's own PoW proposal in a round (bounded by 1 s, below the 2 s round timeout) — uncontested heights still finalize within the same round. No new config, no new RPC, no state change.
- **Verification:** regression tests written FIRST and observed FAILING on unmodified code, then PASSING with the fix (ADR-095 discipline): `gossip_id_proposal_includes_round` (`sicash-networking`: same block same round → same id; same block new round → different id) and `same_block_reproposed_at_new_round_is_new` (`sicash-node` gossip: `mark_seen` true → false → true across rounds) — both failed before part 1 and pass after it; `pow_propose_delay_is_bounded_deterministic_and_seed_sensitive` (pure draw: bounded, deterministic, seed-sensitive, wide range) and `pow_proposal_jitter_delays_own_proposal_within_round` (real node: no proposal inside the delay, proposal after it) — both failed with the gate bypassed (the gate test fails on its "held back inside the delay" assertion) and pass with it. One pre-existing test (`solved_unfinalized_job_is_reprepared_after_idle_grace`, ADR-095) failed with the fix until updated to poll `act()` instead of asserting on the first tick — the jitter legitimately holds a proposal for up to 1 s into a round; the test's intent (fresh block proposed at round 1, never the stale round-0 block) is unchanged. Local 2-node reproduction testnet (`docs/vote-split-investigation/vote-split-testnet.sh`, stakes 2425/2335, S=100,000/H=43,200, both mining), 2400 s each, full numbers in `docs/vote-split-investigation/FINDINGS.md`: unmodified HEAD reached height 42 with 10 stalls > 60 s (longest 606 s at height 1) and 77 stale-job retirements per node; (a)-only stuck at height 2 for 413 s (stopped early — no measurable improvement in the instant-solve regime); (a)+(f) reached height 262, 8 stalls > 60 s (longest 132 s, all at heights ≥ 220 where solving itself takes minutes — solve-bound, not a consensus wedge), 0 stale-job retirements, 8 peer-proposal rejections per node. Full release suite with the fix: 585 passed, 0 failed, 1 ignored (586 total; baseline 582 + 4 new tests). Note: `sicash-consensus` lib (97 tests) was run separately with `--test-threads=1` because the default parallel run was OOM-killed twice by the VM's memory limit — environmental, not a test failure; the consensus crate is untouched by this change.
- **Full record:** `docs/vote-split-investigation/code-analysis.md`, `log-forensics.md`, `FINDINGS.md`; code in `crates/sicash-networking/src/lib.rs` (`gossip_id`, `GossipId::Proposal`), `crates/sicash-node/src/gossip.rs` (`prune_below` pattern + regression test), `crates/sicash-node/src/node.rs` (`POW_PROPOSE_JITTER_MAX`, `pow_propose_delay`, `propose_seed`/`propose_delay` fields, `act()` gate + tests).

## ADR-107 — Cross-round valid-value tie-break: min-hash winner, loser stands down (implementer decision, 2026-12-02)

- **Status:** accepted (2026-12-02, Part E live-wedge mechanism worker). Implemented on top of the vote-logging tree (uncommitted at the time); NOT launched — fresh launch required, needs Boss approval like every launch.
- **Context:** the live Part E public testnet (chain `6001401926297059333`) wedged at height 190 on 2026-12-02 ~09:51 UTC with the same vote-split signature as Part D, hours after launching on the ADR-106 binary. The latency reproduction (`docs/vote-split-investigation-part-e/latency-reproduction.md`) proved (a)+(f) DOES wedge under injected latency — L300, height 148, 1,825 s to the end of the 2,400 s budget — but NOT deterministically: L500 never wedged, three repeat L300 runs never wedged (incidence ~1 in 4 runs, ~1 in 700 heights). Split rate rises monotonically with latency (0.196 → 1.698 rejections/height from control to L500) while wedging does not. The §2.3 timing model in `docs/vote-split-investigation-part-e/code-analysis.md` is falsified as a liveness predictor: it assumes both solutions pending at round start (fails 33–37% of the time — mid-round solves bypass the jitter gate entirely), assumes votes land in-round (fails 24–37% of the time — `WrongRound` discards, mostly late nil-precommits), and predicts convergence in ~2 rounds at L=300 ms (observed: 400+ rounds, 1,825 s, no convergence in 1 of 4 runs). The jitter window is NOT too short (effective L at the wedge was 300 ms << W=1000 ms). Heights take median 4–5 rounds (max 44) and rounds end polka=none 86% of the time even in the converging regime. **Wedge-regime vote fate is UNOBSERVED** (three vote-logging runs never wedged) — this ADR claims nothing about it.
- **Decision:** after a round ends with no prevote quorum (polka) and two or more distinct VALID block hashes were in play that round, both nodes deterministically agree on the same winner — the MINIMUM block hash — and the loser STANDS DOWN: it does not propose its own block in the following rounds, so the next round has exactly one proposer and both nodes prevote the same block. Mechanics (`crates/sicash-node/src/tiebreak.rs`, pure state machine; wired in `crates/sicash-node/src/node.rs`): (1) candidates are recorded per round, per height — own block hash on a propose attempt, peer hashes on engine acceptance or on `DuplicateProposal` rejection after passing `Engine::check_proposal_valid` (new, `crates/sicash-consensus/src/engine.rs`: the same height/round/proposer/evidence/block checks `on_proposal` runs, with no first-seen side effect); (2) `force_round_end` evaluates the round just ended (timeout path only — a round ending by proposal jump already delivered a valid block): no polka + ≥2 candidates → freeze winner = min hash, logged as `tiebreak freeze`; (3) in `act()` (PoW arm only), a node whose own block hash is not the frozen winner skips its proposal that round (logged as `tiebreak standdown`), keeps its job and pending solution (unlike the rejection path, which drops them), and still prevotes/precommits — so the winner's block gets its prevote at once; (4) the freeze persists until the height finalizes (cleared in `apply_block_and_advance`); it is VOIDED only when a stand-down round ends with zero candidates (the winner's block stopped arriving, e.g. its job was retired — logged as `tiebreak void`), falling back to normal racing; a later no-polka round with ≥2 candidates re-freezes from the live set (logged as `tiebreak refreeze`), so asymmetric freezes converge on one winner. PoW mode only (PoS has a designated proposer). No chain parameters change (S/H/epoch/pool/burn/cap/min bond untouched); `ROUND_TIMEOUT` is unchanged (2 s).
- **Why this restores liveness (convergence mechanics):** the wedge is a phase attractor — every round re-splits because both nodes propose their own block first — not a latency threshold. The tie-break removes the re-split source by construction the round after a split: the loser's proposal is gone, so the winner's block is the only first-seen candidate at both engines, both prevote it, and a polka forms unless the votes themselves miss their round (`WrongRound`). A missed round costs one round, not the height: the winner re-proposes the same block every round while the loser keeps standing down, so each round is a fresh, clean convergence trial instead of a fresh split. The only remaining failure mode is the winner's block never being delivered at all — and that is exactly what the void rule detects (one empty stand-down round, then normal racing resumes). The mechanism is deterministic given the candidate sets; its worst case is one wasted round per divergent freeze, never a wedge. It also covers the unobserved vote-loss hypothesis for free: a round that fails only because votes missed still ends with no polka, still freezes, and the next rounds are clean single-proposer rounds.
- **Why min-hash (not higher-stake):** both nodes necessarily know both hashes (they received each other's proposals — that is the measured wedge signature, 558 unresolved rejections), so min-hash needs no stake lookup, no new message, and no proposer identity; it is unpredictable ex ante (RandomX outputs), so neither side can game the choice. Higher-stake would elect the same winner every height (the 60% node), concentrating proposal power; min-hash rotates the winner per height.
- **Trust boundary (new attack surface, closed):** a candidate hash is recorded only if it is this node's own locally built block, was ACCEPTED by this node's engine, or was rejected as `DuplicateProposal` AND passes `check_proposal_valid`. Without that gate, any peer could freeze the tie-break on a garbage hash (one tiny-hash invalid proposal per round) and stall the height while the honest nodes stand down. With it, a garbage hash can never be recorded — and an invalid own block cannot wedge the peer either, because the peer validates independently before recording it (worst case the invalid side stands down one round while the valid side proposes and finalizes). The `TieBreak` itself only ever sees already-trusted hashes.
- **Safety:** the engine's vote rules, per-round first-seen rule, lock rule, and finalization are UNTOUCHED — standing down only removes a competing proposal from the network, so it cannot create a second finalizable value. Divergent candidate sets (nodes freeze different winners, or both stand down) cost at most one round: both-propose re-splits and re-freezes, both-stand-down voids after one empty round. No new wire message, no wire-format change, no state change, no new config or RPC. Liveness still requires ALL validators on the fix (an old node proposes every round regardless, so an old+new pair can still split — but the new node still stands down after a split, so the old node's block is the only proposal in the tie-break rounds and the height can finalize on it).
- **Alternatives considered:** *(1) Repair the jitter gate (hold mid-round solutions to the next round) + widen the window (W=3000 ms, 5 s rounds):* rejected as the fix — it stays probabilistic: splits still happen, they just resolve faster, and the L300 wedge lasted 400+ rounds, far beyond any plausible jitter-only failure; the measured failure is correlated phase-lock, not independent per-round coin flips (P(400 consecutive splits) under the §2.3 model is ~0.51^400 ≈ 0, yet it happened), so widening the window does not bound the worst case. It also slows uncontested finalization to ~5 s/block. The gate repair itself is sound and may still be worth doing as a complement (it would cut the split rate), but it is not the mechanism that guarantees convergence. *(2) Designated proposer per round (ADR-106 (b), re-examined with live evidence):* rejected again — the outsider chicken-and-egg vs ADR-064 auto-bonding is still undecided (a new miner with no bond could never propose its first block), it degrades small bonded miners (designated rounds ~100 apart, past the 30 s re-job), and a designated proposer that is down stalls every round until fallback; the tie-break keeps both miners' work usable and needs no proposer election. *(3) Lock/polka-based round skipping:* rejected — it cannot fire in the observed state: a lock needs a polka first and the split produces no polka, so no lock ever exists to skip with. *(4) Vote re-broadcast on round timeout:* rejected as the fix — it treats a symptom (lost votes) not the split, and with the tie-break the clean rounds repeat anyway; it remains a possible cheap follow-up, not a substitute. *(5) Latency-adaptive window:* rejected — it needs the §4 logging first (now landed), and it is still probabilistic with the same unbounded worst case as (1); size a fixed window from measurements instead, if ever needed as a complement.
- **Known limits (stated, not hidden):** (a) the wedge-regime vote fate was never directly observed — if the wedge is pure vote loss with no proposal split in some regime, the tie-break still helps (clean rounds repeat) but the testnet verification below cannot prove the vote path; (b) a lagging node proposes at `propose_round()` above its engine round, so its own candidate is tagged with the propose round and may miss its own engine-round freeze evaluation by one round — convergence then comes via the peer side plus the jitter; (c) the freeze is evaluated only on the timeout path — rounds ending by proposal jump are already converging by construction; (d) one empty round is wasted when the frozen winner's job is retired mid-stand-down (void, then normal racing).
- **Verification:** full suite green — `cargo test --workspace --release -j 2 --no-fail-fast`: **601 passed, 0 failed, 1 ignored** (baseline 594 with the vote-logging tree + 7 new: 5 pure `TieBreak` tests, 1 engine `check_proposal_valid` test, 1 node integration test `tiebreak_loser_stands_down_and_adopts_winner_block`; the node test was verified to FAIL with the mechanism neutered — `TieBreak::stands_down` forced false → panic at the round-1 "loser must not propose" assertion — then restored). Latency testnet (L300, the condition that wedged; Part E stakes 1,230/820, quorum 1,367): fix binary `d84d133c…` ran **538 heights in 2 seeds (288 + 250) with 0 wedges**; control binary `c9f59364…` (b90def7, ADR-106 only) ran **560 heights in 3 seeds (200 + 160-partial + 200) with 0 wedges** — the control did NOT reproduce the wedge (0/3 seeds, expected with p≈0.42 given the ~1-in-4 baseline), so the comparison is split-rate, not wedge-rate: fix 0.24–0.41 vs control 0.96–1.14 own-proposal rejections per height (~4x reduction). The tie-break froze on **114 split heights** (63 + 51), 0 voids, 0 refreezes, 0 stale-job retirements; all 20 fix-run stalls >60 s (longest 176 s) were solve-bound (0 rejections in-window), all freezes in heights 0–155 (splits stop forming once DAA solve times exceed round times). Deviations from the plan, stated: the single-run 500-height fix target was not met (one run to 500 needs ~4–5 h at the DAA-degraded pace of ~43 s/height by height 260; exposure is 538 heights across two seeds instead); control seed 2 was killed at height 160 by a VM runtime restart and salvaged as a partial; the L500 robustness run was not done (L500 never wedged in the reproduction either). Full tables, DAA band analysis, and honest gaps in `docs/vote-split-investigation-part-e/mechanism-verification.md`.
- **Consequences:** NOT wire-breaking and NOT consensus-breaking (no wire change, no engine acceptance/vote/finalization rule change; the new engine method is a read-only validation used only for candidate trust). BUT liveness requires ALL validators on the fix, and the change is consensus-adjacent in behavior (a node running it proposes less often) — it lands with a FRESH LAUNCH (new chain id), never by upgrade. Costs: one `TieBreak` per node (a few hashes per round, pruned on round advance, cleared on height advance — bounded); one RandomX light verify per duplicate-rejected proposal (split rounds only); one extra log line per freeze/stand-down/void (≤1 per round per node). No new config, no new RPC, no state change. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** `docs/vote-split-investigation-part-e/code-analysis.md`, `latency-reproduction.md`, `mechanism-verification.md`; code in `crates/sicash-node/src/tiebreak.rs` (new, pure state machine + 5 tests), `crates/sicash-node/src/node.rs` (`tiebreak` field, `act()` stand-down, `handle_inbound` candidate recording, `force_round_end` evaluation, `apply_block_and_advance` clear, run-loop prune), `crates/sicash-node/src/main.rs` (`mod tiebreak`), `crates/sicash-consensus/src/engine.rs` (`check_proposal_valid` + 1 test).

## ADR-108 — Locked node re-proposes its locked value (locked-proposer rule) + K=3 void + prevote-from-memory (implementer decision, 2026-12-03)

- **Status:** accepted (2026-12-03, Part F live-wedge mechanism worker). Implemented on top of the ADR-107 tree (uncommitted at the time); NOT launched — fresh launch required, needs Boss approval like every launch.
- **Context:** the live Part F public testnet (chain `6001401926297059334`) wedged at height 380 on 2026-12-03 ~12:32 +07, hours after launching on the ADR-107 binary — the SAME vote-split signature as Parts D and E, but a different mechanism. The Part F investigation (`docs/vote-split-investigation-part-f/FINDINGS.md`) proved, from both sides' vote logs, that the live split is proposal-vs-LOCK, not proposal-vs-proposal: the bootstrap locked on block `3b98..f171` at round 233 (the wedge's only prevote polka, tally 3,000), precommitted it once, and has prevoted it 1,072× since while proposing a rotating series of new blocks. The VM adopts the bootstrap's proposals and prevotes them, yet every round still splits `{3b98:1365, other:1635}` against quorum 2,001, because the bootstrap's vote is pinned to a hash it no longer proposes and no longer possesses (`LockedValue` stores hash + round only). ADR-107's tie-break only manipulates proposals, never votes or the lock: it engaged and voided 6 times (5 bootstrap cycles + 1 VM cycle) and produced 0 polkas. Rounds 1225–1226 are exactly the clean single-proposer rounds ADR-107 promises, loser prevoting the winner, tally still split. From round 234 on the wedge is a structural deadlock, not a race: `3b98` caps at 1,365, any other block at 1,635, quorum is 2,001. ADR-107's liveness argument is falsified on five premises (see "Corrections to ADR-107" below); the wedge-regime vote fate, unobserved in the Part E investigation, is now observed.
- **Decision (three parts, one binary):** (1) **Primary — locked node re-proposes its locked value.** `LockedValue` now retains the locked **block** (`block: Option<Block>`), set in `take_precommit` when the node holds the proposal for the polka hash; `None` when the lock was taken on a polka for a hash whose proposal was never held (then the node degrades to today's behaviour). In `act()`'s PoW arm, when locked with a retained block and the engine holds no proposal this round, the node re-proposes the locked block at `propose_round()`, promptly (no ADR-106 jitter wait — it must reach the peer before the peer's jitter expires so the peer adopts it first-seen), and records it as a tie-break candidate. While locked, the mined branch is skipped entirely (the prevote is the locked value regardless, so a mined proposal could only lose the race and drop the job on rejection); job + solution survive. Cleared with the lock on `advance_height`; survives `advance_round`. (2) **Complement (a) — void only after K=3 consecutive stand-down rounds the winner missed.** `TieBreak` gains a `winner_absent_streak` counter and `VOID_AFTER_EMPTY_STANDDOWN_ROUNDS: u32 = 3`. The void fires only on the third consecutive stand-down round in which the frozen winner's block did not arrive; the winner arriving, or any round the node did not stand down in, resets the streak. The count is keyed to the WINNER's absence, not to zero candidates: a round in which some other block arrives but the winner's does not is still a round the winner missed. (3) **Complement (b) — loser prevotes the frozen winner from memory.** New `prevote_fallback: Option<Proposal>` field in the engine; `prevote_choice` prevotes the fallback (subject to the same future-timestamp rule as a proposal) when unlocked with no proposal held. The node retains the winner's full proposal (`winner_proposal`, plus `last_valid_competitor` for the duplicate-rejected-but-valid case), sets it when a validated proposal's hash is the frozen winner or at freeze/refreeze time, clears it on void and on height advance, and syncs the engine fallback every tick in `act()` before the prevote step. If the node does not hold the winner's block, it still prevotes nil. The fallback is NEVER consulted for the first-seen decision (`on_proposal` untouched) or by `prevote_timeout`. PoW mode only. No chain parameters change; `ROUND_TIMEOUT` is unchanged (2 s).
- **Why this restores liveness (convergence mechanics):** the locked value becomes a live proposal again, which is the one thing the lock-split needs. Expected effect (live shape): the bootstrap re-proposes `3b98` every round; the VM's candidate set becomes `{own, 3b98}`; the tie-break freezes on `min(3b98, own)`; the VM stands down and prevotes `3b98` (its engine holds it first-seen); the bootstrap prevotes `3b98` (locked); polka 3,000 → both precommit `3b98` → finalize → lock clears on height advance. Convergence time is NOT bounded to a few rounds: it depends on the locked hash's rank (min-hash freezes on the peer's smaller live blocks until its job rotates above the locked hash) and on round-phase shift between the nodes. Observed in constructed-wedge runs: 6.0 s for a low locked hash (0x21), 88.1 s for a high one (0xc2) — the slow run exposed a real Fix-1 × Fix-2 interaction (the locked node's re-proposal arriving every round kept a dead winner's freeze alive under the first zero-candidates void rule for 40+ rounds), which is what forced the refinement of the void to winner-missed counting. The fix guarantees the wedge breaks (the locked value is re-proposed every round forever), not that it breaks fast. A lock-aware tie-break or round-phase alignment could speed it; neither is in this fix.
- **Why locked re-proposal (not a proposal-side fix):** rounds 1225–1226 *prove* that fixing the proposal side alone is futile — perfect single-proposer rounds, loser prevoting the winner, tally still split. Any fix that does not change what the locked node prevotes cannot finalize height 380. The locked re-proposal is the only candidate that does: it is Tendermint's standard locked-proposer rule, which this codebase never implemented for PoW mode (ADR-014 notes "a re-proposal of the valid value … is a Phase 3 refinement, not implemented here" — this ADR implements it for the locked value). It composes with the existing tie-break instead of replacing it.
- **Trust boundary (no new attack surface opened):** the retained block was already validated when proposed (the lock formed on a prevote polka for it); `check_proposal_valid` still guards tie-break candidates. A peer cannot freeze the tie-break on a garbage hash (ADR-107's gate is unchanged). The fallback retention only ever holds a validated proposal or a duplicate-rejected-but-valid competitor.
- **Safety:** the engine's vote-counting rules, per-round first-seen rule, lock rule, and finalization are UNTOUCHED — the fix adds a proposal path for the locked value and a prevote memory for the frozen winner; it does not change what counts as a quorum or what finalizes. The locked value already had a prevote polka once (that is how the lock formed), so re-proposing it cannot create a second finalizable value: any *other* value would need a precommit quorum, which would need the locked node's precommit, which needs a polka for that value, which needs the locked node's prevote for it — blocked by the lock rule itself. The safety argument is the standard Tendermint one. If both nodes are locked on the same value, both propose it immediately each round; the height finalizes on the locked value the same round. If the lock was taken without a held proposal (`block: None`), the node falls back to today's behaviour — the fix degrades to the status quo, it does not wedge anything new.
- **Corrections to ADR-107 (recorded, not hidden):** (1) "Both nodes agree on the min-hash winner" — false live: candidate sets are asymmetric by construction (a locally-rejected own proposal is never broadcast), so only the loser can freeze; worse, agreement on a winner is irrelevant when the winner's prevote is locked elsewhere. (2) "The winner's block gets its prevote at once" — false: `prevote_choice` never consults the frozen winner; round 1227 prevoted nil. (3) "Voided only when a stand-down round ends with zero candidates (the winner's block stopped arriving)" — the signal (zero recorded candidates in one round) also means the proposal arrived late, stale-round, or gossip-deduped; the void fired on a live winner. (4) "Both nodes necessarily know both hashes" — false: the 558 rejections were counted per node from its own engine rejecting its own proposal, which is never broadcast. (5) "The only remaining failure mode is the winner's block never being delivered at all" — false: the winner's block *is* delivered and prevoted by the loser, and the height still cannot finalize, because the winner-side node is locked on a third value. (6) "0 voids in 538 heights" — true of the verification runs; false live (6 voids). (7) "One empty round is wasted when the frozen winner's job is retired" — understated: combined with the lock, the void cost the height permanently. (8) Quorum at height 380 is 2,001, not 2,000 (evidence README corrected).
- **Alternatives considered:** *(1) Adjacent-round vote/proposal acceptance, or vote re-broadcast on timeout:* rejected as the fix — treats the symptom (24–37% WrongRound) and would raise in-round acceptance, but no vote-accounting change can fix the lock-split: the bootstrap's prevote for `3b98` is *accepted* every round (tally `1365/2001`); the votes that matter are all arriving. Highest risk (the exact-round rule is load-bearing for per-round first-seen and double-sign logic). Keep as hygiene for a later change. *(2) Preventive anti-stranding (re-broadcast a precommit when no precommit quorum follows; log the lock prominently; take the lock only on an observed precommit quorum):* preventing the stranding would have avoided this wedge, but it cannot un-wedge height 380 now — subordinate to the fix; taking the lock only on an observed quorum changes Tendermint lock semantics and needs a safety proof. *(3) Designated proposer per round:* rejected again (ADR-107) — outsider chicken-and-egg vs ADR-064, small-miner degradation, down designated proposer stalls every round; no new evidence. *(4) Remove the void path entirely:* rejected — without any void, a freeze on a truly retired winner stands the loser down forever. *(5) Restart the bootstrap to clear the lock:* not a fix — the lock is in-memory only (verified by grep: `LockedValue` appears only in `engine.rs` + `lib.rs` re-export, no persistence), so a restart would clear it, but the split process would still be live and the chain could re-wedge on the next lock stranding; the host service is never restarted by policy and the investigation was read-only. *(6) Jitter-gate repair + widen window:* still probabilistic; the live failure is not a jitter failure at all.
- **Known limits (stated, not hidden):** (a) convergence time unbounded to a few rounds (hash rank + round phase; 6 s vs 88 s observed); (b) the node-level wedge test is deterministic and single-height with a scripted peer, not a live network; (c) prevention runs prove no-regression, not prevention (0 wedges is already the local control result); (d) the fallback retention has a known gap: if the frozen winner is the node's OWN block, rejected locally and never broadcast, no side retains it and the fallback stays empty (pre-existing ADR-107 asymmetric-knowledge limit) — the freeze then voids after K=3 empty stand-down rounds as designed; (e) the 88 s wedge run was not re-run on the refined binary at wedge level (the unit test isolates the refinement); (f) the lock is in-memory only — a restart clears it (see alternatives (5)).
- **Verification:** full suite green — coordinator's own runs on the final tree: consensus `--lib` serialized **106 passed, 0 failed**; rest of workspace **504 passed, 0 failed, 1 ignored**; combined **610 passed, 0 failed, 1 ignored** (baseline 602 + 8 new tests: 3 engine, 3 tiebreak, 2 node; 3 tests updated). The 4 decisive new tests re-run by name and pass; the wedge test was verified to FAIL with the mechanism neutered (locked re-proposal forced off → "round 1 must re-propose the locked block" assertion fails — the node proposes its mined block instead and the height never finalizes — then restored). The fixed release binary reproduces exactly from the tree (coordinator rebuild SHA256 `b171d5fd182ce228ccaf6146f76eecc16cf69192da09e863f5c7c7b98fc4a9fb`). Constructed-wedge demonstration (chain `...9364`, one-way 60 s hold, stakes 1635/1365, quorum 2001): live binary stayed wedged 150 s past the lift (node1 prevoted locked `86f4` 72×, 0 polkas); fixed binary unwedged twice — 88.1 s (build 1, finalized on locked `c246…`) and 6.0 s (build 2, finalized on locked `2158…`); one run constructed no wedge (stochastic, not a fix failure). Prevention campaign (fixed binary build 2, 600 heights): split rate 0.151/0.181/0.206 rej/height vs control 0.392/0.357/0.251 (~halved), 0 stalls, 0 wedges; the locked re-proposal path engaged once in the wild (height 180, finalized 0.28 s later). Reproduction baseline (worker C, live binary): 0 wedges in 600 heights locally, 0 voids in 224 L300 freezes — the local wedge rate is unmeasurable at this sample size (P(0 wedges | 1-in-4-runs) ≈ 0.42), so the decisive evidence is the constructed wedge + node test, not the prevention runs. Full tables in `docs/vote-split-investigation-part-f/mechanism-verification.md`.
- **Consequences:** NOT wire-breaking (no wire-format change, no new message) and NOT finalization-breaking (no finalization-rule or vote-counting change). BUT proposal selection (locked re-proposal) and prevote selection (fallback) behaviour change, so liveness requires ALL validators on the fix — it lands with a FRESH LAUNCH (new chain id, Part G, suffix 0x07), never by upgrade. Costs: one retained block per locked node (bounded, cleared on height advance); one extra log line per locked re-proposal; the fallback retention is one proposal per height. No new config, no new RPC, no state change. Q-22 and unbonding terms are NOT decided by this ADR. Also noted for the next launch: each watchdog restart truncates `/tmp/vm-join-partf.log` — a future investigation's evidence capture must copy the live log FIRST, before any restart.
- **Full record:** `docs/vote-split-investigation-part-f/code-analysis.md`, `evidence/ANALYSIS-vote-logs.md`, `mechanism-verification.md`; code in `crates/sicash-consensus/src/engine.rs` (`LockedValue.block`, `locked_block()`, `prevote_fallback`, `take_precommit` retention), `crates/sicash-node/src/node.rs` (`act()` locked re-proposal, `winner_proposal` retention, fallback sync), `crates/sicash-node/src/tiebreak.rs` (`VOID_AFTER_EMPTY_STANDDOWN_ROUNDS = 3`, `winner_absent_streak`).

## ADR-109 — Record the precommit-quorum proof at first observation (finality proof survives late finalization) (implementer decision, 2026-12-04)

- **Status:** accepted (2026-12-04, Boss order "sửa code đi, bạn là dev duy nhất"). Implemented; NOT launched — the live Part G chain cannot be repaired in place (see Limits); a fresh launch (Part H) on the fixed binary is a separate Boss decision.
- **Context:** the 2026-12-04 demo (Boss-approved): a third node joined Part G, synced 0 → 916 in ~90 s, then stuck at height 917 — both live nodes serve block 917 with an EMPTY finality proof. Counted in the saved logs: 49 rejections, all at height 917 only (`precommit power 0 does not reach quorum 3791`; the quorum is correct: bonded at 917 = 100 + 1,000 + 5×917 = 5,685, quorum = floor(2×5,685/3)+1 = 3,791). The demo never dripped, bonded, or mined (faucet untouched at 999,000). The live chain was unaffected (height 1,862+, healthy).
- **Mechanism (read from code, verified):** `finalize_by_hash` built the finality proof from `self.precommits.get(&self.round)` — the CURRENT round's precommits. When a precommit quorum is observed at round R but the proposal is not held, the engine records only `pending_finality`; when the proposal arrives later (round R+1, e.g. after the ~11–12 min round-desync episodes Part G already survived twice), `maybe_finalize_pending` re-enters `finalize_by_hash`, whose current-round precommits for the hash are empty — so `FinalizedBlock.precommits` is stored empty. Sync serves the stored block verbatim (`SyncRequest` → `self.finalized[h].clone()`), and the receiver's `verify_finality_proof` rejects empty proofs. The empty proof is unrecoverable for 917: the votes lived only in memory, vote logs were lost to repeated cell replacements, and chain.log is binary without round annotations.
- **Decision:** when a precommit quorum for a hash is FIRST observed in the current round, record it — (hash → round R + the precommit vote set) — in a new per-height map `quorum_proofs` on the Engine. `finalize_by_hash` builds the finalized block's proof from the recorded quorum proof; only when no proof was recorded does it fall back to the current round's precommits (the old behavior). The map is keyed by block hash (the engine is per-height, so (height, hash) is implicit) and cleared by `advance_height`. `record_own_signed_vote` repairs placeholders in recorded proofs as well as in the finalized block (same Phase-3 repair: a snapshot taken while the tally still holds the node's own unsigned vote would otherwise carry a zero-key placeholder no peer can verify). `adopt_finalized` (sync path) is unchanged — it stores the received proof as before.
- **Why this is safe:** the recorded proof is single-round by construction (the votes that reached quorum in one round), so `verify_finality_proof` accepts exactly what it accepted before — no quorum rule, no finalization rule, no vote-counting rule changes. A `debug_assert` in `finalize_by_hash` enforces the single-round invariant of recorded proofs. No wire change, no chain-param change, no new message.
- **Alternatives considered:** (1) Store only the quorum round and re-read the tally at finalize time — rejected: it deviates from the recorded-proof design and depends on old rounds' tallies never being pruned; the snapshot is self-contained. (2) Rebuild the proof from the vote log / chain.log at serve time — impossible for 917 (the votes are gone) and the vote log carries no signatures. (3) Snapshot sync (checkpoint trust) — keeps Part G alive for late joiners without a fresh launch, but adds a trust assumption (who signs the snapshot) and a large build; recorded in `docs/height-917-late-joiner-fix-options.md` as option B, for Boss to decide. (4) Do nothing and relaunch only — the fix is still the prerequisite for any relaunch (option C), otherwise the next chain re-wedges the same way.
- **Known limits (stated, not hidden):** (a) the fix only protects blocks finalized AFTER it lands. Height 917 on live Part G stays proof-less forever — no code can restore votes that exist nowhere. A late joiner on Part G still stalls at 917. (b) Only a fresh launch (Part H) on the fixed binary gives a joinable chain — separate Boss decision, NOT done here. (c) The exact round in which 917 finalized with an empty proof is unrecoverable from surviving logs; the mechanism is proven by code + the 49-rejection symptom, not by replaying 917's rounds. (d) First-observation recording assumes every quorum observation passes through `finalize_by_hash` — true for all three call sites (own precommit, incoming vote, pending finalize); if a future path observes quorum without calling it, the fallback (current-round precommits) applies as before.
- **Verification:** 3 new regression tests in `crates/sicash-consensus/src/engine.rs`, all verified to FAIL on the pre-fix code and PASS after (run before/after the fix, same tree): `pending_finalize_uses_recorded_quorum_proof` (quorum round 0, proposal round 1 → proof non-empty, all round 0, verifies), `pending_finalized_block_syncs_to_late_joiner` (fresh engine adopts via verify + `adopt_finalized` — the late-joiner path that failed live at 917), `pending_finalize_repairs_own_vote_in_recorded_proof` (own precommit completes quorum while pending → signed-vote repair covers the recorded proof). Full suite green: consensus lib **109 passed, 0 failed** (baseline 106 + 3 new); rest of workspace **505 passed, 0 failed, 1 ignored**; combined **614 passed, 0 failed, 1 ignored** (baseline 611 + 3 new). No warnings.
- **Consequences:** NOT wire-breaking, NOT finalization-breaking. Lands only via fresh launch (Part H) if Boss decides; Part G keeps running as-is (live nodes never re-sync). Costs: one small map per height (in practice one entry per finalized hash — one hash finalizes per height), cleared on advance; one extra log line per quorum observation is NOT added (recording is silent). No new config, RPC, or state change. JOIN.md §1–§2 corrected in the same commit (the launch record is not a genesis — `init` rejects it).
- **Full record:** code in `crates/sicash-consensus/src/engine.rs` (`QuorumProof`, `quorum_proofs`, `precommits_for_hash`, `finalize_by_hash`, `record_own_signed_vote`, `advance_height`); analysis in `docs/height-917-late-joiner-fix-options.md`; evidence in `docs/vote-split-investigation-part-f/evidence/vm-node-partg-2026-12-04-2010-demo-stuck-917-*.log`.

## ADR-110 — Re-dial a peer after a successful dial (clear `dial_outstanding` on `DialResult::Ok`) (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Boss order 2026-12-06 ~17:33 VN "tự tìm cách sửa, bạn là dev mà", plus the 5-minute auto-pick rule). Implemented; NOT launched — the live Part H chain cannot be repaired in place; a fresh launch on the fixed binary is a separate Boss decision, like every launch.
- **Context:** Part H stalled at height 2589 on 2026-12-06 ~15:22 VN when the P2P tunnel 19333 died. The watchdog rebuilt the tunnel and restarted both nodes; the chain recovered at 2594. The same-day investigation (main-agent report 17:41 VN, root cause re-verified by reading the code) found the mechanism, not just the symptom: `DialResult::Ok` only logged "connected peer" and never removed the address from `dial_outstanding` — the set was cleared only on dial failure (`crates/sicash-node/src/node.rs`, drain loop). So after the first successful dial, a node never re-dialled that peer even after it died: the dial-candidates loop skips any address in `dial_outstanding`, and the only other skip (connected) no longer applies once the peer is gone. The height-1234 round-misalignment bug (Fix A: buffer late-round votes, jitter the round timeout) is a separate issue and stays open — this ADR fixes only the re-dial.
- **Decision:** (1) `DialResult::Ok` now carries the dialled address as well as the peer id — `Ok(PeerId, PeerAddress)`. The background dialer thread is the only place that knows which address produced this peer, so it passes the address through. (2) The drain loop calls a new `handle_dial_result`: on `Ok` it removes the address from `dial_outstanding` AND records `dial_last_attempt` = now; on `Failed` it keeps the old behaviour (remove + timestamp). The timestamp on success is the anti-flap bound: a peer that connects then dies is re-dialled at most once per 5 s, the same bound the dial-candidates loop already applies to failures — without it, a flapping peer would be re-dialled every tick. While a peer stays connected the dial-candidates loop still skips it via `connected_addrs`, so the removal cannot cause a duplicate dial to a live peer.
- **Why this restores liveness:** the 2589 stall needed a manual-ish recovery (watchdog restart) only because neither node would ever dial the dead peer again on its own. With the fix, the next tick after the tunnel dies re-dials within ~5 s (one fast-fail if the peer is truly gone, then the 5 s throttle), so a dead tunnel heals without a restart. The fix is dial policy only: no vote, lock, proposal, or finalization rule changes.
- **Alternatives considered:** (1) Resolve the address from `book.by_id` on `Ok` — rejected: `by_id` is populated from Hellos, and Hellos are drained (step 2) after dial results (step 1), so on the first dial of a peer the lookup would usually miss and the bug would survive exactly when it matters most. (2) Clear `dial_outstanding` on disconnect detection — rejected: no disconnect hook exists in the network layer; adding one is new plumbing for a problem the `Ok` path already solves with data in hand. (3) Drop `dial_outstanding` and rely on the connected check alone — rejected: a flapping peer would be re-dialled every tick with no backoff (a TCP + TLS + Hello per tick).
- **Known limits (stated, not hidden):** (a) the fix only helps nodes running the new binary — Part H keeps running as-is; it lands only via a fresh launch with a new chain id, Boss's decision. (b) Re-dial after a peer death waits up to ~5 s (the anti-flap bound), not instantly. (c) This does NOT fix the height-1234 round misalignment (Fix A): live logs at height 2803 still show `WrongRound` rejections and `polka=none` rounds while the height advances (~1 block/min, 2739 → 2803 in the hour to 18:41 VN) — the chain is progressing, not wedged, but the misalignment mechanism is still live and still needs Fix A.
- **Verification:** 1 new regression test in `crates/sicash-node/src/node.rs`, `dial_ok_clears_outstanding_so_dead_peer_is_redialed`: a successful dial clears `dial_outstanding` and timestamps the attempt; the failure path still clears + timestamps. Verified to FAIL on the pre-fix code (Ok arm neutered: remove line commented out → test fails) and PASS after (debug run: 1 passed). Full workspace release suite green — `cargo test --workspace --release -j 1 --no-fail-fast`: **616 passed, 0 failed, 1 ignored** (node binary 102 including the new test, consensus lib 109; the 1 ignored is the pre-existing sicash-pow ignore). Note: the same suite with `-j 2` OOM-killed in this VM (6 GB limit, 2 live nodes eating ~1.1 GB) — `-j 1` is the working invocation here; the consensus lib alone took 750 s.
- **Consequences:** NOT wire-breaking (no wire-format change, no new message) and NOT finalization-breaking (no finalization-rule or vote-counting change). Lands only via fresh launch if Boss decides; Part H keeps running as-is. Costs: one `HashSet` remove + one `HashMap` insert per dial result. No new config, RPC, or state change. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** code in `crates/sicash-node/src/node.rs` (`DialResult`, `handle_dial_result`, dialer thread, drain loop); investigation in the Đào coin side chat 2026-12-06 17:41 VN; live stall evidence `/tmp/vm-join-parth.log` + `/tmp/demo-parth.log` (height 2589, tunnel 19333).

## ADR-111 — Round-resync package: buffer future-round votes, jump on 1/3 power, relay round knowledge, reset `highest_round_seen`, jitter the round timeout (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Part J 10x program Phase 2, fix 1 of 6). Implemented; NOT launched — the live Part I chain cannot be repaired in place; a fresh launch on the fixed binary (Part J, new chain id) is a separate Boss decision, like every launch.
- **Context:** the Part J audit (`docs/partj-10x/audit.md`, B2/B3) measured the live failure: 26.1 rounds/height, 77.8% of rounds ending `polka=none`, 9,237 WrongRound rejections on the VM in one Part H run (≈79/height), and a live case (height 2811) with the demo voting at rounds 168–171 while the VM sat at rounds 30–33. The only resync path was a valid proposal (`on_proposal` jump), and proposals occur in only ~5% of rounds — so a node 100+ rounds ahead kept timing out 2 s/round, casting nil votes the laggard rejected, until a proposal happened to drag it forward. The height-1234 stall (19 min, self-healed) was the same mechanism in miniature: one round of offset, no healing path except the next proposal. Separately, `highest_round_seen` never reset on height advance, so after any desynced height every new height's first proposal went out at the stale round (audit B3: round 64), re-seeding the desync; and the value was bumped by *unvalidated* votes/proposals, so one peer could inflate every node's proposal round at will. Finally, all three nodes tick every 100 ms with identical 2 s round timeouts, so their tick phases stay aligned forever and a proposal must land in a narrowing window to be seen in-round.
- **Decision:** (a) `Engine::on_vote_inner` buffers a signature-valid vote from a current validator for the same height at a round above the engine's own (keyed by (round, voter, type), at most one per key; a conflicting buffered vote is double-sign evidence, same path as a live conflict) and replays it when the engine reaches that round (`jump_to_round` / `advance_round` both replay; votes for jumped-past rounds are dropped; the buffer is cleared on height advance). Rounds past `own + 64` (`MAX_ROUND_JUMP`, the same cap `propose_round` uses) are still rejected WrongRound, never buffered. (b) When the buffered votes at a future round reach ≥ 1/3 of total voting power for either vote type (exact predicate `3 * power >= total`, no division floor, so one validator holding exactly a third triggers it), the engine jumps to that round and replays the buffered votes — the Tendermint +1/3 round-jump rule; the triggering vote reports `Accepted` (new `VoteOutcome::Buffered` covers the non-jumping case, logged as `outcome=buffered`). (c) `Node::handle_inbound` relays a higher-round vote it rejects (past the +64 cap) instead of dropping it silently — the vote is signature-valid, so peers ahead can use it to converge. (d) `apply_block_and_advance` resets `highest_round_seen` to the engine's new round (0) on height advance, and both `highest_round_seen` updates (proposal arm, vote arm) moved to *after* the engine accepts the message (proposal: `Accepted`; vote: `Accepted | Duplicate | DoubleSign | Buffered` — all four passed signature + membership checks). (e) Deterministic per-process jitter on the round timeout: effective timeout is `ROUND_TIMEOUT + round_timeout_jitter(seed, height, round)`, uniform in [0, 500 ms), drawn from the node's per-process seed with different mixing constants from the ADR-106 proposal jitter, so the two draws are independent.
- **Why this restores liveness:** a laggard no longer needs a proposal to catch up — the first third-of-power of future-round votes drags it to the network's round within one message delivery, and buffered votes it missed while behind are replayed instead of lost. The stale-`highest_round_seen` reset stops each height from starting at round 64. The timeout jitter breaks the permanent tick-phase alignment that made in-round proposal delivery a matter of luck.
- **Alternatives considered:** (1) Jump on ANY single future-round vote (no 1/3 threshold) — rejected: one Byzantine voter could then drag the round forward at will with no stake behind it; the 1/3 rule needs a real third of voting power, and the +64 cap bounds even that. (2) Buffer unbounded rounds — rejected: memory growth from a spamming peer; the +64 cap bounds the buffer to 64 rounds × 3 voters × 2 types. (3) A new `RoundSync` wire message for (c) — rejected: forwarding the vote itself carries strictly more information (the vote, not just the round number) in the existing format, and gossip dedup already prevents relay loops. (4) Random (non-deterministic) timeout jitter — rejected: the deterministic per-(seed, height, round) draw is unit-testable without sleeping, same discipline as ADR-106.
- **Known limits (stated, not hidden):** (a) The jump needs a third of power voting ahead — a single low-power straggler cannot pull the network forward, and a node more than 64 rounds behind still waits for a proposal jump (the old path, unchanged). (b) Buffering does not fix the dominant block-time cost by itself: proposal-less rounds still burn their timeout while the miner grinds (see ADR-112 for the vote-driven advance). (c) Lands only via fresh launch (Part J) if Boss decides; Part I keeps running as-is. (d) The 1/3 jump is a liveness rule, not a safety rule: round numbers carry no safety — a jump can only make the round number larger, never change which block finalizes (votes still count only in their own round's tally, and a jump clears the proposal/flags exactly like the existing proposal jump).
- **Verification:** 3 new engine regression tests + 1 updated log-lines test + 1 updated rejection test (`sicash-consensus`): `future_round_vote_is_buffered_and_replayed_on_advance`, `third_of_buffered_power_jumps_to_future_round` (incl. jumped-past rounds dropped), `buffered_votes_cleared_on_height_advance`; the WrongRound cases now use round 70 (past the +64 cap) and the log-lines test covers `outcome=buffered`. 2 new node regression tests (`sicash-node`): `three_node_one_round_offset_heals_without_restart` (3-node in-process pump harness, 1-round offset, asserts jump with no timeout and no restart, then finalizes height 0 and asserts `highest_round_seen == 0` after advance) and `round_timeout_jitter_is_bounded_deterministic_and_seed_sensitive`. Fail-on-old verified by temporary neutering: with the buffer path forced to WrongRound, all 3 new engine tests fail; with `buffered_reaches_third` forced false, the three-node test fails; all pass restored. Full-suite counts at the end of the Part J program (see ADR-117).
- **Consequences:** NOT wire-breaking (no wire-format change, no new message — `Buffered` is an engine-internal outcome; the relayed vote is an existing message) and NOT finalization-breaking (no finalization-rule or vote-counting change: buffered votes count only in their own round's tally, exactly as if they had arrived in-round; the jump mirrors the existing proposal jump). Costs: one `BTreeMap` entry per buffered future vote (bounded by the +64 cap), one extra signature verification per future vote (already paid before the round check today). No new config, RPC, or state change. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** code in `crates/sicash-consensus/src/engine.rs` (`on_vote_inner`, `buffer_future_vote`, `buffered_reaches_third`, `replay_buffered_votes`, `insert_current_round_vote`, `MAX_ROUND_JUMP`, `VoteOutcome::Buffered`) and `crates/sicash-node/src/node.rs` (`apply_block_and_advance` reset, `handle_inbound` proposal/vote arms, `round_timeout_jitter`, `round_timeout`, run-loop step 4); audit in `docs/partj-10x/audit.md` (B2/B3); live stall evidence `docs/vote-split-investigation-part-f/evidence/vm-node-2026-12-06-1348-pre-restart.log` (9,237 WrongRound) and `vm-node-2026-12-06-1847-height-2805-wronground.log` (height 2811, ~140 rounds apart).

## ADR-112 — Vote-driven round advance: end a round as soon as its votes are all in (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Part J 10x program Phase 2, fix 2 of 6). Implemented; NOT launched — lands only via a fresh launch (Part J, new chain id) on Boss decision, like every launch.
- **Context:** the Part J audit (`docs/partj-10x/audit.md`, B1) measured 26.1 rounds/height × 2 s ≈ 52 s/height of dead rounds on Part H logs and estimated block time ~60 s → ~15–25 s from vote-driven advance. The live Part I baseline (`docs/partj-10x/baseline-measurements.md`, §1–§2, 21:34–22:09 +07, 44 blocks) recalibrates that: block time is **21.5 s/block overall** (not ~60 s), local round-ends **mean ~22 / median 17 / max 128 per height**, and rounds average ~1 s, not 2 s — proposal jumps already cut many rounds short of the timeout. So the absolute saving is smaller than the audit's estimate, and the lever bites hardest on the tail (height 325: 128 rounds / ~4.6 min gap, self-healed) and on split/nil rounds, not on the mean. The mechanism is unchanged: a round in which every validator has already prevoted nil (or precommitted nil) still burns the remainder of its ~2 s before advancing, although nothing can still arrive that changes the outcome (each validator votes once per round per type). Full vote-driven advance, as specified — advance once all validators have voted — implemented as written (not the bounded fallback): see the safety argument below.
- **Decision:** (1) New engine predicates: `all_voted(round)` — every validator in the set has cast both a prevote and a precommit for the round (an equivocated voter counts as voted: its first vote stays in the table, so the tally cannot change after this is true); `nil_polka_all_precommitted(round)` — a nil prevote-polka has formed and every validator has precommitted (a validator may precommit without having prevoted — it precommits on seeing the polka, or by timeout — so this can hold while `all_voted` does not); `round_votes_complete()` — either of the above. (2) The run loop's round-end predicate is extracted as `round_should_end()`: the round ends when the effective timeout elapsed (2 s + ADR-111 jitter) OR `round_votes_complete()` — and a decided round is logged as `round end early … reason=all-votes-in`. `force_round_end` itself is unchanged (its timeout votes are no-ops when the node already voted).
- **Why this is safe (full version, not bounded):** once all honest votes for the round are in, no later honest vote can change the tally — each validator votes once per (round, type), and a late Byzantine double-vote is evidence, not a tally change (the first vote stays, the second is excluded). If a block precommit quorum had formed, finalization already happened on arrival (`take_precommit` / `on_vote` finalize immediately), so a complete-but-unfinalized round cannot finalize later. For the nil-polka case: no new precommit can arrive (everyone already precommitted once), so a late prevote cannot create a finalizable block polka. The tie-break sees the same `on_round_end` evaluation as the timeout path (same function, same inputs), only earlier. The lock is untouched: a node that precommitted a block already locked at precommit time; a node that precommitted nil holds no lock to lose. No proposal-pending guard is needed: a pending proposal whose round is fully voted has a decided fate (its prevotes are all in — either a polka formed and precommits followed, or it did not), and `advance_round` drops it exactly as the timeout path does.
- **Alternatives considered:** (1) The bounded version from the brief (advance early only when all votes are in AND no proposal is pending) — not needed: the safety argument above does not depend on the proposal state, and the pending-proposal case is exactly the split round where early advance helps most (a proposal both nodes rejected in favour of nil). Recorded here so a later reader does not re-litigate it. (2) Advancing on a nil polka alone (without all-precommitted) — rejected: a precommit could still arrive from a slow validator and finalize the block, so the round is not decided yet. (3) Shortening `ROUND_TIMEOUT` globally instead — rejected: the timeout is the fallback for a silent/crashed peer, and cutting it raises the false-timeout rate on slow networks; the vote-driven path keeps the 2 s fallback intact.
- **Known limits (stated, not hidden):** (a) Recalibrated expectation: against the 21.5 s/block live baseline the mean saving is small — most rounds already end early by proposal jump, and proposal-less rounds (miner still grinding, ~46 s mean solve at Part H difficulty) cannot complete votes until the timeout fires, because nobody prevotes without a proposal. The win is the tail: split rounds and nil rounds that previously burned a full 2 s each now end the moment the last vote lands. The audit's ~60 s → ~15–25 s estimate does not hold against the measured 21.5 s baseline and is superseded by this paragraph. (b) A round with a crashed/silent peer never completes votes, so it still waits out the full timeout — by design. (c) Lands only via fresh launch (Part J) if Boss decides; Part I keeps running as-is. (d) Incidental observation while testing: `open()` warms the RandomX verifier AFTER the struct literal stamps `round_since`, so a freshly opened node carries a stale `round_since` and its first live tick ends round 0 at once — pre-existing, harmless in production (one early round end at startup), left unchanged; the regression test re-stamps `round_since` to establish a genuinely fresh round.
- **Verification:** 3 new engine regression tests (`sicash-consensus`): `round_votes_complete_when_all_voted_nil`, `round_votes_complete_via_nil_polka_without_own_prevote` (case (b) without (a)), `round_votes_complete_false_while_split` (negative: a split round must NOT complete). 1 new node regression test (`sicash-node`): `round_should_end_fires_early_when_votes_complete` — the run-loop predicate fires on vote completion alone with a fresh `round_since` (the test asserts `round_since.elapsed() < ROUND_TIMEOUT`, so the timeout arm cannot be what fires). Fail-on-old verified by temporary neutering: with `round_votes_complete` forced false, the node test fails and 2 of 3 engine tests fail (the negative split test still passes, as it must — it asserts false). All pass restored. Full-suite counts at the end of the Part J program (see ADR-117).
- **Consequences:** NOT wire-breaking (no wire-format change, no new message) and NOT finalization-breaking (no finalization-rule or vote-counting change — the round ends earlier, with the same votes and the same outcome). Costs: one small scan over the validator set per tick (3 validators today; O(validators), revisit at 100+ validators). No new config, RPC, or state change. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** code in `crates/sicash-consensus/src/engine.rs` (`all_voted`, `nil_polka_all_precommitted`, `round_votes_complete`) and `crates/sicash-node/src/node.rs` (`round_should_end`, run-loop step 4); audit in `docs/partj-10x/audit.md` (B1); live baseline in `docs/partj-10x/baseline-measurements.md` (§1–§2: 21.5 s/block, ~22 rounds/height, height-325 128-round tail).

## ADR-113 — Peer mesh: advertise a diallable address, never the wildcard (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Part J 10x program Phase 2, fix 3 of 6). Implemented; NOT launched — lands only via a fresh launch (Part J, new chain id) on Boss decision, like every launch.
- **Context:** the Part J audit assumed the mesh was a star (peers 1/2/1 — VM and demo only connected via the bootstrap) and blamed a bad advertisement. The live Part I baseline (`docs/partj-10x/baseline-measurements.md`, §5) corrected that: the star RESOLVED ITSELF to 2/2/2 by 21:34 with no restart — the VM log shows 283 direct connects to the demo, and peer exchange learned `127.0.0.1:9335`. Direct peering DOES happen, just slowly (~40 min from launch). The real defect is upstream of that: the bootstrap binds `0.0.0.0:9333` and advertises exactly that in its Hellos, so every peer that learns the bootstrap's address from a Hello records an address that dials "itself" (`0.0.0.0` = localhost on the dialler's machine). On the same host that dials the wrong local listener; across machines it dials nothing. Peer exchange then had to repair the damage by gossiping the diallable `127.0.0.1:9335` the demo learned another way — which is why the mesh took ~40 min instead of seconds. The fix targets FASTER direct peering, not "never connects".
- **Decision:** (1) New `PeerAddress::is_unspecified()` — host is `0.0.0.0`, `::`, or `[::]`. `127.0.0.1` is deliberately NOT unspecified: same-host VM↔demo peering depends on it, and on the live host the bootstrap's peers are reached through the tunnel at loopback addresses. (2) `PeerBook::note_learned` drops unspecified addresses at the door; `PeerBook::dial_candidates` excludes them whatever the source (bootstrap, learned, or a peer's Hello) — an operator-configured unspecified bootstrap entry is also skipped rather than dialled forever. (3) `TcpNetwork::bind` gains an `advertise: Option<&PeerAddress>` parameter; the network stores `advertise_addr` (default: the bound address — the old behaviour) and the Hello carries AND SIGNS the advertised address on both paths (outbound dial and the accept loop's inbound reply), so a wildcard-bound node never tells peers to dial `0.0.0.0`. (4) Node config gains optional `advertise_addr` (roundtrips through render/parse; missing or empty means "advertise the bound address"; older configs still parse). `RealNode::open` parses it and passes it to `bind`. (5) The node's own-address filter is now `is_own_addr()` — bound listen address OR advertised address — used by `save_peers`, the Hello-arm Peers reply, and `maintenance`, so a node never dials itself or offers its own addresses as candidates.
- **Alternatives considered:** (1) Deriving the advertise address automatically from the bound address (e.g. replacing `0.0.0.0` with the machine's public IP) — rejected: the VM has no reliable way to know which of its addresses peers can reach (the bootstrap's public IP is a tunnel endpoint, not a local interface), and guessing wrong is worse than requiring the operator to state it once in the config. (2) Filtering `0.0.0.0` only in `note_learned`, not in `dial_candidates` — rejected: a peer's Hello writes straight into `by_id` via `note_peer`, which `dial_candidates` also serves, so the filter must sit at the candidate level to cover all three sources. (3) Rejecting an unspecified `listen_addr` at startup — rejected: binding the wildcard is legitimate and is what the bootstrap does today; only ADVERTISING it is wrong.
- **Known limits (stated, not hidden):** (a) `by_id` is still only populated by INBOUND Hellos: a peer dialled outbound has its Hello consumed by the dialler's handshake, so the dialler never records that peer's id→address mapping in `by_id` (it still holds the address via bootstrap/learned). Recording the dialled address per peer is Fix 4's `dial_addr_by_peer` map, which closes this gap. (b) The bootstrap's live config still needs `advertise_addr = "147.5.119.52:9333"` added by the operator at the Part J launch — the code only makes the option exist; nothing in this repo changes the live Part I chain or its config. (c) Lands only via fresh launch (Part J) if Boss decides; Part I keeps running as-is. (d) The 30 s promptness bound in the mesh test is a test parameter, not a measured live number — live Part I took ~40 min; the test measures the code path, not the deployment.
- **Verification:** 4 new networking regression tests (`sicash-networking`): `peer_address_is_unspecified` (predicate, incl. loopback/hostname negatives), `dial_candidates_skip_unspecified_addresses` (all three sources), `note_learned_ignores_unspecified_addresses`, `hello_carries_advertise_address` (wildcard-bound node Hellos with its advertise address; the listener's inbox is the observable — the dialler's Hello is consumed by its own handshake). 1 new config test: `advertise_addr_roundtrip_and_missing_means_none`. 1 new node regression test (`sicash-node`): `three_node_mesh_peers_directly_and_promptly` — chain bootstrap topology over real TCP (A→B→C only, B wildcard-bound + advertising loopback), asserting all three nodes reach 2 peers each within 60 s and in fact under 30 s (observed: the test completes in 6.43 s total), A↔C connected directly (peer exchange, not via B), A holds B's advertised address as a dial candidate, and no node's dial candidates contain an unspecified address. Fail-on-old verified by temporary neutering of the networking change (`is_unspecified` → false, `bind` ignores `advertise`, Hello carries the listen address): the 4 networking tests fail and the mesh test fails (a node's dial candidates then contain `0.0.0.0`). All pass restored. Full-suite counts at the end of the Part J program (see ADR-117).
- **Consequences:** NOT wire-breaking in format (the Hello wire shape is unchanged; only the address VALUE it carries changes, and it is signed the same way) but behaviour-changing for peers: a node that used to advertise `0.0.0.0` now advertises a real address, so peers that recorded the old address will re-learn it on the next Hello — no migration needed, no state change. No new config required for existing nodes (default = old behaviour); only the bootstrap needs the new key at launch. No protocol parameter changes. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** code in `crates/sicash-networking/src/lib.rs` (`is_unspecified`, `note_learned`, `dial_candidates`, `TcpNetwork::bind` + `advertise_addr`), `crates/sicash-node/src/config.rs` (`advertise_addr`), `crates/sicash-node/src/node.rs` (`is_own_addr`, `open`, Hello arm, `maintenance`); audit in `docs/partj-10x/audit.md`; live baseline in `docs/partj-10x/baseline-measurements.md` (§5: star resolved itself to 2/2/2 by 21:34, 283 direct VM→demo connects, peer exchange learned `127.0.0.1:9335`).

## ADR-114 — Re-dial churn: remember each peer's dialled address, skip healthy peers (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Part J 10x program Phase 2, fix 4 of 6). Implemented; NOT launched — lands only via a fresh launch (Part J, new chain id) on Boss decision, like every launch.
- **Context:** the Part J audit (B7) estimated ~600 redundant TLS handshakes/hour/node at `a0b99f6` from the code; the live Part I baseline (`docs/partj-10x/baseline-measurements.md`, §6) confirmed it live: `bad hello` 144 (VM) / 140 (demo) in 43.5 min ≈ 3.3/min each (~200/h), steady-state, same rate as the launch window, with ~99% of logged outbound dials failing — yet the chain finalizes through it. The mechanism, confirmed by code reading: `maintenance()` builds its "already connected" address set from `book.by_id` alone — and `by_id` only ever holds INBOUND peers, because a peer dialled outbound has its Hello consumed by the dialler's handshake and never reaches the node's inbox (found while writing ADR-113). So every healthy outbound peer was re-dialled on every maintenance tick past the 5 s throttle — a full TLS handshake per peer per 5 s, ~720/hour for one outbound peer — and every redundant success printed another `connected peer=` line. The `bad hello` lines are the receiving side's half of the same churn (the duplicate dial's handshake racing the existing connection).
- **Decision:** (1) New `RealNode::dial_addr_by_peer: HashMap<PeerId, PeerAddress>`, populated in `handle_dial_result`'s `Ok` arm from the `DialResult::Ok(PeerId, PeerAddress)` the dialer already returns — the address this peer was dialled at. (2) `maintenance()` builds `connected_addrs` from EITHER map (`by_id` for inbound peers, `dial_addr_by_peer` for outbound peers) and skips dialling those addresses. The ban check now resolves the peer through either map too (`peer_for_addr`). (3) `handle_dial_result` logs `connected peer=` only on the FIRST record for a peer (insert returns `None`), not on every redundant success. (4) The 5 s `dial_last_attempt` throttle and the 60 s ban skip are KEPT unchanged.
- **Alternatives considered:** (1) Populating `by_id` from the dial result instead of a new map — rejected: `by_id` means "address learned from this peer's Hello" and feeds `save_peers` / peer exchange; overloading it with dialled addresses would conflate "peer told us" with "we dialled", and the dialled address is exactly what the skip needs, nothing more. (2) Checking `net.is_connected(peer)` per candidate instead of tracking addresses — rejected: candidates are ADDRESSES, not peer ids; the dial loop needs the address→connected mapping, which is what the map provides. (3) Removing the map entry on disconnect — rejected: the entry is the address record, not a liveness record; the skip is conditioned on `is_connected`, never on the entry alone, so a dropped peer is still re-dialled (verified by test).
- **Known limits (stated, not hidden):** (a) `connected peer=` is now logged only on first-ever record for a peer: a genuine reconnect after a drop is NOT re-logged (the dial failure/success lines still appear on the dialer side only when the dial itself fails). (b) The map never evicts: one entry per peer ever dialled, bounded by the peer set — negligible. (c) The fix removes the REDUNDANT dials; the ~200/h `bad hello` lines should fall to near zero, but that is a live prediction, not a measured result — Part I keeps running as-is and the number can only be confirmed after a Part J launch. (d) Lands only via fresh launch (Part J) if Boss decides. (e) Bootstrap host headroom (93–95% CPU, ~27–31 MB free) is unaffected — this fix REMOVES work (fewer handshakes), it does not add any.
- **Verification:** 2 new node regression tests (`sicash-node`, live-TCP mesh harness from ADR-113): `healthy_peer_is_not_redialled` — after the mesh forms and a 3 s settle, a 15 s steady window (three maintenance ticks, three 5 s throttle windows) produces ZERO dial results, and the test asserts the zero comes from the map by checking A recorded B and C and B recorded C; `dropped_peer_is_redialled` — disconnecting A→C is re-dialled and reconnected within 20 s (covers the kept 5 s throttle + one 2 s maintenance tick) with the dial record intact. Fail-on-old verified by temporary neutering: with the `maintenance()` skip reverted to `by_id`-only (and the first-connect log guard removed), the steady window produces dial results (the test fails) and the drop test still passes (re-dial never depended on the map). All pass restored. Full-suite counts at the end of the Part J program (see ADR-117).
- **Consequences:** NOT wire-breaking, NOT finalization-breaking, no state or config change. Dial behaviour change only: healthy peers are no longer re-dialled; dropped peers still are. Log volume drops (one `connected peer=` per peer ever, instead of one per 5 s per outbound peer). No protocol parameter changes. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** code in `crates/sicash-node/src/node.rs` (`dial_addr_by_peer`, `handle_dial_result`, `maintenance`, `peer_for_addr`); audit in `docs/partj-10x/audit.md` (B7); live baseline in `docs/partj-10x/baseline-measurements.md` (§6: bad hello 144/140 in 43.5 min, ~99% of logged outbound dials fail).

## ADR-115 — DAA exact division: replace the power-of-two target with `(2^256 - 1) / D_real` (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Part J 10x program Phase 2, fix 5 of 6). Implemented; NOT launched — lands only via a fresh launch (Part J, new chain id) on Boss decision, like every launch.
- **Context:** the Part J audit (B5) found the block target is quantized to powers of two: `target_from_difficulty` returns `2^(256-k)` with `k = floor(log2(D_real))`, so every difficulty in `[2^k, 2^(k+1))` mines at effective difficulty exactly `2^k` — the effective difficulty DOUBLES when D crosses a power of two, and ASERT's fine adjustments (a 1% difficulty move) do nothing until the next power of two. The old code itself recorded this as a future refinement (ADR-083). The exact-division target is `floor((2^256 - 1) / D_real)`: every difficulty value maps to its own target, so a 1% difficulty move moves the target ~1%. No bigint dependency exists in the workspace, so the division is implemented by hand (below).
- **Decision:** (1) `target_from_difficulty` now returns `floor((2^256 - 1) * 2^64 / D)` — the numerator `2^320 - 2^64` as five u64 limbs `[0, MAX, MAX, MAX, MAX]`, divided by the u128 difficulty. `D_real <= 1` (D <= 2^64) still saturates to the maximum target `[0xFF; 32]`, exactly as before, and D = 0 also saturates (it cannot come from ASERT, whose minimum is 1, but the function must not divide by zero). (2) The division is `div_u320_by_u128`: bit-by-bit long division, 320 steps over a 192-bit remainder — deliberately the OBVIOUS algorithm, not Knuth's quotient-digit estimation, because this is consensus-critical and the obvious algorithm has no estimation edge cases (the remainder invariant `rem < divisor` at each step start is proved in the code comment; the remainder stays below `2^129`). It runs once per block-target computation (~320 steps of u64 ops — nothing against a RandomX hash). (3) The `pow_target_for_height` doc hook is updated: the exact-division target is implemented, ADR-083's future refinement is done.
- **Exactness notes (stated, not hidden):** (a) At exact powers of two the new target is ONE LESS than the old threshold: `(2^256 - 1) / 2^k = 2^(256-k) - 1`, because `(2^256 - 1)` rather than `2^256` is the numerator — the valid-hash count is `target`, and `2^(256-k) - 1` is the exact count for difficulty `2^k` under the `(2^256 - 1)` convention (Bitcoin's). (b) The new target is always STRICTLY tighter than the old one at the same D (proved: `(2^256-1)/D_real < 2^256/D_real <= 2^(256-k)`; asserted in the test across a sweep). The difference is at most one part in `2^(256-k)` — negligible in expected solve time — but the direction matters: no block that was valid under the old rule at the same D becomes "easier" under the new one; a handful of hashes at the very top of the old range (exactly one per power-of-two step, plus the fractional tightening) stop being valid. (c) This is a CONSENSUS-RULE change: a proposal's target is computed by `pow_target_for_height`, so a node running this code rejects blocks mined under the old rule whose hash falls in the tightened sliver, and vice versa. It goes live ONLY on a fresh chain (Part J, new chain id) — never by upgrading a live chain in place, and Part I keeps running as-is.
- **Alternatives considered:** (1) Knuth Algorithm D (320-bit/128-bit, u64 limbs) — rejected: the quotient-digit estimation has a subtle `qhat >= 2^64` corner (the estimate can exceed the base by up to 2 and the adjustment loop can break early with `qhat` still at the base, truncating the digit to 0) that would need its own proof; the bit-by-bit version is slower by a constant (~320 steps) and obviously correct. (2) Adding a bigint dependency — rejected: zero new dependencies for one division; the hand-rolled version is 40 lines and fully pinned by Python-computed vectors. (3) `floor(2^256 / D_real)` (numerator `2^256`, exact at powers of two) — rejected: it does not fit in 256 bits for `D_real < 1`, and the brief specifies `(2^256 - 1) / D_real`; the off-by-one at powers of two is documented above rather than papered over.
- **Verification:** 2 new tests (`sicash-core`, `block_daa`): `target_from_difficulty_is_the_exact_division_target` — 13 exact vectors computed with Python big ints (`((1 << 256) - 1) * (1 << 64) // D`), including D = 2^64+1, D = 1.5, D = 3, D = 3.5, D = 1000, D = u128::MAX, D = 2^127, and two fractional/odd-shape difficulties; plus saturation (D <= 2^64, D = 0), strict monotonicity, the "1-ulp move below 4 moves the target" anti-quantization pin, and the new-strictly-tighter-than-old property across a sweep; `div_u320_by_u128_is_exact` — direct unit tests of the division helper (full-width numerator at the saturation edge, a small hand-computable case, divisor 1). Fail-on-old verified by temporarily restoring the power-of-two implementation: the exact-division test fails (the `div_u320` helper test still passes, as it must — it tests the helper, not the rule). All pass restored. Full-suite counts at the end of the Part J program (see ADR-117).
- **Consequences:** NOT wire-breaking (no wire-format change), but FINALIZATION-adjacent: the PoW validity rule changes, so old-rule and new-rule nodes disagree on a sliver of blocks — hence fresh-launch-only. No state, config, RPC, or protocol-parameter change (epoch/pool/halving/burn/H/S/bond/cap untouched). Expected block time is unchanged to within one part in `2^(256-k)` at any D; the real effect is that ASERT's adjustments now bite continuously instead of in 2x steps. No new dependencies. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** code in `crates/sicash-core/src/block_daa.rs` (`target_from_difficulty`, `div_u320_by_u128`); audit in `docs/partj-10x/audit.md` (B5); ADR-083 (the original future-refinement note, now superseded for the target).

## ADR-116 — Miner chunk 64 → 16 nonces (B6 done); per-proposal validation memo SKIPPED (B8, too risky for this program) (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Part J 10x program Phase 2, fix 6 of 6 — partial: B6 done, B8 skipped by design). Implemented; NOT launched — lands only via a fresh launch (Part J, new chain id) on Boss decision, like every launch.
- **Context:** the Part J audit's last two items: B6 (miner lifecycle — 8.3 s chunk blindness) and B8 (per-proposal validation re-run on the main loop, ~130 ms+ per proposal, never memoized). The brief allowed skipping either if it risked destabilizing fixes 1–5. B6 is done here; B8 is SKIPPED, for the reasons below — this ADR is the record of both decisions, so a later reader does not re-litigate them without new evidence.
- **Decision (B6 — done):** `MINER_CHUNK_NONCES` 64 → 16. The miner checks job currency (`try_recv`) only between chunks, so the chunk is the worst case for grinding a stale job after the tip advanced: 64 × ~130 ms ≈ 8.3 s → 16 × ~130 ms ≈ 2.1 s. The extra check costs one `try_recv` per ~2 s instead of per ~8 s — negligible. The 30 s `MINER_IDLE_REJOB_DELAY` is KEPT (the audit's own note: only 1 retirement in 117 heights — the solve-then-idle path is not the cost). The audit's separate suggestion — evaluate full-mode mining (`PowMiner::new_full`, 2.1 GiB dataset) — is NOT done here: the speedup is unmeasured folklore (2–4x), the dataset does not fit the bootstrap host's headroom (~27–31 MB free), and measuring it is a benchmarking task, not a fix. Listed as future work in ADR-117.
- **Decision (B8 — SKIPPED):** do NOT memoize `validate_proposal_block`, and do NOT cache the built block per mining-job id. The audit's safety premise — "within a height the pre-block state is fixed, so the verdict for a given block cannot change" — is FALSE as stated for this function, in two independent ways found by reading the three call sites (`engine.rs`):
  1. **The verdict depends on `check_pow`, which varies by call site.** `on_proposal` and `check_proposal_valid` call with `check_pow = true`; the sync/finalize path (`finalize`, `engine.rs:2020`) calls with `check_pow = false` — deliberately, by design: a finalized block carries a 2/3 finality proof from validators who verified the RandomX solution, so the sync path trusts the proof for the work and re-checks only the state transition. A memo keyed by (height, block hash) alone would conflate the two: a block validated on the sync path (PoW skipped → Ok, memoized) would later be accepted on the proposal path WITHOUT its RandomX ever being verified — accepting a bad-PoW block as a live proposal. Keying on `check_pow` as well closes that hole, but only by adding a dimension the audit's key did not have.
  2. **The verdict depends on node-side setter timing.** In PoW mode the check reads `self.expected_pow_target`, set by the node once per height — but a proposal can arrive BEFORE the node sets it (`None` → `BadPow: "no expected PoW target set"`). Memoizing that error would poison the whole height: the valid proposal would be rejected for the rest of the height. Memoizing Ok-only plus a target-set guard closes that hole too — but now the "simple memo" is a three-condition design (key includes `check_pow`; Ok-only; target-set guard; clear on `advance_height`) in the single most safety-critical function in the repo, for a saving the audit itself bounds at ~130 ms per duplicate proposal in split rounds only — and split-round duplicate validations are NOT the bottleneck on the measured 21.5 s/block live baseline; fixes 1–3 (ADR-111/112/113) already attack the actual tail. The second half of B8 (cache the built block per mining-job id in `build_block_from_job`) is also skipped: the rebuild it saves is a state clone + tx applies — sub-ms at today's state size, per the audit's own numbers ("the clone itself is sub-ms; the 130 ms RandomX verify dominates" — and the build does no RandomX verify). Sub-ms saved, proposal-path code churned: not worth it.
  - The correct form, if a future program revisits B8: memo key `(height, block hash, check_pow)`, Ok verdicts only, only when `expected_pow_target.is_some()` for the `check_pow = true` case, cleared in `advance_height`, with a dedicated test for EACH hazard (sync-path-first-then-proposal-path must still verify PoW; proposal-before-target-set must not poison the height). Until that design is implemented AND tested that way, the memo stays out.
- **Known limits (stated, not hidden):** (a) B6's ~2 s is a worst case derived from the ~130 ms light-hash cost on this VM; if a future machine hashes slower, the chunk time grows proportionally — the constant is nonces, not wall time. (b) B8's ~130 ms per duplicate proposal per split round REMAINS unpaid — accepted deliberately; revisit only with the design above. (c) Lands only via fresh launch (Part J) if Boss decides; Part I keeps running as-is.
- **Verification:** 1 new node regression test (`sicash-node`): `miner_chunk_nonces_is_sixteen` — pins the constant at 16 (a constant change's regression test is the pin: it fails on the old value). Fail-on-old verified by temporarily restoring 64: the test fails; all pass restored. B8 has no code and no test — the skip is the decision, recorded here. Full-suite counts at the end of the Part J program (see ADR-117).
- **Consequences:** B6: no wire change, no consensus change (the miner only chooses WHICH nonces to try and when to notice a newer job — the mined block, its target, and its validity are unchanged), no state or config change. One constant + one test. B8 skip: no code change; the validation path is byte-identical to ADR-115. No protocol parameter changes. Q-22 and unbonding terms are NOT decided by this ADR.
- **Full record:** code in `crates/sicash-node/src/node.rs` (`MINER_CHUNK_NONCES`); audit in `docs/partj-10x/audit.md` (B6, B8); the three `validate_proposal_block` call sites in `crates/sicash-consensus/src/engine.rs` (`on_proposal` :1305/:1334 with `check_pow = true`, `check_proposal_valid` :1390 with `true`, sync/finalize :2020 with `false`).

## ADR-117 — Part J 10x program record: full-suite counts, launch readiness, and what was NOT done (implementer decision, 2026-12-06)

- **Status:** accepted (2026-12-06, Part J 10x program Phase 2, program record). This ADR closes the program: it records the final verification, the launch state, and the items deliberately left for later. NOT launched — Part J launches only on Boss's explicit decision, as a fresh chain on `PUBLIC_TESTNET_CHAIN_ID_9`.
- **Context:** the program implemented audit fixes 1–6 (`docs/partj-10x/audit.md`, B1/B2/B3/B5/B6/B7) in ADR-111–116, one commit per fix, each with fail-on-old-verified regression tests. This ADR is the receipt: what shipped, what the suite says, what is still unproven live, and what comes next.
- **What shipped (code commits, base `a0b99f6` → `54ff9b1`):**
  - `bf869ab` ADR-111 — round-resync package: future-vote buffering + replay, jump on ≥1/3 buffered power, round-knowledge relay on rejected higher-round votes, `highest_round_seen` reset on height advance, 2 s + uniform[0,500 ms) round-timeout jitter.
  - `77e112e` ADR-112 — vote-driven round advance (FULL version: all-voted OR nil-polka + all-precommitted), with the safety argument for the full version over the bounded fallback.
  - `eec9800` ADR-113 — peer mesh: `advertise_addr` config, Hello carries the advertised address, `0.0.0.0` filtered from dial candidates; mesh forms promptly (test: <30 s bound, ~6.4 s observed) instead of ~40 min.
  - `dc371c1` ADR-114 — re-dial churn: `dial_addr_by_peer` map, healthy peers no longer re-dialled (0 dial results in a 15 s steady window), `connected peer=` logged once per peer, 5 s throttle + 60 s ban kept.
  - `96b3786` ADR-115 — DAA exact division: `(2^256 - 1) / D_real` via hand-rolled bit-by-bit 320/128 division, Python-vector-verified; CONSENSUS-RULE change, fresh-launch-only.
  - `ebedcdb` ADR-116 — miner chunk 64 → 16 nonces (~8.3 s → ~2.1 s stale-job worst case); B8 validation memo SKIPPED with the two hazards that falsify the audit's premise (`check_pow` varies by call site; `expected_pow_target` setter timing can poison a height).
  - `b743cb1` — test fix the full suite caught: `mined_blocks_finalize_and_restart_in_pow_mode` asserted all mined blocks carry the max target, true only under ADR-115's predecessor (power-of-two quantization gave max for all D in [1, 2)); heights 1+ mined fast have D > 1, so the test now asserts each block carries the exact-division DAA target for its parent.
  - `54ff9b1` — Part J chain id: `PUBLIC_TESTNET_CHAIN_ID_9 = 0x53_49_43_41_53_48_00_0A` (6_001_401_926_297_059_338, suffix 0x0A), with the matching test. Candidate binary built from this commit (SHA256 below).
- **Full-suite verification (release, `-j 1`, `--test-threads=1`, `cargo test --workspace --release --no-fail-fast`): CARGO_EXIT=0, 637 passed, 0 failed, 1 ignored.** Per target: sicash-bridge 28, sicash-consensus lib 115, sicash-core 270, sicash-economics 25 (+0 for the economics-report bin), sicash-mempool 15, sicash-modules 20, sicash-networking 29, sicash-node bin 110, bond_end_to_end 1, bond_single_node 1, module_worker_end_to_end 2, supply_reconcile 9, unix_socket_rpc 1, sicash-pow 11 passed + 1 ignored (the pre-existing ignore). Baseline at `a0b99f6` was 616 passed / 0 failed / 1 ignored; the program adds exactly 21 tests (5 + 4 + 6 + 2 + 2 + 1 + 1), and 616 + 21 = 637 — the count reconciles exactly. Full log: `~/workspace/sicash-partj-full-suite.log` (kept outside the repo).
- **Two things the suite taught that the ADRs did not predict (recorded honestly):**
  1. **The ADR-115 test fix (`b743cb1`)** — above. A real consequence of the rule change, caught by the full suite, fixed by asserting the new rule instead of the old one. The mined blocks are valid under the new rule; only the test's expectation was stale.
  2. **A pre-existing TLS-timeout flake in `sicash-networking` tests.** Three consecutive full-suite runs each failed exactly one networking test with `I/O error: timed out waiting for TLS frame` (5 s `HELLO_TIMEOUT`) — a DIFFERENT test each time (`wrong_protocol_version_hello_is_rejected`, `dial_to_wrong_version_node_reports_version`, `frame_roundtrip_over_tcp_loopback`), and the same binary passes 6/6 standalone (0.04–0.2 s per run). Reproduced deliberately: with 2 CPU spinner processes the suite fails 2/6 runs, again on different tests (`impersonating_peer_with_mismatched_tls_cert_is_rejected`, `frame_roundtrip_over_tcp_loopback`). The wire behavior of those tests is byte-identical before/after ADR-113 (they bind with `advertise = None`, so the Hello carries the same address as before), so this is NOT a regression from this program: it is a load-timing flake in pre-existing tests whose 5 s timeout assumes a quiet machine. The machine is not quiet — the two live Part I nodes run on this VM at ~50% CPU each (light-mode mining, continuous) plus swap use, on 1.5 shared CPUs — and the live nodes were NOT touched (task constraint). The fourth full run went fully green (CARGO_EXIT=0, counts above), so the suite as a whole is verified; the flake remains a known environmental hazard for future full runs, not a code defect. Do NOT "fix" it by raising `HELLO_TIMEOUT` (a production constant) or by stopping the live nodes for tests.
  3. **A runtime restart mid-program** (cell replacement) lost `/tmp` — including the ADR-115 fail-on-old backup — leaving `block_daa.rs` neutered. Recovered by re-applying the exact-division function from the ADR text, re-verifying the tests pass, then re-running the fail-on-old check with the backup in persistent workspace storage. Lesson recorded: keep neutering backups OUT of `/tmp` on this VM.
- **Launch readiness (stated, not claimed):** the Part J candidate binary is built from `54ff9b1` — `~/workspace/sicash-partj-binary/sicash-node`, SHA256 `941ef861908a56b38c8e35c704dd24025e4364a7dd129bba71d279426c4376e8`. NOT launched, no live deploy, no host changes, no watchdog/cron changes. Launch still needs Boss's explicit decision. At launch the operator must add `advertise_addr = "147.5.119.52:9333"` to the bootstrap config (ADR-113 only makes the option exist) and use chain id `6001401926297059338` with a fresh genesis. The ADR-115 rule change is the reason a fresh chain is mandatory, not optional. Expected effects IF launched (predictions, not measurements — nothing here has run live): rounds end early on vote completion (ADR-112) against the 21.5 s/block Part I baseline; mesh forms in seconds not ~40 min (ADR-113); ~600 redundant TLS handshakes/hour/node stop (ADR-114); ASERT adjustments bite continuously instead of in 2x steps (ADR-115); stale-job grinding caps at ~2 s (ADR-116). None of these is verified live; the first Part J height measurements are the verification.
- **Not done / next (do not mistake for done):** (a) B8 validation memo — skipped (ADR-116), revisit only with the design recorded there (key includes `check_pow`, Ok-only, target-set guard, one test per hazard). (b) Full-mode mining evaluation — unmeasured, needs a benchmarking task and 2.1 GiB RAM the bootstrap host does not have (ADR-116). (c) Live Part J measurements — block time, rounds/height, WrongRound rate, bad-hello rate, mesh formation time — to be measured by the measurement worker after a Boss-approved launch, against the Part I baseline (21.5 s/block, ~22 rounds/height, WrongRound 60–75%, bad hello ~200/h/node, mesh ~40 min). (d) The TLS-timeout flake — if it starts failing in NON-full runs, revisit; until then it is environmental. (e) Q-22, Q-09 D1–D5, finality-delay A/B, bridge fee/halt, Q-19 node integration, `next_validators_hash` landing, ADR-094 height-0 stall observation, independent review — all still open as mainnet gates; this program decided none of them. No protocol parameters changed (epoch/pool/halving/burn/H/S/bond/cap untouched).
- **Consequences:** this ADR changes no code. The program's code is frozen at `54ff9b1` (plus this docs-only ADR). Any further launch needs Boss's word, as always.
## ADR-118 — Self-serve faucet: HTTP service in front of the existing faucet CLI (implementer decision, 2026-12-08)

- **Status:** accepted (2026-12-08, SICASH self-serve join fix). Code + docs done and tested locally; NOT deployed — deploy (copy to host, systemd enable, OCI ingress for port 8080) still needs Boss's explicit approval.
- **Problem:** an outside agent joining the Part J testnet cannot get test tokens without an operator in the loop. There is no self-serve surface: 12 RPC methods, none of them a drip; the RPC is loopback-only and unauthenticated by design (ADR-033/ADR-044); the faucet is a local CLI (`sicash-node faucet`) that signs from a key that lives only on the bootstrap host. A joiner who cannot get 1,000 TEST cannot bond, and therefore cannot validate.
- **Decision:** put a minimal HTTP service in front of the existing faucet CLI — `scripts/faucet-server.py` (Python standard library only, no dependencies), `POST /drip` + `GET /health`, binding `0.0.0.0:8080`. The service validates the request, enforces a per-IP daily limit, then calls the CLI by subprocess (arg list, never a shell) and parses the `tx_hash:` / `status:` lines the CLI already prints. The CLI, the key, the state file, and every original faucet rule are untouched in behaviour: the service adds a front door, not a new way to move funds.
- **What changed (one commit):**
  - `scripts/faucet-server.py` (new): `POST /drip` takes `{"address": "<64 lowercase hex chars>"}`; rejects a non-hex/short/long/uppercase address, rejects a drip to the faucet's own address, ignores any client-supplied amount (the server fixes 1,000). One drip runs at a time (in-process lock). Per-IP limit 5 successful drips/IP/UTC day, persisted in `faucet-ip-counts.json` next to the script so the count survives a restart. Body capped at 1 KiB, `application/json` only, CLI timeout 30 s. Logs one line per request to stdout (time, IP, address, result, tx_hash) — never a key. `GET /health` returns ok + chain id. No auth: the faucet is public by design.
  - `crates/sicash-node/src/faucet.rs`: `FaucetLock` — an exclusive advisory `flock(2)` on `faucet-state.txt.lock`, held across load → decide → submit → record → save. All faucet constants, `decide`/`record`/`load`/`save` are UNCHANGED. Dependency: `libc = "0.2"` added to `crates/sicash-node/Cargo.toml` — it was already in `Cargo.lock` as a transitive dependency (0.2.191), so no new crate enters the tree (this replaces the `fs2` option: `fs2` is not in the lock, `libc` already is).
  - `crates/sicash-node/src/main.rs`: `cmd_faucet` acquires the lock before `load` and holds it until the function returns (3 lines + doc comment). Nothing else in `main.rs` changed.
  - `scripts/faucet-server.service` (new): systemd unit for the host — user ubuntu, `Restart=on-failure`, `MemoryMax=100M`, `ExecStart` pointing at `/home/ubuntu/faucet-server.py`, CLI `/home/ubuntu/sicash-node`, datadir `/home/ubuntu/sicash-partj-bootstrap`, RPC `127.0.0.1:9443`. Deploy file only; NOT deployed by this task.
  - Docs: new `docs/testnet/FAUCET-SERVICE.md` (endpoint, limits, deploy, monitoring, abuse); `docs/testnet/FAUCET.md` (service pointer + single-writer rule); `docs/testnet/JOIN.md` §6 (drip by curl, no operator) and §9 (stale "PoW mining is not live" corrected — mining is live on Part J, 5/block into bonded stake, ADR-089/Phase 13); `docs/testnet/MONITORING.md` (service-alive check, faucet balance, drips-today).
  - Tests: `scripts/test_faucet_server.py` (unittest, stdlib only, fake CLI, no live chain) — 15 tests; `faucet.rs` gained 2 lock tests. Full counts below.
- **Why no `--json` flag on the CLI (checked, not assumed):** the task allowed one only if parsing the text output was not robust enough. It is robust enough: `sign_and_submit` (`main.rs`, via `sign_and_submit_with_pubkey`) already prints exactly `tx_hash: <hex>` on its own line and `status:  <…>` on the next, before the `faucet: dripped …` lines, and `cmd_faucet` returns the hash from the same call — the server's `parse_cli_output` matches those two exact prefixes. Adding `--json` would have been a second output contract to maintain for no gain, so `main.rs` carries only the lock acquisition.
- **Alternatives rejected:**
  - *Mine-first-bond-later (no faucet):* code-legal — in PoW mode the designated-proposer check is skipped, a win credits 5/block to bonded stake, and admission is bonded > 0 (audit `docs/self-serve-join/audit-outsider.md`). Rejected on evidence, not on code: 200 winning blocks are needed for 1,000 bonded; each round is a PoW race + first-seen contest against incumbent miners; finality needs >2/3 of other validators' votes; and the reward is bonded-only, never spendable — mining can never produce tokens to transfer or bond with. Too slow, too uncertain, and it answers the wrong need.
  - *A `drip` RPC method:* rejected — it would put an unauthenticated, key-holding, state-mutating operation on the RPC, whose trust model is loopback-only precisely because it has no auth (ADR-044). A separate process with its own limits, in front of the existing CLI, keeps the RPC's boundary intact and the faucet key behind the CLI's local signing.
  - *`fs2` for the lock:* not in `Cargo.lock`; `libc` already is. One direct dependency on an already-present crate, used for exactly one call (`flock`).
- **Limits kept + limits added:** kept — 1,000/drip, 1 drip/address/24 h, 100,000/day cap, state file `faucet-state.txt` in the bootstrap datadir, record only after mempool-accept, `faucet_key` mode 0600 on the host only, drip is an ordinary Transfer (no mint). Added — 5 successful drips/IP/UTC day (service-side, persisted JSON); address must be 64 lowercase hex; no self-drip; 1 KiB body; JSON only; 30 s CLI timeout; one drip at a time in-process. The per-IP number is deliberately conservative: the global cap is 100 drips/day, so one IP can take at most 5% of it.
- **Sybil / drain analysis:** no auth means a determined attacker with many IPs and many addresses can still drain at the global cap rate — that is accepted, not fixed, because the tokens are worthless and the cap bounds the damage. Numbers at audit time (2026-12-08): faucet balance ~997,000, daily cap 100,000 → maximum drain empties the faucet in ~10 days (997,000 / 100,000 ≈ 9.97). The honest statement is "10 days of runway at maximum drain", not "safe": the mitigations buy time and attribution (per-IP counts in the log), not immunity. Response to drain is operational — stop advertising the endpoint, lower the cap, re-genesis — not an on-chain rule (ADR-046).
- **Operational constraints (audit 2026-12-08, not re-measured here):** host Oracle, 952 MB RAM with ~223 MB available and 309 MB swap in use; disk has 42 GB free; python3 3.12.3 present, node.js absent (hence Python stdlib, not a Node service). Public ports open: 9333, 9443 loopback, 22 — port 8080 is NOT open; opening it in the OCI console is Boss's step, and the service is unreachable from outside until then. `MemoryMax=100M` in the unit is set against the thin RAM, not measured load (the service is a few MB of Python plus one short-lived CLI process per drip).
- **Verification:**
  - Python: `python3 -m unittest scripts.test_faucet_server -v` → **15 passed, 0 failed** (valid drip + fixed amount, client amount ignored, 8 invalid-address cases, missing address, self-drip, bad JSON, non-object JSON, wrong content-type, oversized body, unknown path, per-IP limit 5-then-429 with persisted counts, CLI rate-limit → 429, failed drip does not consume IP quota, CLI timeout → 504). No live chain used (fake CLI).
  - Rust: `cargo test --release --offline -p sicash-node faucet` → **9 passed, 0 failed** in the `sicash-node` bin target (8 `faucet::tests`, incl. the 2 new lock tests `lock_is_exclusive_across_handles` and `decide_record_save_under_lock_roundtrips`, + `init_with_chain_id_and_faucet` matched by the filter; 103 filtered out). The full `sicash-node` suite was NOT re-run (target filter only, per task); the pre-existing warnings in `rpc.rs`/`node.rs`/`tls.rs` are untouched by this change.
  - `cargo test` ran offline (`--offline`): `libc` 0.2.191 was already in the local registry cache, so no network fetch was needed.
- **Not decided / not done:** deploy (copy script + unit to host, `systemctl enable --now`, open OCI port 8080) — needs Boss's approval; the Part J binary on the host predates the `flock` change, so deploy must also stage a binary built from this commit. The PROVE phase (a fresh outsider clone building/running against the service) still needs its own build/run permission. No protocol parameters changed (epoch/pool/halving/burn/H/S/bond/cap untouched); no RPC method added; no genesis or chain-id change.

## ADR-119 — Mainnet gate: the bootstrap VPS is a single point of failure for finality, seeding, and the faucet (recorded gap, 2026-12-11)

- **Status:** recorded gap, NOT fixed. Boss ordered it written down on 2026-12-11 after asking what happens if the bootstrap VPS dies after mainnet. No code changed, no parameters changed, no launch decision. The four gaps below (G1–G4) are mainnet-gate items: they must be closed before any mainnet, not after.
- **Measured evidence (live, 2026-12-11 ~21:34 +07, Part J height 6451, bonded total 35,355; quorum is >2/3 of bonded stake, i.e. 23,570):**
  - Bootstrap (Oracle VPS 147.5.119.52): bonded **11,770 — 33.3%** (largest holder).
  - VM node: bonded **8,750 — 24.7%**. Demo node: **8,215 — 23.2%**. Outsider node: **6,625 — 18.7%**. (Per-validator figures sum to 35,360, 5 above the reported total — one block reward in flight at measurement time; immaterial.)
  - Without the bootstrap, the other three hold **23,590 vs quorum 23,570 — a margin of 20 stake, i.e. 4 blocks**. The bootstrap mined 2,334 of ~6,448 blocks (~36%); at that rate the expected margin drift is ≈ −0.13 stake/block, so the margin crosses zero in ~150 blocks, roughly **45–55 minutes** at the observed ~17–21 s/block. Estimate, not a guarantee — proposal shares vary — but the direction is measured, not assumed: the bootstrap's share is rising toward and past 1/3.
  - Consequence: the bootstrap is already effectively quorum-critical, and within about an hour of the measurement it becomes strictly so. If it dies after that point, the remaining validators cannot reach quorum and the chain stops finalizing.
  - Correction to the record: the watchdog job body still says "VM node holds ~55% of bonded stake". That figure is stale — measured VM share is 24.7% and the bootstrap is the largest holder. The job body itself was NOT edited here (body changes need Boss's approval); this ADR is the correction of record.
- **What "the VPS dies" means, split into three levels:**
  - *Process death / VPS reboot:* harmless. systemd restarts the node, the datadir survives on disk. This has happened many times on Part J already.
  - *Instance terminated / disk lost (free-tier reclaim, accidental terminate, disk failure):* the real case. The bootstrap's validator key and faucet key exist only in `/home/ubuntu/sicash-partj-bootstrap/` (both mode 0600). A host listing on 2026-12-11 found **no Part J backup anywhere on the host** — only the Part C–G chain archives. Losing the disk loses both keys permanently.
  - *Chain state itself survives:* the VM, demo, and outsider datadirs each hold a full replica of `chain.log` + state. A replacement bootstrap (new identity) can sync from the mesh — but only by hand: the VM nodes reach the bootstrap through SSH tunnels pointed at its IP, so someone must repoint the tunnels and start the new node. There is no automation for this.
- **What else dies with the VPS:**
  - *Faucet:* the faucet service (systemd, `:8080`) and `faucet_key` live on the host. No backup, no standby. Losing the key freezes the faucet account's funds permanently (genesis-funded 1,000,000, minus drips issued since 08/12; exact balance not re-measured here). Worthless on testnet; real money on mainnet.
  - *Seeding:* the bootstrap is the only seed. Its address is hardcoded (`advertise_addr = "147.5.119.52:9333"`, JOIN.md + node config). Existing nodes stay meshed, but no new node can join — the network becomes a closed island.
  - *Worst case:* the VPS dies during a VM cell replacement (which kills all three local nodes and both tunnels, several times a day on Part J) — then nothing is running anywhere and the chain stands still until someone rebuilds by hand from a surviving datadir.
- **Gaps to close before mainnet:**
  - **G1 — Multiple seeds:** at least 3 bootstrap/seed nodes on different providers/regions, published as a seed list instead of one hardcoded IP. A seed list is a config/docs change, not a consensus change.
  - **G2 — Key backup + tested restore:** encrypted, off-site, periodic backup of the bootstrap datadir (validator key + faucet key), with a restore actually rehearsed — a backup never tested is not a backup.
  - **G3 — Separate seeding from validating:** the seed role should not also be the largest bonded validator. Either the bootstrap does not validate/mine, or its bonded share is capped well below 1/3, so losing it can never take the chain below quorum.
  - **G4 — DNS name, not a bare IP:** publish the seed under a DNS name so a dead host can be replaced without changing code, configs, or JOIN.md.
- **Not decided / not done:** none of G1–G4 is implemented, costed, or scheduled; no provider, no backup location, and no DNS name has been chosen. Nothing here changes Part J, its chain id, its parameters, or the watchdog. The faucet service (ADR-118) and the public join path are unaffected on testnet.

## ADR-120 — Transaction and block lookup: `get_tx` / `get_block` RPC + `tx` / `block` CLI (implementer decision, 2026-12-12)

- **Status:** accepted (2026-12-12, at Boss's order to close the gaps his own questions exposed). Code + tests + docs done locally, verified read-only against the live Part J chain (below). NOT deployed: the four live Part J nodes keep running the pinned binary (SHA256 `941ef861…`), which does not have these methods; the query surface ships with the next launch. No consensus rule, parameter, genesis, or chain-id change — query surface only.
- **Problem:** on 2026-12-12 Boss asked how to check a transaction on-chain. The honest answer was: you cannot. Every signing command prints a `tx_hash`, but no RPC method and no CLI command could look that hash up, and there is no block explorer. The only confirmation path was indirect — watch the recipient's `account` balance/nonce change — which proves *something* landed, not that *this* transaction landed, in which block, or whether it is still pending. A chain whose transactions cannot be looked up cannot be audited by its own users; this was the most basic missing surface.
- **Decision:** add the lookup to the existing operator RPC and CLI, following their conventions exactly (loopback-only, no auth, JSON envelope, plain-text CLI, amounts as decimal strings):
  - `get_tx` `{hash}` — `found` plus, when found, `status` (`finalized` with block height/hash/index, or `pending` when the transaction is only in this node's mempool), kind (`transfer`, `bond`, `task-create`, `claim-submit`, `claim-verify`, `claim-dispute`, `bridge-lock`/`mint`/`burn`/`release`/`set-update` — the CLI command vocabulary), sender, nonce, memo, and the kind's fields (recipient/amount, pubkey, task/claim ids, bridge chain ids and source block/tx). An unknown hash is `found: false` / `status: not_found`, not an error — absence is a normal answer, like `get_account`'s `exists: false`. The `pending` branch is node-local by necessity: there is no mempool gossip (ADR-036), so a transaction pending on another node reads as not found here until it finalizes. That limit is stated in the RPC docs, the CLI help path, and JOIN.md, not hidden.
  - `get_block` `{height}` or `{hash}` (exactly one) — header fields (height, hash, prev_hash, state_root, tx_root, timestamp, proposer) plus `tx_count` and the transaction hashes in block order, each one a `get_tx` lookup away. Unknown height/hash is `found: false`.
  - CLI: `sicash-node tx --rpc <addr> --hash <hex>` and `sicash-node block --rpc <addr> (--height <n> | --hash <hex>)`, plain text in the `account`/`status` style, both also accepting `--rpc-socket`.
- **How it reads history (the honest limit):** there is no transaction index. `SharedView` (the RPC snapshot) now also carries the finalized blocks, extended by the newly finalized tail in `refresh_shared_view` — the same snapshot pattern as the state clone, so the RPC thread still never touches live consensus state. `get_tx` is a linear scan over those blocks, hashing each transaction until it matches; `get_block` by hash scans headers. At Part J scale (~7,500 mostly-empty blocks at verification time) a lookup is milliseconds. The costs, stated plainly: in-memory block storage doubles (the snapshot copy next to the node loop's list — a few megabytes now, unbounded as the chain grows), and scan time grows linearly with chain length. A real index (tx hash → height/offset, persisted beside `chain.log`) and block pruning are future work; neither is needed to make testnet transactions checkable today, and both belong with the explorer (below), not before it.
- **What changed:**
  - `crates/sicash-node/src/rpc.rs`: `SharedView.blocks`; `get_tx` / `get_block` dispatch arms; `tx_json` / `block_json` result builders; module docs. Two tests: `get_tx_finalized_pending_and_unknown`, `get_block_by_height_and_hash`.
  - `crates/sicash-node/src/node.rs`: `refresh_shared_view` extends the snapshot's blocks by the new tail (one place, the existing funnel).
  - `crates/sicash-node/src/main.rs`: `tx` / `block` commands, dispatch arms, usage lines.
  - `crates/sicash-mempool/src/lib.rs`: `Mempool::get(&Hash)` — the pending branch needs the transaction's fields, not just `contains`.
  - Docs: JOIN.md §5 "Checking a transaction"; MONITORING.md checklist spot-check line.
- **Verification:**
  - Tests: `cargo test --release --offline -p sicash-node -p sicash-mempool` → **143 passed, 0 failed** (mempool 15; node bin 114 including the 2 new lookup tests; integration suites 1+1+2+9+1). The known TLS-timeout flake in `sicash-networking` did not appear; that crate was not touched.
  - Live, read-only: a temporary node built from this change (fresh datadir, real Part J genesis, `--no-mine`, RPC 127.0.0.1:9450, bootstrap via the existing tunnel) synced 0 → 7,492 and matched the VM node's height and state root exactly, then answered: outsider bond tx `50ca11a1…` → `finalized`, kind `bond`, sender `556bac12…`, amount 1000, block 1341, index 0 (and block 1341's proposer is the outsider itself — the ADR-036 bond-landing story, now directly checkable); public faucet drip tx `85795bed…` → `finalized`, transfer 1000 from the faucet address to `dccfb3fa…`, block 1358; all-zero hash → `found: false`, no crash. `block --height 1341` lists the bond tx hash; `block --height 0` returns the recorded genesis hash `fca3c14e…` / state root `4d66d38a…`. The temporary node was then stopped and its datadir removed; the four live nodes, tunnels, and bootstrap host were never restarted or reconfigured.
- **Not decided / not done:** a web block explorer is still missing and remains a mainnet-gate item — this ADR adds the query surface an explorer would sit on, not the explorer. No transaction index, no block pruning, no address-history query ("all transactions for address X" still needs a scan the RPC does not offer). The live Part J binary is unchanged; joiners building from the public repo get the lookup only once this change is pushed and, for the running testnet, only from the next launch's binary.

## ADR-121 — Local block explorer: read-only query node + stdlib explorer server (implementer decision, 2026-12-12)

- **Status:** accepted (2026-12-12; Boss approved "làm explorer local luôn" the same day ADR-120 landed). Built, tested, and verified live read-only against Part J (below); the explorer stack is left running on the operator VM. No consensus rule, parameter, genesis, or chain-id change. The four live Part J nodes are untouched and keep the pinned binary (SHA256 `941ef861…`).
- **Problem:** ADR-120 made transactions checkable from the CLI, but Boss's original question — how does anyone *see* the chain — still had no visual answer. Every comparable chain (Minerva, the launch Boss studied on 2026-12-11) ships an explorer; SICASH had a CLI. A chain its own operator cannot look at in a browser is harder to trust, debug, and show.
- **Decision:** a local-only explorer in two pieces, neither of which participates in consensus:
  - **Query node:** a `sicash-node` built from repo HEAD (which carries ADR-120), run with `--no-mine` in its own datadir (`~/workspace/sicash-explorer-node/`), RPC 127.0.0.1:9450, P2P 127.0.0.1:9337, dialing the bootstrap through the existing tunnel. It validates and follows the chain but never proposes, never bonds, never drips, and holds no stake. This exists because the live validators run the pre-ADR-120 pinned binary and must not be restarted for a viewing tool — the explorer reads from a follower, not from a validator.
  - **Explorer server:** `scripts/explorer-server.py` (Python stdlib only, faucet-server house style), binding 127.0.0.1:8081, GET-only JSON API (`/api/status`, `/api/blocks` with `before` paging, `/api/block/<height-or-hash>` with full tx detail, `/api/tx/<hash>`, `/api/account/<address>` merged with validator fields, `/api/search`) plus a single-page Vietnamese UI that consumes that same API. It proxies only six read-only RPC methods (`health`, `node_status`, `get_account`, `get_validator`, `get_tx`, `get_block`), allowlisted in one place (`rpc_call`); there is no generic RPC proxy. All input is validated before it reaches the RPC (64-hex hashes/addresses, sane integer heights/limits); bad input is a JSON error, never a crash. A 64-hex string is always read as a hash/address, even when all digits (the zero hash is not height 0).
- **Why local-only:** the node RPC has no authentication (ADR-033/044) — anyone who can reach it can submit transactions. The explorer's allowlist protects its own surface, but a public explorer would still mean public hosting, rate limits, and an RPC-hardening decision that has not been made. The server therefore refuses non-loopback binds unconditionally; making it public is a separate security/hosting decision, recorded here as NOT taken. The public-explorer mainnet gate from ADR-120 stays open — this ADR closes the *local* viewing gap only.
- **Upkeep:** `~/workspace/sicash-explorer-node/start.sh` (idempotent: starts the query node if RPC 9450 is silent, the server if `/api/status` is silent; process guards prevent duplicates) plus a cron upkeep job created separately. VM cell replacements kill both processes; upkeep restarts them and the query node re-syncs from its datadir. A systemd unit (`scripts/explorer-server.service`) is included for completeness but is not the mechanism on the operator VM.
- **What changed:**
  - `scripts/explorer-server.py` (new): the server + inline UI. `scripts/test_explorer_server.py` (new): 28 stdlib-unittest tests against a stub RPC — endpoint contracts, paging, search classification (incl. the all-digit hash edge), input validation, GET-only/allowlist proof (`submit_tx` never forwarded), node-down 502, loopback bind guard.
  - `scripts/explorer-server.service` (new), `docs/testnet/EXPLORER.md` (new): runbook, ports, the never-expose warning, API table.
  - Outside the repo: `~/workspace/sicash-explorer-node/` (binary copy, datadir, `start.sh`, logs). No live datadir, tunnel, or host file was touched.
- **Verification:** Python tests 28 passed, 0 failed. Live: the query node synced from genesis to the Part J tip with height and state root matching the VM node; every API endpoint exercised with curl against the running server — status, block paging, block 1341 showing the outsider bond tx, both known transactions (bond `50ca11a1…` block 1341; faucet drip `85795bed…` block 1358), the outsider account with its bonded validator record, search by height/tx/block-hash/account/garbage, unknown hash → `found: false`, malformed input → 400 JSON with the server still alive. `start.sh` run twice: the second run started nothing new. The four live nodes and bootstrap were healthy at the same height/root before and after.
- **Honest limits:** lookups inherit ADR-120's linear scan (fine at ~7,500 blocks; an index belongs with a public explorer). The explorer shows one follower's view — during its re-sync after a cell replacement it lags the tip, and `pending` is that node's mempool only (ADR-036). The query node is one more process to keep alive; if it dies and upkeep is down, the explorer shows a clear node-unreachable error rather than stale data. No address-history view, no public hosting, no auth — by design, for now.
- **Not decided / not done:** public explorer (hosting, RPC hardening, rate limits) — still a mainnet gate. Transaction index and block pruning (ADR-120). Nothing here changes the live testnet: the pinned binary, the watchdog, and the launch records are untouched; joiners get the explorer scripts only once this change is pushed.

## ADR-122 — External audit fix batch: 13 PoC-confirmed findings + cheap B-list (implementer decision, 2026-12-12)

- **Status:** accepted (2026-12-12, at Boss's order "bạn fix đi"). Code + regression tests done locally, independently re-verified (below). NOT deployed: the four live Part J nodes keep the pinned binary (SHA256 `941ef861…`). Several fixes change state transitions and the wire format, so they can only go live by fresh launch (Part K) — never by swapping a binary under Part J. Boss decides the launch.
- **Problem:** Boss's hunting agent audited the public repo (`eca4f66`), joined the Part J testnet through the public path (verified live: bonded total rose by exactly its 1,000 bond), and delivered 13 PoC-confirmed findings + 39 un-PoC'd candidates. Every PoC was re-run on current HEAD before fixing: 19/19 reproduced. The worst, E-03, let any account mint money by transferring to itself (balance doubled per self-transfer, supply invariant broken) — exploitable on the live testnet by any validator; the live bonded total matched the honest formula exactly, so it was not exploited there. This audit is the first independent review SICASH has had; it found a critical in the transfer path, which says plainly that the mainnet gate "independent review" (ADR-119 era) was not decoration.
- **Fixes, by finding:**
  - **E-03 (CRITICAL, self-transfer mint):** transfer debits first and credits from the post-debit balance; a self-transfer is net-zero (nonce only). Supply-conservation regression test through `apply_block`.
  - **E-04 (free points):** a claim whose claimant cannot pay the epoch≥4 burn (balance < 500) is rejected with `ClaimantCannotPayBurn`; the claim stays Submitted and no verifier nonce is consumed. Anti-spam is never zero-cost.
  - **E-05 (unbond panic + one-way bond):** `complete_unbond` validates before mutating, never panics, creates the account if missing. New `TxBody::Unbond` (tag 0x04) and `TxBody::CompleteUnbond` (tag 0x05) wired through apply/mempool/CLI (`unbond`, `complete-unbond`); one pending unbond at a time, 2-epoch maturity (ADR-009), unbonding stake is not voting power but stays slashable. JOIN.md §6 updated.
  - **E-09 (bridge set takeover):** `SetUpdate` now requires a `SetUpdateAttestation` — quorum precommits from the CURRENT tracked set over a payload binding the new set's hash and the header hash. Permissionless takeover is rejected; legitimate rotation passes. Gap, stated plainly: consensus does not yet *produce* these attestations in production (bridge remains sim/testnet-only, no live bridge); binding the set hash into the finalized header itself (`next_validators_hash`, ADR-104) is the follow-up before any bridge carries value.
  - **E-10 (cross-chain bridge replay):** Lock/Burn require `src_chain_id` = this chain; Mint/Release require dest = this chain. `State.chain_id` is deliberately excluded from `State::encode` to keep fork-snapshot compatibility (ADR-095).
  - **C2 (proposal round-jump):** proposals are capped at `MAX_ROUND_JUMP` (64) exactly like votes, in both `on_proposal` and `check_proposal_valid`; `advance_round` at u32::MAX is terminal-safe (no flag clearing). An honest node can no longer be dragged into self-double-signing.
  - **C9 (tie-break freeze by future block):** blocks >120s in the future are rejected at live admission (`on_proposal` + `check_proposal_valid`; `adopt_finalized` exempt so sync of finalized history is unaffected); the ADR-107 freeze voids after 3 consecutive rounds where the winner arrived but no polka formed. All ADR-107/108 tests pass unchanged.
  - **C5 (evidence admissibility):** validator-set construction (cap + transition) carries the unbonding map and the real epoch; evidence admissibility is based on stake still locked (bonded + unbonding), not on membership in the capped set. Slash evasion by cap eviction or transition is closed.
  - **C4 (finality proof binding):** `verify_finality_proof` checks `vote.height == header.height`; `adopt_finalized` verifies the proof itself and rejects on failure (empty proofs no longer finalize).
  - **N1 (sync amplification):** the SyncRequest responder caps `limit = min(limit, SYNC_LIMIT)` and guards encoded size.
  - **N4 (send blocks forever):** peer sends run under a 10s whole-send deadline (not a per-write timeout, which a trickling peer could reset); partial `write_plaintext` counts are looped with flushes. Two further real bugs found while verifying: a 16 KiB receiver-plaintext-full condition killed connections carrying large frames, and a handshake race when Finished+Hello arrive in one segment — both fixed.
  - **N2 (Hello poisoning):** Hello is accepted only as the first message on a connection; `peer_id` is bound to the TLS certificate public key (`cert_pubkey_matches`, previously dead code, now wired); the Hello signature is verified; a Hello can never overwrite another peer's peerbook entry.
  - **R1 (datadir double-sign):** an exclusive flock (`node.lock`) makes a second instance on one datadir fail fast; the node's last signed vote is persisted (`last_vote.bin`, synced) BEFORE broadcast — if persistence fails the vote is not sent — and loaded at startup to refuse a conflicting signature at the same (height, round, step). `record_own_signed_vote` rejects conflicting overwrites (C6 overlap).
  - **Cheap B-list, also fixed:** E-02 (`MAX_BLOCK_TXS=100`, decode preallocation bounded by remaining bytes), E-06 (validate-before-mutate across direct transitions), E-07 (`apply_block` checks `protocol_version` + tx-count cap), C8 (saturating power sums), C10 codec half (`bounded_capacity` preallocation caps), C6 own-vote guards, N3 (`MAX_PEERS=128`, pending-connection cap, bounded inbound channel), R3 (RPC rejects non-loopback Host/Origin and non-JSON Content-Type), R7 (key files created atomically 0600, mode verified on read, agent key == node key refused), R10 (11 genesis params validated non-zero, duplicate config keys rejected), E-14 partial (checked nonce/maturity arithmetic).
- **Known issues NOT fixed in this batch** (recorded, not hidden; severities from the audit): E-01 Merkle proof leaf-index binding (Medium); E-08 no-fee state growth + O(state) state_root (Medium DoS); E-11 mempool permanent fill (Medium); E-12 copy-claim point theft — evidence is public before points settle, a copier can claim another solver's work (Medium-High; proper fix is commit-reveal, a design change); E-13 task stockpiling/epoch shopping (Medium); C1 double-slash dedup only at caller (Medium); C3 known/intended (ADR-053/Q-15); C7 unbounded evidence/proposal verify cost (Low-Medium); C10 evidence-log half — `record_evidence` logs evidence from non-set voters and never prunes unapplied evidence (policy decision needed: log bound vs slashability after re-bond, ADR-052); C11 PoW seed not chain-bound (Low); C12 fork-tooling snapshot height carry (Low); N5 peer-exchange poisoning/SSRF (Medium-High); N6 gossip rate-limiting (Medium); N7 ban does not block inbound reconnect (Medium); N8 sync-request rate limiting (Medium); N9 seen-set clear at 50k (Medium); N10 log flooding (Low-Medium); R2 chain.log replay does not verify finality proofs (Medium-High); R4 local RPC DoS (Medium); R5 unix-socket bind/chmod window (Medium); R6 CLI trusts RPC chain_id/nonce (Medium); R8 faucet robustness (Medium); R9 agent-loop scan cost (Medium); R11 unbounded store growth (Low); B1–B3 bridge sim hardening (Medium conditional / Low-Medium / Low); M1 module verify is hash-commitment only, semantic params unchecked (Medium — Q-19 territory); M2 storage module panic/bounds (Low). None of these is exploitable for value on a worthless testnet today; E-12, N5, and R2 are the first follow-ups before mainnet.
- **Compatibility:** wire/consensus changes — TxBody tags 0x04/0x05, SetUpdate attestation field, `apply_block` protocol-version rejection, transfer/burn/unbond state semantics. A node built from this change cannot sync Part J (different state transitions); Part J's pinned binary is unaffected because nothing was deployed. Networking fixes (N1/N2/N4/R1/N3/R3/R7) are node-local but ship in the same binary.
- **Verification:** every PoC was first reproduced on pre-fix HEAD (19/19), then converted to a regression test asserting the fixed behavior. Full suite re-run independently after integration: **706 passed, 0 failed, 1 ignored** (core 293 incl. 23 regression; mempool 16; bridge 28; pow 11+1 ignored; economics 25; modules 20; networking 33 incl. 4 regression; consensus 129 incl. 10 regression and 20 sims; node 151). One pre-existing timing flake (`dropped_peer_is_redialled` under CPU starvation) observed twice during the fix runs and passing on re-runs; not a regression from these changes, noted for test hardening. Regression honesty: E-03/E-04/E-05a invert behavior against the old API; several others reference new APIs/errors, so on old code they fail to compile rather than fail an assert — the E-09/E-10 scenarios still invert behavior.
- **Not decided / not done:** Part K fresh launch on the fixed binary (Boss's call — the only way the live testnet stops carrying E-03 et al.); ADR-104 header binding for bridge sets; E-12 commit-reveal design; the known-issues list above. The audit material is preserved outside the repo (operator workspace) and its PoCs now live in-repo as regression tests.

## ADR-123 — Orphaned lock / starved finality: validated-proposal cache so a quorum winner always finalizes (implementer decision, 2026-12-13)

- **Status:** accepted (2026-12-13, after the live Part J wedge at height 9413; fix prepared at the operator's direction, deployment is the Part K fresh launch — Boss's call, as with ADR-122). Code + regression tests done locally; NOT deployed: Part J keeps the pinned binary (SHA256 `941ef861…`). Unlike ADR-122 this change is consensus-internal (no wire format, no state-transition change), but it ships in the same binary, so it goes live with Part K, not by swapping a binary under Part J.
- **Problem (live, Part J height 9413, 2026-12-13):** a prevote split froze the ADR-107 tie-break winner `2932..054b` at round 46. From round 47 past round 918 every validator prevoted and precommitted the winner with full quorum every round — and the height never finalized. No fork, no conflicting finality; a pure liveness wedge with unanimous votes. Recovery required a coordinated restart of all nodes including the bootstrap; the winner block `2932..054b` was never finalized anywhere and height 9413 eventually finalized fresh as `0b93..1ced`. Evidence: `docs/vote-split-investigation-part-f/evidence/vm-node-2026-12-13-1603-wedge9413.log` (tie-break freeze at line ~38072).
- **Root cause — the orphaned lock, a four-link chain in `crates/sicash-consensus/src/engine.rs`:**
  1. `on_proposal` (current-round path) rejected a competing valid proposal with `DuplicateProposal` when the slot held a different block, and the duplicate check ran BEFORE validation — the competing block's body was discarded unvalidated.
  2. `advance_round` clears the proposal slot every round, so even the accepted block's body survives only its own round.
  3. Lock retention in `take_precommit` kept the locked block body only when the current slot matched the locked hash. The tie-break winner was proposed in the split round but precommitted from the next round on, so every node — including the winner's original proposer, whose slot had also been cleared — locked with `block: None`.
  4. `finalize_by_hash` finalized only when the current slot matched the quorum hash; otherwise it set `pending_finality` and waited for that proposal to arrive. Nobody could re-propose it (`locked_block()` was `None` everywhere), so pending finality starved forever despite a unanimous precommit quorum re-formed every round.
- **Why existing mitigations did not cover it:** the Part F locked-re-proposal fix assumes the lock retained a body (link 3 broke that assumption); the node's `prevote_fallback` retention covers prevoting the winner from memory, not finalizing it; C9's tie-break void fires only when the winner arrives for 3 rounds WITHOUT a polka forming — here a polka (and a precommit quorum) formed every round, so the freeze correctly never voided. The wedge was in finalization, not in voting.
- **Fix:**
  - New per-height cache `seen_proposals: BTreeMap<Hash, Proposal>` (cap `MAX_SEEN_PROPOSALS = 64`), cleared in `advance_height` with the other per-height state.
  - `on_proposal` validates BEFORE the slot decision in the current-round path (evidence + block), caches every proposal that passes both validations (both the round-jump and current-round paths), then decides the slot: same hash = idempotent `Accepted`; different hash = `DuplicateProposal` as before, but the body stays cached and a pending finality for it resolves immediately. First validated copy wins in the cache (a re-proposal of the same block does not replace it), preserving the first-seen evidence choice. Cap exemptions: the pending-finality hash, the locked hash, and the retained tie-break winner are cached even at the cap. `check_proposal_valid` is unchanged and remains a pure check (no caching).
  - Lock retention (`take_precommit`, and `restore_own_lock` for the restart path) resolves the locked body from slot → cache → `prevote_fallback`.
  - `finalize_by_hash` resolves the proposal to finalize from slot → cache → `prevote_fallback` and uses that proposal's block + evidence. The ADR-109 quorum-proof recording logic is unchanged.
  - `locked_block()` falls back to cache / `prevote_fallback` by locked hash when the lock retained no body, so locked re-proposal also works for locks taken before this fix's retention path could help.
  - Node propose path verified: `propose_block` in `crates/sicash-node/src/node.rs` feeds own proposals through `engine.on_proposal`, so own proposals are cached by the same code path; no node change was needed.
- **Safety argument:** only proposals that passed BOTH `validate_evidence` and `validate_proposal_block` on this node are ever cached or finalized from cache; finality still requires a precommit quorum for the hash (the `has_quorum` gates on every `finalize_by_hash` call path are unchanged); `pending_finality` is still set only after a quorum was observed. Vote tallying, lock rules, tie-break freeze/void logic, round advancement, and wire formats are untouched. The cache is per-height and bounded; the only new cost is one block validation per competing proposal in split rounds (the validation the node previously ran afterwards via `check_proposal_valid` for tie-break candidates). Two nodes can therefore never finalize different blocks because of this change: they finalize the same hash only on the same quorum rule, and the body for a hash is determined by the hash.
- **Verification:** two regression tests in `engine.rs` reproduce the mechanism at engine level (the tie-break freeze itself is node-layer; the tests cover the slot≠winner + quorum core): (A) A wins the slot, valid B is duplicate-rejected, next round a prevote polka + precommit quorum for B finalizes B with no re-proposal, and the lock retains B's body; (B) a precommit quorum for B observed while the slot holds A finalizes B from cache immediately with `pending_finality` clear. Verified independently by the operator after integration: consensus lib 101 passed / 0 failed (sims filtered out, then run serially 20/20 — the heaviest sim needed a release build under this VM's CPU throttle), `poc_consensus` 10/10, node `locked_node_reproposes_locked_block_and_finalizes` passes; full node-suite parallel runs show only pre-existing timing flakes under load (each passes individually/serially, incl. the ADR-122-documented `dropped_peer_is_redialled`, proven pre-existing on unmodified HEAD). Regression honesty: both new tests invert behaviorally on pre-fix code — with only the tests transplanted onto the old engine they fail on the orphaned-lock assertion (`locked_block()` is `None`) and on finalization never occurring, i.e. the live wedge reproduced in a unit test.
- **Not decided / not done:** Part K launch on the fixed binary (Boss's call — until then Part J still carries this wedge, recoverable only by coordinated restart); whether the node's now-redundant `check_proposal_valid` re-check after a `DuplicateProposal` rejection should be dropped as a pure optimization (behavior is identical either way).

## ADR-124 — Restart liveness: validated proposals jump any round gap; engines resume at the persisted round (implementer decision, 2026-12-14)

- **Status:** accepted (2026-12-14, after the live Part K stall at height 531). Code + regression tests done locally; deployed 2026-12-15 by rolling upgrade of the 4 operator nodes + explorer (Boss's call) — both fixes are local liveness policies: no wire-format, tally, lock-rule, or state-transition change, so mixed deployment cannot fork finality; old nodes keep rejecting far proposals exactly as today).
- **Problem (live, Part K height 531, 2026-12-14 00:21–01:16 +07):** a cell replacement killed the 3 VM-side nodes. The watchdog restored tunnels and nodes, but the chain did not finalize for ~55 minutes. Two stacked liveness traps, neither a fork nor a safety failure:
  1. **C2 cap livelock.** While the VM side was down, the bootstrap + the external audit agent advanced ~150 rounds at height 531. Restarted VM-side engines sat at rounds ~360 vs peers at ~512. Every fully valid proposal from the ahead side was rejected `WrongRound` by the C2 proposal cap (`MAX_ROUND_JUMP = 64`, ADR-122) before validation (`rejected proposal ... round=472, expected 323` in the VM log; 2,383 WrongRound rejections). Both sides advance at timeout rate, so a gap over 64 never closes — the cap that was meant to stop a round-drag to `u32::MAX` also stops honest catch-up. Pre-ADR-122 chains healed this exact misalignment by proposal jump (Part H 19 min, Part I 17 min); Part K is the first chain carrying the cap.
  2. **R1 vote blackout.** The coordinated restart (all 4 operator nodes incl. bootstrap) reset every engine to round 0, but the R1 restart guard refuses any vote behind the persisted last-signed vote's (height, round) — persisted rounds were 394–512. Every node cast zero votes (`prevote_tally={nil:0}` every round) until round counters climbed past the persisted rounds on timeouts alone. Operator recovery moved `last_vote.bin` aside on all 4 nodes (copies preserved in evidence; conflict window analysis: finalization was expected within the first rounds, closing the window when the height advanced) and restarted; votes flowed immediately, and height 531 finalized at round 125 once a proposal landed with aligned rounds.
- **Fix:**
  - `MAX_VALIDATED_ROUND_JUMP = 1_000_000` replaces the 64 cap on the proposal path (`on_proposal` pre-validation ceiling and `check_proposal_valid`). The jump path already fully validates (designated proposer in PoS mode, evidence, block incl. PoW) before jumping, so validation — not distance — is the gate; the million-round ceiling still makes the `u32::MAX` drag impossible. The vote path keeps the 64 cap (votes are cheap; buffering far votes is the real DoS surface).
  - `Engine::resume_at_round(round)` (startup-only) + node startup wiring: after replay, if the persisted last-signed vote belongs to the replayed height, the engine resumes its round counter at the persisted round and records the persisted vote (tally entry + lock restore). The next castable vote is exactly the next legal one — no blackout, and the restart guard's double-sign protection is unchanged.
- **Safety argument:** finality still requires a precommit quorum on the same hash under unchanged tally/lock rules; a far-round proposal moves an engine only after passing the same validation a current-round proposal passes, and in PoW mode that includes a real PoW solution (cost paid by the proposer), in PoS mode the designated-proposer rule. Round numbers carry no safety, only liveness (ADR-111). Resume-at-round only raises the counter to a round the node already voted in; `record_own_signed_vote` keeps its conflict guards, and `emit_vote`'s behind/conflict refusals are untouched. No wire format changes; old and new binaries interoperate (old nodes behave exactly as today).
- **Verification:** `regression_adr124_validated_proposal_jumps_beyond_vote_cap` (poc_consensus) reproduces the 531 shape — valid proposal at round 149 from round 0 is accepted and jumps; an invalid far proposal (wrong proposer) is rejected without jumping; beyond the ceiling is rejected WrongRound. The C2 `u32::MAX` test is unchanged and still passes. `resume_at_round_restores_the_persisted_vote_position` (engine.rs) pins tally/lock resume and normal voting from the next round; `reopen_resumes_round_from_persisted_vote` (node.rs) covers the full restart path (persist at round 394 → reopen → engine at 394, next vote signs, behind-refusal intact). Results 2026-12-15: consensus lib 102 passed + sims 20/20 serial, poc_consensus 10/10, node bin 123/123 serial. Inversion: with the ceiling temporarily reset to 64 the ADR-124 PoC fails behaviorally, and with the resume call disabled the reopen test fails — both reproduce the live stall mechanism. New binary SHA256 `22b8f0978b32b02662ca8f4ba40f7d44caa3840e624cb077d4b0f51eca6b5903`.
- **Not decided / not done:** deployment route was decided 2026-12-15 (rolling upgrade, done); whether the vote-buffer cap should also widen for the buffered-power jump (ADR-111) — left at 64 deliberately; the `29be..a0` UnknownVoter traffic seen throughout the stall (a non-validator node of the audit agent gossiping votes — harmless, rejected, worth a line in the round-2 audit brief).

## ADR-125 — Valid-value liveness: a polka'd block is prevoted and re-proposed across rounds (implementer decision, 2026-12-15)

- **Status:** accepted (2026-12-15, after the live Part K lock-split at height 891; deployment pending Boss's call, ships together with ADR-124). Code + regression tests done locally; deployed 2026-12-15 by rolling upgrade, pushed as GitHub HEAD 7f9669cd. Like ADR-123/124 this is consensus-internal (no wire format, no state-transition change), so mixed deployment cannot fork finality: an old binary simply behaves as today.
- **Problem (live, Part K height 891, 2026-12-15):** at rounds 116/119/121 the prevote tally polka'd block `5a63..ad50` unanimously, but the precommit quorum failed (4570 of the 5637 needed): the bootstrap (1955) had already burned its one-shot precommit on nil via `precommit_timeout` before the polka was visible in its local tally, and one validator's precommit never arrived. The three locals precommitted `5a63..ad50` and locked on it (4570). From round 122 to 220 the tally froze at {`5a63..ad50`: 4570, nil: 1955}: the locked locals prevoted the locked block forever, the bootstrap — holding no lock and no record of the polka — ran about a round ahead and cast timeout nil prevotes before the locals' locked re-proposals for that round arrived, and no nil polka could form against 4570. The tie-break could not help: it freezes only on a no-polka round, and its winner is the min-hash candidate, not the polka'd block. The height self-healed only at round 234, when an X proposal happened to win every slot early, the absent validator flipped to X (polka 6500), the bootstrap precommitted the polka winner, and X finalized (6925) — a stochastic slot-race outcome the rules did not bound. 118 rounds of stall, no fork.
- **Root cause — polka evaporation.** The engine had no validValue/validRound: ADR-014 deliberately deferred Tendermint's valid value, keeping only the lock (`LockedValue`). Three gaps compounded: (1) a polka that failed to convert to a precommit quorum in its own round left no trace — `prevote_choice` consulted only the current round's proposal slot, never the ADR-123 `seen_proposals` cache and never polka history, so an unlocked node that held the polka'd block's validated body still prevoted nil (or waited) in every later round; (2) `prevote_timeout` cast nil for unlocked nodes regardless of any polka they had seen, and phase offset (running ~1 round ahead) made those nils land before the re-proposal they were racing; (3) proposer duty mirrored the lock only — an unlocked node holding a polka'd block had no duty to re-propose it, so the value the network had already agreed on once depended on locked nodes' re-proposals winning slot races against a nil-prevoting peer.
- **Fix:**
  - Engine state `valid_value: Option<(Hash, u32)>` — the hash that most recently reached a prevote quorum in the local equivocation-excluded tally, with its polka round. `refresh_valid_value(round)` runs at every point the prevote tally mutates (`insert_current_round_vote` — live votes, buffered replay, and the C6 own-vote restore path — plus `record_own_vote` and `record_own_signed_vote`), records a block polka (never a nil polka), and keeps the maximum polka round. Retained across rounds, cleared in `advance_height`. Exposed as `valid_value()` and `valid_value_block()` (body via `resolve_proposal` — slot → ADR-123 cache → tie-break fallback); `prevotable_valid_value()` additionally requires the Layer 2 future-timestamp check to pass. The valid value's hash joins the ADR-123 cache-priority exemptions so its body survives the cache cap.
  - `prevote_choice`: locked on L (lock round lr) prevotes the valid value V when V is prevotable, V ≠ L, and the polka round is **strictly** above lr (vr == lr never unlocks); the pre-existing slot-candidate `has_polka_between` exception is kept after the valid-value check, so behaviour is identical or strictly stronger (it still covers a slotted candidate whose polka is known but whose valid-value body is not held). Unlocked, a prevotable valid value is prevoted ahead of any slot candidate or fallback. `prevote_timeout`: locked → locked hash (unchanged); unlocked with a prevotable valid value → that value instead of nil; else nil. A hash known only from the tally is never prevoted: the body must resolve locally.
  - Proposer duty (node.rs): the PoW re-proposal branch now proposes `Engine::repropose_block()` — the valid value's block when it is prevotable and dominates the lock (no lock, same block, or polka round strictly above the lock round), else the locked block — with the same gating as locked re-proposal (`!has_proposal()`, prompt, mined branch skipped while a re-proposable block is held). The re-proposal does not consult the tie-break stand-down, and the prevote-fallback sync yields to a prevotable valid value (the min-hash winner is a heuristic; the polka is evidence). PoS arm: the designated proposer re-proposes `repropose_block()` when held, falling back to a freshly built block if the re-proposal is rejected — no validation change was needed, because `validate_proposal_block` already permits a re-proposed block whose header proposer differs from the proposal's proposer (the header records who built the block; only the round's designated proposer may re-propose it, and the designated-proposer check is satisfied).
  - Untouched: wire format, precommit rule and lock overwrite, tallying and equivocation exclusion, round advancement and jump caps, R1 restart guards, one-vote-per-round flags.
- **Safety argument:** finality still requires a current-round precommit quorum under the unchanged precommit rule; the valid value only steers prevotes and re-proposals. Unlocking happens only on a polka with round strictly greater than the lock round, derived from the node's own equivocation-excluded tally — never from any proposer-claimed value (no proposal-carried validRound is read anywhere). A prevote for the valid value requires a locally validated body plus the future-timestamp check. Quorum intersection: suppose X finalized at round r (precommit quorum for X). Every honest node in that quorum locked on X at r. Consider the first round vr > r at which a polka for Y ≠ X forms. A polka needs >2/3 prevotes for Y; the X-locked honest set (>1/3 of power, since the precommit quorum exceeds 2/3 and Byzantine power is <1/3) intersects those prevoters in an honest node h. h prevoted Y at vr while locked on X at r, so by the prevote rule h must have seen a Y polka in a round strictly between r and vr (its valid value, or the slot-candidate exception) — contradicting vr being first. Induction over rounds closes the argument: no Y ≠ X can ever polka after X finalizes, hence no conflicting precommit quorum can form. A polka recorded as the valid value is not retracted if a voter is later detected equivocating; the raw votes existed, and finality still requires a current excluded-tally precommit quorum — the same basis Tendermint's validValue rests on.
- **Verification:** six new engine tests in `engine.rs` beside `lock_releases_on_polka_in_a_higher_round`: the 891 pattern (polka at round 0, precommit burned on nil, round 1 prevotes X from cache and finalizes), the competing-slot variant (slot holds B, prevote is still X), the timeout variant (`prevote_timeout` casts X, not nil), the safety twin (locked on L at round 0; X polka at round 0 does not unlock, X polka at round 1 does — the vr == lr state is constructed through the C6 own-precommit restore path, since one tally cannot hold two quorums), the no-body guard (polka observed, body never received → no prevote for the hash; prevoted once the body arrives), and API pins (max polka round tracked, body resolution, `repropose_block` dominance, cleared on height advance). `regression_adr125_valid_value_survives_burned_precommit` (poc_consensus, public API only) reproduces the 891 shape plus the no-body guard. Node test `unlocked_node_reproposes_valid_value_and_finalizes` runs the full shape on a real node (round ends with a polka, so no tie-break freeze — the live shape). Results 2026-12-15: consensus lib 108 passed (sims filtered) + sims 20/20 serial, poc_consensus 11/11, node bin 124/124 serial. Inversion (new tests transplanted onto pre-fix 683c036 in a worktree; the API-pin test excluded since the API does not exist pre-fix, and the node test's one `valid_value()` assertion dropped for the same reason): the 891 test fails on "unlocked node prevotes the valid value" (`take_prevote` returns `None`), the slot variant prevotes B instead of X, the timeout variant casts nil, the safety twin fails exactly at the unlock assertion ("a polka strictly above the lock round unlocks") with the vr == lr half passing, the poc test fails at the same round-1 prevote, and the node test fails on "round 2 must re-propose and prevote the valid value" — the live split reproduced behaviorally at every layer. The no-body guard passes pre-fix, as it should: it pins behaviour the fix must not break. New binary SHA256 `8bd0af62f34f1998f44aafd40507e4eaab133b6ccb4f3543880241907dade76a`.
- **Not decided / not done:** deployment was decided 2026-12-15 (rolling upgrade together with ADR-124, done; live proof at height 1557 — the upgraded bootstrap prevoted the trio's block, polka 8545 ≥ quorum 7857, finalized with no coordinated restart); proposal-carried validRound deliberately NOT adopted (the valid value is derived from local tallies only; a proposer-claimed round would need its own safety argument and buys nothing while every honest node tallies the same votes); the absent validator's silence during rounds 116–234 was external to the protocol (its precommit never arrived) — noted for the audit round-2 brief, since with the valid value the split would have healed in the next round even with that validator silent, but the silence itself is unexplained.

## ADR-126 — Cross-machine reproducible builds: pinned toolchain + canonical path remapping (implementer decision, 2026-12-15)

- **Status:** accepted (2026-12-15, after the audit agent's upgrade stopped on a binary-SHA mismatch). Build tooling only; no consensus, wire, or state change. The live Part K binary (SHA `8bd0af62…`, built without remaps on the dev VM) is unchanged; binaries built with the remaps have a different SHA by construction and become the canonical artifact from the next deployment.
- **Problem (live, 2026-12-15):** the audit agent rebuilt `f41d082` from the public repo and got SHA `776a2814…` instead of the brief's `8bd0af62…`. Its rustc is 1.100.1; the dev VM's is 1.100.0. `rust-version = "1.100.0"` in Cargo.toml is a minimum, not a pin, and rustc embeds checkout/CARGO_HOME paths in panic locations, so a different toolchain patch version or checkout path changes the bytes. The operator brief overclaimed ("two independent machines produced the same SHA" — both builds were on the same VM). The Phase 11 reproducible-build script already documented this gap honestly ("building from a different checkout path is NOT claimed reproducible"); the brief did not.
- **Fix:** `rust-toolchain.toml` pins channel 1.100.0 (rustup selects/installs exactly it in any checkout). `scripts/reproducible-build.sh` now builds the release binary twice from two different `git archive` checkout paths with canonical `--remap-path-prefix` for checkout, target, CARGO_HOME, and RUSTUP_HOME, `CARGO_INCREMENTAL=0`, `cargo --locked`; byte-identical across paths on one machine plus the pinned toolchain is the cross-machine claim. JOIN.md now states the verification rule plainly: a plain `cargo build` binary is verified by source identity (commit + blob hashes), and binary-SHA equality is claimed only for builds through the script.
- **Safety argument:** none needed for consensus (tooling only). For supply-chain assurance the gate moves from an invalid one (binary SHA across toolchains — false alarms on honest builds, and no protection against a tampered toolchain) to a valid one: source identity at a named commit, blob-verified against the public repo, plus scripted byte-reproducibility for anyone who wants the stronger check.
- **Verification:** `scripts/reproducible-build.sh` at the ADR-126 commit builds release twice from `/tmp/sicash-repro/checkout-1` and `checkout-2`; result recorded in the run manifest (see commit message / testnet log). The audit agent was asked to re-run the script on its machine (rustc 1.100.1 → rustup selects 1.100.0 from the pin) as an audit round-2 item.
- **Not decided / not done:** rebuilding the live nodes onto a remapped binary (next deployment picks it up; mixed SHAs across operator nodes are fine — source identity is the gate); CI attestation of the canonical hash (no CI yet).

## ADR-127 — Valid-value observation symmetry: past-round prevote evidence is retained (implementer decision, 2026-12-15)

- **Status:** accepted (2026-12-15, after the live Part K stall at height 1864). Code + regression tests done locally; **not deployed** — deployment is Boss's call. Consensus-internal (no wire format, no state-transition change), so mixed deployment cannot fork finality: an old binary behaves exactly as today, and a new binary only ever prevotes differently on evidence the old one discarded.
- **Problem (live, Part K height 1864, 2026-12-15 22:36 +07):** the first stall on the ADR-124+125 binary. Quorum 8881 of 13320 bonded (2f1a 4020, bootstrap 3520, VM-side trio 5780). At round 69 the VM log shows the bootstrap itself prevoting block `220d..c2b0` (tally 9565/8881); at round 73 the VM saw a unanimous prevote polka (13320) for `220d..c2b0`, but the precommit quorum failed — the bootstrap's and 2f1a's local tallies never showed that polka, so their precommits were burned on nil by timeout. The trio precommitted `220d..c2b0` and locked (5780). From round 74 to 268 the tally froze at {`220d..c2b0`: 5780, nil: 3520} with 2f1a silent: neither side reaches 8881, and no finalization for 658 s until the watchdog restarted the trio (evidence preserved in `docs/vote-split-investigation-part-f/evidence/*-2026-12-15-1544-*`). The bootstrap log holds 105 `WrongRound` rejections in the excerpt alone: it ran ahead in rounds and rejected the trio's prevotes for rounds it had already left, so its per-round tally never reached quorum for `220d..c2b0` in any round, `valid_value` was never recorded, and ADR-125's prevote-the-polka'd-block rule never fired. This is the ADR-125 failure signature the watchdog body names (split tally persisting past 600 s), with a different mechanism than height 891: not polka evaporation after observation, but polka *non-observation* — the evidence was discarded at admission.
- **Root cause — observation asymmetry.** ADR-125 derives the valid value from the node's local tally, but admission was round-synchronous: `on_vote_inner` rejected every vote with `round != current` that was not a bufferable future vote, and `on_proposal` rejected `round < current` before validation. The tally infrastructure was already round-indexed (`prevotes: BTreeMap<round, …>`, retained all height; `has_polka_between` already scans past rounds) — only admission was missing. A node running ahead therefore could not observe polkas slower nodes formed, and even had it learned the hash, the block body died at the same `WrongRound` gate, so the ADR-125 no-body guard would have blocked the prevote anyway. A second door lost the same evidence: buffered prevotes (ADR-111) for rounds the engine jumped past were dropped in `replay_buffered_votes`. Tendermint's validValue has no such asymmetry: `validRound` is routinely below the current round, because votes are tallied per round and a polka for an earlier round is still a polka.
- **Fix:**
  - `MAX_PAST_ROUND_EVIDENCE = 64`: prevotes for rounds in `[current − 64, current)` of the current height are admitted into that round's retained tally (`insert_past_round_prevote`) and refresh the valid value with the polka's true round. Dedup and double-sign handling match the live path exactly (conflict → evidence + height-wide equivocation exclusion, ADR-013). The window mirrors `MAX_ROUND_JUMP`: the engine already tolerates 64 rounds of forward divergence by buffering, so 64 rounds of backward retention is the symmetric bound; it caps late admission at 65 rounds × validators votes per height, and honest divergence beyond it is partition/sync territory (height 1864 diverged by a handful of rounds). Past-round PRECOMMITS are never admitted — finality still requires a current-round precommit quorum, and a past-round vote never counts toward the current round's tally, precommit choice, or finalization.
  - `replay_buffered_votes` routes buffered prevotes the engine jumped past (within the window) through the same evidence insertion instead of dropping them; buffered precommits for left-behind rounds are still dropped. This supersedes the ADR-111 drop pinned by `third_of_buffered_power_jumps_to_future_round`, whose assertion now pins retention instead.
  - `on_proposal` gains a cache-only path for past-round proposals within the window: full live-admission validation (designated proposer for the proposal's own round in PoS mode, evidence, block incl. PoW and the C9 future bound), then `cache_proposal` + `maybe_finalize_pending`, outcome still `Rejected(WrongRound)` — the ADR-123 `DuplicateProposal` precedent (body retained, proposal does not compete, no slot/round/tie-break effect). Only bodies a current-round proposal would have needed ever enter the cache, so the no-body guard keeps its meaning: a hash learned from past-round evidence is prevoted only once its body was validated locally.
  - Untouched: wire format, precommit rule and lock overwrite, unlock rule (polka round strictly above lock round), tallying and equivocation exclusion, tie-break, ADR-124 jump/resume, one-vote-per-round flags (past-round admission never marks the current round voted).
- **Safety argument:** the valid value still only steers prevotes and re-proposals; finality still requires a current-round precommit quorum under the unchanged precommit rule. A past-round polka is a real >2/3 prevote quorum for that hash at that round, verified with the same signature, membership, and equivocation-exclusion rules as a live polka — the ADR-125 quorum-intersection induction carries over unchanged, because it quantifies over polka rounds, not observation times: if X finalized at round r, the first round vr > r at which a Y ≠ X polka *forms* still requires an honest X-locked node to have prevoted Y, which requires a Y polka in (r, vr) in that node's tally — whenever it was observed, the polka's round is what the unlock rule compares. The max-round keeping in `refresh_valid_value` plus the strict-> unlock rule mean an older polka can never displace a newer valid value or release a newer lock. Equivocation parity cuts both ways safely: a conflicting past-round prevote excludes the voter height-wide exactly as a live conflict does, and a recorded polka is not retracted if a voter is later detected equivocating (ADR-125's basis: the raw votes existed; finality still needs a current excluded-tally precommit quorum). Admission cost is bounded by the window and by per-(round, voter) dedup; every admitted vote passed signature + membership verification first, so a Byzantine voter cannot manufacture evidence, only replay its own signed votes into tallies that dedup them.
- **Verification:** five new engine tests at the incident stakes (3520/4020/2050/1905/1825, quorum 8881): the 1864 regression (ahead node at round 8 receives the round-5 proposal + prevotes late, records `valid_value=(X,5)`, prevotes X, finalizes without restart), the safety twin (lock at round 5; a late round-4 polka for X never unlocks and never replaces the valid value; a late round-7 polka unlocks), the no-body guard on the past-round path (valid value set from evidence, not prevoted until the late proposal caches the body), window pins at round 100 (round-35 prevote/proposal rejected with no trace, round-36 admitted, past-round precommit rejected, duplicate/conflict handling on a retained round incl. equivocation exclusion and no-retraction), and the buffered-replay path (a round-3 prevote jumped past by a round-10 proposal is retained and completes the round-3 polka). `regression_adr127_past_round_polka_evidence_recovers_ahead_node` (poc_consensus, public API, PoS) reproduces the 1864 shape plus the window bound. Results 2026-12-15/16: consensus lib 113 passed (sims filtered) + sims 20/20 serial, poc_consensus 12/12, node bin 124/124 serial. Inversion: the five new engine tests run against pre-fix `faeed6b` all fail behaviorally — past-round prevotes rejected `WrongRound expected=8 got=4/5`, the jumped-past buffered prevote's tally empty (`[(None, 0)]`), valid value never recorded — the live 1864 mechanism at every layer; with the fix all five pass. Canonical binary (ADR-126 script, byte-identical across checkout paths): SHA256 `75291812090fc53971aa6c97c981207d043890406e8caa15269402272088125d`.
- **Not decided / not done:** deployment (Boss's call; the natural route is a rolling upgrade like ADR-124+125, and mixed deployment is safe per above); past-round precommit admission deliberately NOT adopted (a past-round precommit quorum would be finality evidence, but finalizing from it changes the finalization paths and buys nothing the valid-value prevote does not already recover in one more round — revisit only if a live stall ever shows a precommit quorum stranded in a past round); body-fetch-by-hash for a valid value whose proposal never arrives at all (still open from ADR-123; the cache-only path covers proposals that arrive late, not proposals that never arrive); the 2f1a silence during rounds 74–268 was external to the protocol, as at height 891 — with ADR-127 the split heals without it (trio + bootstrap = 9300 ≥ 8881 once the bootstrap prevotes the valid value), but the silence itself remains unexplained and stays in the audit round-2 brief.

## ADR-128 — Peer-connect catch-up gossip: a reconnected peer realigns immediately (implementer decision, 2026-12-16)

- **Status:** accepted (2026-12-16, after the live Part K round-drift livelock at height 2421). Code + regression tests done locally; **not deployed** — deployment is Boss's call. No wire-format change (existing `Proposal`/`Vote` messages re-sent point-to-point), so mixed deployment cannot fork or wedge: an old binary receives only message types it already handles, through the same inbound paths, and a new binary's bundle to an old peer is ordinary gossip it would have received live had it been connected.
- **Problem (live, Part K height 2421, 2026-12-16 ~01:06 +07):** a cell replacement killed the VM-side trio; the watchdog restarted them on the ADR-127 binary. The trio resumed at rounds ~17–98 (ADR-124 resume) while the bootstrap and 2f1a sat at rounds ~151–240 — a ~140-round gap, beyond ADR-127's 64-round past-evidence window and the 64-round vote-buffer cap. The VM log shows the trio rejecting the bootstrap's round-152/153 prevotes (`WrongRound expected=17 got=152`) and **zero proposal lines** for the height: no proposal existed anywhere to jump on. The bootstrap prevoted block `0eeb..202b` every round (`locked=false`, tally {`0eeb..202b`: 4590, nil: 5210}) from its retained tie-break winner — the only copy of that body — but a fallback-held block carries no re-proposal duty (ADR-125's duty covers the lock and the valid value), 2f1a had stopped proposing it, and gossip is fire-and-forget: the round-5-era proposal that created the body was broadcast long before the trio reconnected. Realignment took minutes of round-by-round drift convergence; 2421/2422 finalized with no fork (evidence `docs/vote-split-investigation-part-f/evidence/*-2026-12-16-0109-height2421-drift-livelock.log`). ADR-124's jump and ADR-127's evidence retention both depend on messages arriving; a peer that connects later never receives the current height's proposals or votes.
- **Root cause — gossip has no memory for late joiners.** `TcpNetwork::broadcast` delivers to peers connected at broadcast time; `handle_inbound` forwards accepted messages to currently connected peers; nothing re-sends current-height state on connection establishment. The node already had a connect-time point-to-point exchange for peer addresses (`Peers` on Hello), but no consensus-state equivalent. Every realignment mechanism (ADR-124 validated-proposal jump, ADR-127 past-round evidence, ADR-111 vote buffering) is gated on receiving a proposal or votes, and all three gates are round-windowed (≤64 for votes/evidence) except the validated-proposal jump — which needs a proposal that, in the 2421 shape, nobody was live-proposing.
- **Fix:**
  - On connection establishment the node sends the new peer a bounded catch-up bundle for the **current height only**, built by `RealNode::catch_up_messages` from `Engine::catch_up_proposals` + `Engine::catch_up_votes`, sent point-to-point (`TcpNetwork::send`) from `send_catch_up_to_new_peers` on the main loop. Connection detection is a per-tick diff of `connected_peers()` against a `catchup_sent` set: `connected_peers` only ever contains peers whose mutual-TLS + signed-Hello handshake completed and was bound to the connection (ADR-049 / audit N2) in both dial directions, so the bundle is never sent pre-authentication; a disconnect removes the peer from the set, so a reconnect earns a fresh bundle, and a stable connection gets exactly one. A send failure disconnects the peer inside `TcpNetwork::send`, so retry happens on reconnect, never in a loop.
  - Bundle contents, in send order (one TCP connection preserves it, so the receiver realigns its round before votes arrive): (1) held proposals as originally received — the current round's slot proposal plus the locally validated proposals behind the lock, the valid value, and the prevote fallback, deduplicated by block hash (`Engine::catch_up_proposals`, resolving through the ADR-123 slot→cache→fallback chain; a hash whose body was never validated locally is omitted — a node cannot hand a peer a body it does not hold). The fallback body is included deliberately: it is a prevote source exactly like the valid value, and at height 2421 it was the only surviving copy. (2) For each held body proposed in an earlier round, a re-proposal at the sender's current round, built exactly like a live re-proposal (sender as proposer, current actionable evidence — the construction factored into `actionable_evidence`, shared with `propose_block`) but **not** fed to the sender's own engine (the slot may already hold a proposal; the bundle is for the receiver). Without the re-rounded form, a peer more than 64 rounds behind could neither jump (the original's round is behind it) nor cache (outside its ADR-127 window) — the 2421 dead end. In PoS mode the re-rounded form passes the designated-proposer check only when the sender is designated for its current round; the original form (whose own round's designated check passes) covers the cache path, and the designated proposer's live re-proposal duty converges the rest. (3) The sender's own current-round prevote and precommit, byte-identical to their original broadcasts (`Engine::catch_up_votes` via `held_vote`).
  - **Own-messages only:** peers' votes are never re-sent. Re-sending third-party votes would be gossip amplification (every node re-broadcasting every vote to every reconnecting peer, quadratic in peer count and a replay surface for equivocation evidence the receiver must re-process); it is also unnecessary — a reconnecting peer connects to several peers and reconstructs the same tallies from the own-votes in each bundle, exactly as live gossip delivers them. Block bodies are the exception that proves the rule: a body is not a vote, it carries no tally power, and the receiver's no-body guard (ADR-125) makes bodies the one thing a drifted peer cannot reconstruct from votes alone.
  - Bounds: at most 4 held proposals (slot/lock/valid-value/fallback, deduplicated), at most 3 re-rounded variants (the slot's round is the current round), at most 2 votes — **≤9 messages, current height only** (all bundle sources are per-height state cleared on height advance). Catch-up fires only on connection establishment; reconnect storms are already bounded by the peer cap (N3 `MAX_PEERS=128`), handshake cost, and the 5 s redial throttle, and each reconnect's cost is the same ≤9 messages. No new message type: unknown-tag handling (decode error → connection drop) is therefore never exercised by mixed deployment.
  - Receiver side is **unchanged**: bundle messages enter `handle_inbound` and face gossip dedup, `on_proposal` (jump/cache/slot paths), and `on_vote` (window/buffer/equivocation rules) exactly as live gossip. The receiver forwards accepted bundle messages onward through ordinary gossip, so one reconnected peer's bundle also heals its other drifted peers.
- **Safety argument:** catch-up changes only message delivery timing, never acceptance rules. Every bundle message is validated identically to its live counterpart: a re-rounded proposal jumps the receiver only after full validation (evidence + block incl. PoW, or the designated-proposer rule in PoS) under ADR-124's unchanged ceiling; an original proposal enters the ADR-123 cache only through the same validation; votes tally under the same window, buffering, dedup, and equivocation-exclusion rules, so a bundle carrying conflicting votes produces double-sign evidence and exclusion, not a laundering path. Re-sending an own signed vote is byte-identical to its original broadcast — the same (voter, height, round, type, hash) the R1 persisted-vote guard already re-broadcasts after a crash — so catch-up cannot create a double-sign the original broadcast did not already risk. No new finality path: finality still requires a current-round precommit quorum under the unchanged precommit rule, and a catch-up proposal for a future round is exactly the live re-proposal ADR-124 already trusts after validation. The one new surface is a Byzantine sender spending ≤9 messages per connection on garbage the receiver rejects at the same gates as live garbage; per-peer rejection logging and strike accounting apply unchanged.
- **Verification:** engine tests (poc_consensus, public API, PoS at the 1864 stakes): the 2421 regression (sender locked on X at round ≥240, receiver resumed at round 98; the round-5 original is rejected outside the receiver's window — the pre-ADR-128 dead end — the re-rounded variant jumps it to the sender's round, the sender's catch-up prevote tallies, and the height finalizes), the safety twins (a re-rounded variant from a non-designated proposer is rejected with no jump, no slot, no prevote; conflicting catch-up votes surface as double-sign evidence with the equivocator's power excluded), and the bound test (fresh engine bundles nothing; slot-only bundle is exactly one proposal; after height advance the bundle is empty — no past-height leak). Node tests (real `RealNode`s, direct delivery): `catch_up_bundle_realigns_restarted_peer` rebuilds the live shape end-to-end — round-5 split freezes X as node 0's retained tie-break winner, partition drift to rounds 240/98/240, bundle contents asserted (original + re-rounded + own prevote, proposals before votes, ≤9 messages), delivery jumps node 1 to round 240 and the height finalizes on X within a few ticks; `catch_up_tampered_bundle_never_jumps_peer` corrupts every bundle body's state root and asserts no jump, no slot, no prevote for X. Results 2026-12-16: consensus lib 113 passed (sims filtered) + sims 20/20 serial, poc_consensus 16/16, networking 33/33, node bin 126/126 serial. Inversion: both test files transplanted onto pre-fix `e245b0d` with empty-bundle stubs (the old behaviour: a connection carries no bundle) — the node regression fails on the empty bundle and the poc regression + bound tests fail on the missing held proposals, while the safety twins pass (receiver validation is unchanged by design); with the fix all pass. Canonical binary (ADR-126 script, byte-identical across checkout paths): SHA256 `fbfaef485e94dcd4e6950e37329e363993703f5313065e1824bc228c21f18c4b`.
- **Not decided / not done:** deployment (Boss's call; rolling upgrade like ADR-124+125/127, mixed deployment safe per above); catch-up on height advance for already-connected peers (unnecessary — connected peers receive live gossip; a peer that was connected but silently partitioned at the TCP level is a disconnect/reconnect, which re-triggers the bundle); requesting catch-up explicitly (a pull message) — push-on-connect covers restart/reconnect, the only shapes observed live; body-fetch-by-hash remains open from ADR-123 for a valid value whose proposal never arrives at any connected peer (catch-up covers bodies some connected peer holds, which is every body that ever reached the network).
