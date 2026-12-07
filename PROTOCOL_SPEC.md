# PROTOCOL_SPEC.md

**Spec version:** `0.9.0-phase9` (2026-11-27)
**Status:** Phase 9. This document describes what the code in
`crates/` actually implements. Anything marked "planned" or "open"
is NOT implemented; see [OPEN_QUESTIONS.md](OPEN_QUESTIONS.md).

Conformance rule: if code and spec disagree, the code is wrong unless
the disagreement is recorded in [DECISIONS.md](DECISIONS.md) as an
adjustment made during testing.

## §1. Chains, versions, and identifiers

- **Chain id** is a `u64`. It is part of every block header and
  prevents cross-chain replay between networks running the same
  software.
- **Local development chain id:** `0x5349434153480001`
  (`DEV_CHAIN_ID` in `sicash-core`). Its first six bytes spell ASCII
  `SICASH`; the last two bytes are `0x00 0x01` (version 1).
- **Public testnet chain id (Phase 9):**
  `0x5349434153480002` (`PUBLIC_TESTNET_CHAIN_ID` in
  `sicash-core`), decimal 6001401926297059330. Same `SICASH`
  prefix, suffix `0x02`. Signatures are chain-bound (§2.2.1),
  so a transaction signed for one chain never verifies on the
  other. Testnet tokens on this chain are worthless by design
  (§15).
- **No mainnet chain id is defined in Phase 0.** There is no mainnet.
  The mainnet chain id and genesis are blocker B1 and will be defined
  when the bootstrap rules are approved.
- **Protocol version** is the spec version above. Clients
  distinguish protocol versions by the spec version recorded in the
  genesis (B3, open).

## §2. Canonical encoding

All consensus-critical values have exactly one canonical byte
encoding. Implementations: `sicash-core::encoding`.

### §2.1 Primitive rules

| Type | Encoding |
| --- | --- |
| `u8` | 1 byte, raw |
| `u32` | 4 bytes, big-endian |
| `u64` | 8 bytes, big-endian |
| `u128` | 16 bytes, big-endian |
| `bytes` (variable) | `u32` length (big-endian), then raw bytes |
| `bytes[N]` (fixed) | N bytes, raw, no prefix |

Rules:

- No floats anywhere in canonical encodings.
- No `HashMap` iteration anywhere in canonical encodings; ordered
  collections (`BTreeMap`) only.
- Decoders reject trailing bytes and lengths that exceed the
  remaining input or a stated bound.

### §2.2 Transaction

```
sender(32) || nonce(u64 BE) || memo_len(u32 BE) || memo
|| body_tag(u8) || body
```

- `sender`: 32-byte address.
- `nonce`: the sender's next expected nonce (see §5). Every
  transaction — transfer or VCR — consumes the sender's nonce,
  so no signed transaction can be replayed.
- `memo`: free-form bytes, at most 256 bytes (`MAX_MEMO_LEN`).
- `body_tag`: `0x00` = transfer, `0x01` = VCR operation
  (ADR-019), `0x02` = bridge operation (ADR-040, §14),
  `0x03` = bond (ADR-051, Phase 10 — see §5.8). New bodies
  are added as new tags, never by renumbering.

Transfer body (`0x00`):

```
recipient(32) || amount(u128 BE)
```

- `recipient`: 32-byte address.
- `amount`: smallest unit, must be > 0.

VCR body (`0x01`): `op_tag(u8) || fields` (see §10):

- `TaskCreate` (`0x00`): `spec` (task spec, §10.1).
- `ClaimSubmit` (`0x01`): `task_id(32) || evidence_len(u32 BE)
  || evidence` (at most 1024 bytes, `MAX_EVIDENCE_LEN`).
- `ClaimVerify` (`0x02`): `claim_id(32)`.
- `ClaimDispute` (`0x03`): `claim_id(32) || reason(u8)`
  (`0` = reverification, `1` = copied evidence).

Bridge body (`0x02`): `op_tag(u8) || fields` (see §14):

- `Lock` (`0x00`): `src_chain_id(u64 BE) ||
  dest_chain_id(u64 BE) || recipient(32) || amount(u128 BE)`.
- `Mint` (`0x01`): `message` (§14.1) || `source_header` (156
  bytes, §2.3) || `inclusion` (Merkle proof, §14.2) ||
  `source_tx` (signed transaction).
- `Burn` (`0x02`): `src_chain_id(u64 BE) ||
  dest_chain_id(u64 BE) || recipient(32) || amount(u128 BE)`.
- `Release` (`0x03`): same fields as `Mint`, for a burn
  message.

Transaction hash = SHA-256 of the canonical encoding.

### §2.2.1 Signed transaction

What appears in blocks is a signed transaction (ADR-008):

```
tx.encode() || signature(64) || public_key(32)
```

- `signature`: Ed25519 signature over the signing payload below.
- `public_key`: the signer's 32-byte Ed25519 public key. It must
  derive to the transaction's sender address (§1.1 / ADR-006);
  a signed transaction whose key derives to a different address is
  invalid.

Signing payload (what is actually signed):

```
b"sicash-tx-v1" || chain_id(u64 BE) || tx.encode()
```

The domain separator keeps transaction signatures distinct from
any other signed bytes; the chain id binds the signature to one
chain, so a signature cannot be replayed on another chain running
the same software.

Signed-transaction hash = SHA-256 of the canonical signed encoding
(transaction, signature, and public key). This is the Merkle leaf
for the transaction root (§4), so the root commits to the
signatures as well as the transaction bodies.

### §2.3 Block header

Fixed field order, 156 bytes total (Phase 10, ADR-056 —
`protocol_version` is the FIRST field, so a node can tell
whether it speaks the same protocol before parsing anything
else; a block with any other version is rejected next to the
chain-id check):

```
protocol_version(u32 BE) || chain_id(u64 BE) || height(u64 BE)
|| prev_hash(32) || tx_root(32) || state_root(32)
|| timestamp(u64 BE) || proposer(32)
```

`PROTOCOL_VERSION = 1`. The version rule is exact equality;
a future version 2 must decide its own compatibility rule
(there is no in-place upgrade — see B3).

Block hash = SHA-256 of the canonical header encoding.

`timestamp` is Unix seconds. Since Phase 2 it is gated, not
informational (ADR-010, decides OPEN_QUESTIONS.md Q-12):
- **Consensus rule:** a proposed block's timestamp must be
  strictly greater than the median-time-past (lower median) of
  the timestamps of the up to 11 most recent finalized blocks
  (fewer ancestors → median of however many exist; genesis
  exempt). Enforced in the engine's proposal validation, not in
  the state machine (the state machine holds no ancestor headers).
- **Local policy:** a validator refuses to prevote a proposal
  whose timestamp is more than 120s ahead of its own clock. This
  is proposal policy only — never a consensus validity rule: a
  far-future block can still finalize if 2/3 prevote it, and a
  node that receives the finalized block still validates it.
- The timestamp is **not** used for epoch advancement, unbonding,
  slashing windows, or proposer selection.

### §2.4 Block

```
header || tx_count(u32 BE) || tx_1 || tx_2 || ...
```

Each signed transaction is self-delimiting, so concatenated
transaction encodings are unambiguous.

### §2.5 State

```
count(u32 BE)
|| per account, in address order: address(32) || balance(u128 BE) || nonce(u64 BE)
|| validator_count(u32 BE)
|| per validator, in address order: address(32) || pubkey(32)
   || bonded_stake(u128 BE) || unbonding_stake(u128 BE)
   || unbonding_complete_epoch(u64 BE) || bonded_epoch(u64 BE)
|| current_epoch(u64 BE)
|| burn_mining(u128 BE) || burn_fee(u128 BE) || burn_bridge(u128 BE)
|| task_count(u32 BE)
|| per task, in task-id order: task record (§10.1)
|| claim_count(u32 BE)
|| per claim, in claim-id order: claim record (§10.1)
|| points_count(u32 BE)
|| per address, in address order: address(32) || points(u64 BE)
|| difficulty_target(32) || solutions_in_epoch(u64 BE)
|| epoch_points_count(u32 BE)
|| per (epoch, address), in (epoch, address) order:
   epoch(u64 BE) || address(32) || points(u64 BE)
|| bridge_locked_total(u128 BE) || bridge_locked_cumulative(u128 BE)
|| bridge_released_total(u128 BE) || bridge_minted_total(u128 BE)
|| bridge_locked_seen(u128 BE)
|| wrapped_count(u32 BE)
|| per address, in address order: address(32) || wrapped(u128 BE)
|| bridge_processed_count(u32 BE)
|| per message id, in id order: id(32)
|| bridge_lock_count(u32 BE)
|| per lock, in id order: lock record (§14.1)
|| bridge_burn_count(u32 BE)
|| per burn, in id order: burn record (§14.1)
|| slashed_total(u128 BE)
|| halving_interval_epochs(u64 BE)
|| initial_pool_per_epoch(u64 BE)
|| epoch_length_blocks(u64 BE)
|| transition_height(u64 BE; u64::MAX = None)
|| transition_stake_threshold(u64 BE)
|| transition_height_threshold(u64 BE)
|| issued_total(u128 BE)
```

`slashed_total` is the cumulative total ever destroyed by slashes (Phase 12, ADR-060): every `slash_validator` and `slash_unbonding` adds exactly the slashed amount here, via `checked_add` computed before the mutation (so the total only moves when the slash itself succeeds). It never decreases, is credited to no account and no burn ledger (a slash is not a burn), and starts at zero at genesis. A slash of zero is already rejected, so every increment is positive.

`halving_interval_epochs`, `initial_pool_per_epoch`, `epoch_length_blocks` are the Phase 12 genesis parameters (ADR-067/068/070/071): the reward pool halves once per this many epochs; the pool in the first era, before any halving; the blocks per epoch. Genesis parameters, fixed for the life of the chain, carried in the state so every node settles the same pool. Decided values: 730, 14,384, 1,440.

`transition_height` is the first PoS height (Phase 13, ADR-063/080): `None` while the chain is still in PoW mining mode, `Some(h)` once the hybrid transition has fired at height `h`. Encoded as `u64`, with `u64::MAX` meaning None. The latch is one-way, never cleared even if bonded stake later falls below S. NOT the H threshold — that is `transition_height_threshold` below.

`transition_stake_threshold` (S) and `transition_height_threshold` (H) are the hybrid transition trigger thresholds (Phase 13, ADR-063/080). Decided values: S = 100,000, H = 43,200 blocks (30 days).

`issued_total` is the cumulative total ever issued (Phase D, ADR-105): every unit of new native supply the state machine creates — the settled point rewards (`settle_epoch_rewards`) and the PoW block rewards (`credit_block_reward`) — adds exactly the credited amount here. It never decreases and starts at zero at genesis. It counts what was actually credited, never the scheduled pool: an epoch whose pool is never paid (no points, or a zero pool) issues nothing, and a zero block reward credits nothing and records nothing.

New fields are always APPENDED at the end, so the encoding only grows. This tail is a state-encoding / state-root change: every state root computed after it lands differs from the old layout's root for the same logical state, so existing chains cannot adopt it in place — it lands with the next genesis (fresh launch, new chain id), never by upgrade. Old-layout bytes are an exact prefix of the new layout.

Field positions (for tooling; there is no `State::decode` — state is rebuilt by replaying blocks, never by loading serialized state, ADR-086): `slashed_total` is the 16 bytes at `len-80..len-64` — 64 bytes follow it (three Phase 12 genesis parameters, 8 bytes each; three Phase 13 transition fields, 8 bytes each; `issued_total`, 16 bytes). `issued_total` is the trailing 16 bytes, `len-16..len`. Both are big-endian `u128`. Both are committed to by the state root: two states identical except for the slashed (or issued) amount have different roots (tested in `sicash-core`: `slashed_total_encode_roundtrip_and_state_root`, `issued_total_encode_roundtrip_and_state_root`).

Supply equation:

```
genesis_total + issued_total
  = SUM(all account balances)
  + SUM(all bonded stake)
  + SUM(all unbonding stake)
  + total burned (mining + fee + bridge ledgers)
  + bridge locked native (still native supply, just locked)
  + slashed_total
```

The equation closes as-is: `genesis_total + issued_total` is the supply the chain must account for, and `slashed_total` is one of the buckets it is accounted in. Wrapped bridge balances are a separate token and never enter this equation (ADR-040). The reference implementation is `reconcile` in `crates/sicash-node/tests/supply_reconcile.rs`; the operator-facing version is `scripts/supply-reconcile.sh`, which reads `slashed_total` and `issued_total` from the node's `node_status` RPC instead of taking them from the operator.

`unbonding_complete_epoch` is 0 when nothing is unbonding; it is
meaningful only while `unbonding_stake > 0`. A validator record
whose unbonding stake is nonzero with a zero maturity epoch is
malformed and is rejected by the decoder.

State root = SHA-256 of the canonical state encoding. Because
accounts and validators are ordered by address, the state root is
independent of insertion order (tested in `sicash-core`). The state
root commits to balances, nonces, the validator set, the epoch,
all three burn ledgers, the VCR task and claim registries, and the
points ledger (Phase 4) — and, since Phase 5, the difficulty
target, the per-epoch solution count, and the per-epoch point
buckets (§11) — and, since Phase 8, the bridge ledger: locked
native, minted wrapped, wrapped balances, processed message ids,
and the lock/burn records (§14) — and, since Phase 12, the
cumulative slashed total (ADR-060) and the emission parameters
and epoch length, and, since Phase 13, the transition state, and,
since Phase D, the cumulative issued total.

### §2.6 Addresses

An address is derived from an Ed25519 public key (ADR-006, decided
in Phase 1 — see OPEN_QUESTIONS.md Q-11):

```
address = SHA-256(b"sicash-address-v1" || public_key)
```

The full 32 bytes are kept. The domain separator keeps an address
distinct from a bare hash of the same key (for example the node id,
which is `SHA-256(public_key)`).

## §3. Hashing

- The only hash function in Phase 0 is **SHA-256**.
- Hex encoding is lowercase, no `0x` prefix.
- Hash inputs are always canonical encodings (never debug strings,
  never JSON).

## §4. Transaction root (Merkle tree, ADR-007)

The transaction root is the root of a binary Merkle tree over the
signed transaction hashes, in block order. Decided in Phase 1
(OPEN_QUESTIONS.md Q-13); this replaces the Phase 0 concatenated
hash, which was explicitly a placeholder.

Construction:

- **Leaf:** `SHA-256(0x00 || tx_hash)` where `tx_hash` is the hash
  of the full signed transaction encoding (§2.2.1). The `0x00`
  domain byte separates leaves from internal nodes, so a leaf can
  never be confused with an internal node (second-preimage
  protection).
- **Internal node:** `SHA-256(0x01 || left || right)`.
- **Odd leaf:** duplicated at every level where a level has odd
  length (Bitcoin-style), so each level is even until the root.
- **Empty block:** the root is SHA-256 of the empty input — the
  same value as the Phase 0 empty-block root, so empty blocks hash
  identically before and after this change.

Inclusion proofs are sibling lists: one entry per level, bottom-up,
each the sibling hash plus whether that sibling sits on the left
of the path node. Verification recomputes the root from the leaf
and the proof and compares it with the claimed root; it trusts no
value in the proof itself. Implemented in `sicash-core::merkle`
(`merkle_root`, `merkle_proof`, `verify_merkle_proof`), tested
including empty, single-transaction, and odd-count trees.

## §5. State machine

Implemented in `sicash-core::state`. Transitions are pure functions
of (state, input). On any failure the state is unchanged (no partial
application).

### §5.1 Transfer

Given a transaction `tx` whose body is `Transfer`, in order:

1. `tx` must be semantically valid: amount > 0, memo ≤ 256 bytes.
2. The sender account must exist (`UnknownSender` otherwise).
3. `tx.nonce` must equal the sender's nonce (`NonceMismatch`).
4. The sender balance must cover the transfer amount
   (`InsufficientBalance`).
5. Debit the sender, increment its nonce by 1; credit the
   recipient (created with nonce 0 if it does not exist).

Receipt: `{ tx_hash, state_root }` where `state_root` is the root
after the transition. VCR bodies are handled in §5.8, not here.

### §5.2 Burn

`apply_burn(burner, amount, category)`:

1. `amount` must be > 0.
2. The burner account must exist and hold at least `amount`.
3. Debit the burner; add `amount` to the named category's ledger
   (mining, fee, or bridge — §5.3).

The burn receipt hash is SHA-256 over
`b"sicash-burn-v1" || category_byte || burner(32) || amount(u128 BE)
 || ledger_total_after(u128 BE)`, where `category_byte` is 0 for
mining, 1 for fee, 2 for bridge. The category byte keeps receipts
for different categories distinct even for identical amounts.

**Burn alone never creates a mining reward.** This function only
moves value out of circulation. Reward rules are Phase 5.

### §5.3 Burn ledgers

Three ledgers, kept separate by construction (`BurnLedgers`):
mining, fee, bridge. Bridge burn is never mining burn. The fee
ledger exists now; the fee-burn mechanism itself is Phase 5. The
bridge ledger exists now; the bridge itself is Phase 8.

### §5.4 Staking: bond, unbond, complete-unbond

Validator records live in the state (`validators`, ordered by
address) and are committed to by the state root. A validator is
identified by an address and an Ed25519 public key; the address
must derive from the key (ADR-006). Only self-bonding exists in
Phase 1: the bonder is the validator. Delegation is out of scope.

- **`bond(address, pubkey, amount)`**: moves `amount` from the
  account's spendable balance into bonded stake. Requires the
  account to exist and hold the amount. A first bond creates the
  validator record (recording the current epoch as `bonded_epoch`);
  a later bond tops it up. Bonded stake counts as voting power.
- **`unbond(address, amount)`**: moves `amount` from bonded stake
  to the unbonding (locked) balance, maturing at
  `current_epoch + 2` (`UNBONDING_DELAY_EPOCHS`; the production
  period is a Phase 2 / B5 decision). Unbonding stake does NOT
  count as voting power. Only one pending unbond per validator at
  a time; a second unbond while one is pending is rejected.
- **`complete_unbond(address)`**: after the maturity epoch, moves
  the locked amount back to the spendable balance. Before maturity
  it is rejected. Funds never move back implicitly.

A validator's status is derived from its amounts, never stored:
bonded stake > 0 → `Bonded`; only unbonding stake → `Unbonding`;
neither → `Unbonded`. A `Bonded` validator with a pending unbond
still counts its remaining bonded stake as voting power.

Receipt hashes are SHA-256 over domain-separated preimages:
`b"sicash-bond-v1" || address || amount || bonded_after`,
`b"sicash-unbond-v1" || address || amount || complete_epoch`,
`b"sicash-unbond-complete-v1" || address || amount || epoch`.

**Bond as a transaction (Phase 10, ADR-051):** before Phase 10
there was no `Bond` transaction — `bond` was only a state
primitive (genesis + sim harness). The body is tag `0x03`:
`pubkey(32) || amount(u128 BE)`. The sender's address must
derive from the pubkey (ADR-006, enforced at validation with
`PubkeyAddressMismatch`); the amount must be > 0. The sender's
nonce is consumed, like every transaction, and the bond calls
the same `State::bond` primitive above — so bonding through a
transaction and bonding in genesis have identical effects.
The validator set is rebuilt from state after each finalized
block, so a bonded validator joins finalization at the next
height without any consensus change. The CLI is `sicash-node
bond --datadir <path> [--key-file <name>] --rpc <addr>
--amount <n>` (also `--rpc-socket`); the CLI signs locally
with the node key (the node key IS the validator identity —
there is no `--address` flag, and bonding for another key is
rejected).

### §5.5 Epochs

The state holds `current_epoch` (0 at genesis). Epochs advance
only through the explicit `advance_epoch` call, which requires the
new epoch to be exactly `current_epoch + 1`; epochs never advance
implicitly with blocks, so every epoch change is attributable to a
call. `snapshot_epoch(start_height)` returns the epoch record
(epoch, start height, total bonded stake, validator count) for the
current epoch. Epoch records have a canonical encoding and hash
(`sicash-core::stake::EpochRecord`).

Phase 5: the epoch boundary is also the difficulty retarget
(§11.1). `advance_epoch` adjusts the difficulty target from the
observed hash-puzzle solution count of the epoch just ended and
resets the counter.

### §5.6 Block validation before application

`apply_block(block, context)` validates a whole block and applies
it atomically (ADR-008). Checks, in order:

1. Header chain id matches the context.
2. Header height follows the previous block — or, for the genesis
   block (`prev_height: None`), is 0 with a zero prev-hash.
3. Header prev-hash matches the previous block hash.
4. Header transaction root matches the recomputed Merkle root (§4).
5. Every signed transaction verifies (signature, nonce, balance)
   and applies — on a **scratch copy** of the state.
6. The scratch state root matches the header's state root.

Only then is the scratch state committed. On ANY failure the state
is left exactly as it was: an invalid block never partially
applies, even if its first transactions were valid. (Cloning the
state per block is the Phase 1 approach; a production
implementation would use a journal/rollback instead, but the
correctness property — atomicity — is what matters here and is
tested.)

### §5.7 What is NOT in the Phase 1 state machine

- Issuance / minting of any kind. There is no mint function in the
  code. New balances can only appear in an explicitly constructed
  genesis (see §6).
- Fees (Phase 5).
- Slashing (Phase 2).
- Delegation / staking for others (out of scope; Phase 2+).
- Point-to-token conversion (Phase 4 records points only; see
  §10.4 — no conversion exists yet).

### §5.8 VCR operations (Phase 4)

`apply_vcr_op` handles the four VCR operations (ADR-019/ADR-021/
ADR-022). The sender's nonce is consumed on success, like every
transaction; on any failure the state is unchanged.

- **`TaskCreate(spec)`**: the spec must validate (§10.1). The
  task id is `SHA-256(b"sicash-task-v1" || creator(32) ||
  creator_nonce(u64 BE) || spec_hash(32))`, where `spec_hash` is
  SHA-256 of the canonical spec encoding. A duplicate id is
  rejected (unreachable through valid transactions, since the
  nonce is consumed — kept as defense in depth). Any account may
  create a task. The record starts `Open` at the current epoch.
  Phase 5: a `HashPuzzle` spec whose target is looser than the
  current difficulty target is rejected (`PuzzleTargetTooEasy`,
  §11.2) — a puzzle below the difficulty floor cannot earn points
  at zero cost.
- **`ClaimSubmit(task_id, evidence)`**: the task must exist
  (`UnknownTask`) and be `Open` (`TaskClosed` otherwise).
  Evidence must be non-empty and at most 1024 bytes. The claim
  id is `SHA-256(b"sicash-claim-v1" || task_id(32) ||
  claimant(32) || evidence_hash(32))`; a duplicate id is
  rejected (`ClaimAlreadyExists`) — resubmitting the same claim
  is a deterministic duplicate even with a fresh nonce. The
  claim is stored `Submitted` with its evidence, so any node can
  re-run the adapter later.
- **`ClaimVerify(claim_id)`**: the claim must exist
  (`UnknownClaim`) and be `Submitted` (`ClaimNotSubmitted`
  otherwise). The verifier must not be the claimant
  (`SelfVerification`). The adapter (§10.2) runs on the stored
  evidence. On success the claim becomes `Verified` (recording
  `verified_by` and `verified_epoch`), the claimant is awarded 1 point (§10.4), the task closes, and every other `Submitted` claim for the task is
  rejected with reason `TaskClosed` (one task = one point). The
  point is added to the claimant's bucket for the current epoch
  (§11.4), and — only for `HashPuzzle` claims — the epoch's
  solution count increments (§11.1). On adapter failure the claim becomes `Rejected`
  with reason `VerifyFailed` (or `UnsupportedKind` for relay tasks) and the
  task stays open.
- **`ClaimDispute(claim_id, reason)`**: the claim must exist and
  be `Verified` (`ClaimNotVerified` otherwise). The disputer
  must not be the claimant (`SelfDispute`). The dispute must be
  within the dispute window (§11.3): `current_epoch <=
  verified_epoch + 2`, otherwise `DisputeWindowClosed`. The dispute count
  increments. `Reverification` re-runs the adapter: if it now
  fails, the claim is rejected and the point revoked — from the
  totals ledger AND from the epoch bucket it was counted in, and
  from the solution count if it was a hash puzzle verified in the
  current epoch; if it still passes, the dispute is rejected
  and the claim stays verified. `CopiedEvidence` is recorded (count) but
  never adjudicated — the protocol cannot tell copied output from
  computed output (ADR-022).

### §5.9 Bridge operations (Phase 8)

`apply_bridge_op` handles the four bridge operations
(ADR-040/ADR-041, §14). The sender's nonce is consumed on
success, like every transaction; on any failure the state is
unchanged. The receipt hash of a lock/burn IS the message id
(derived from the lock-time fields), so the relayer reads the
message id straight off the receipt.

- **`Lock(src_chain_id, dest_chain_id, recipient, amount)`**:
  the sender's native balance must cover `amount`. The native
  moves into the locked pool (`locked_total` and
  `locked_cumulative` both grow) and a lock record is stored.
  The sender states `src_chain_id` (this chain): the mint
  path verifies the source block header against it.
- **`Mint(message, source_header, inclusion, source_tx)`**:
  credits wrapped to `message.recipient`. The certificate is
  verified in-state (§14.2): the source transaction is signed
  under the source chain, its fields match the message, its
  hash matches `src_tx_hash`, the header's chain id and height
  match the message, and the Merkle proof places the
  transaction in the header's transaction root. The message id
  must be unprocessed (replay rejected). After this message's
  amount joins `locked_seen`, `minted_total` must not exceed
  it. Finality of the source block is verified by the
  orchestrator before submission, not here (§14.3, Q-20).
- **`Burn(src_chain_id, dest_chain_id, recipient, amount)`**:
  the sender's wrapped balance must cover `amount`. The
  wrapped is destroyed (`minted_total` shrinks with it) and a
  burn record is stored. Burning wrapped never touches the
  native burn ledgers: bridge burn is never mining burn.
- **`Release(message, source_header, inclusion, source_tx)`**:
  the mirror of `Mint` for a burn message. Credits native to
  `message.recipient` from the locked pool (`locked_total`
  shrinks, `released_total` grows) and requires
  `released_total + amount <= locked_cumulative`.
- Every successful bridge op ends with the supply invariant
  check (§14.4): the invariant is enforced in the transition,
  not just in tests.

## §6. Genesis

- Genesis shape: `{ chain_id, initial_balances }` where
  `initial_balances` is an ordered map of address → amount.
  Accounts start with nonce 0.
- **Empty genesis is the default** (`Genesis::empty`): no accounts,
  no allocation.
- **There is no founder allocation anywhere in this code.** Any
  funded genesis used in tests is constructed explicitly by the test.
  No genesis values are hardcoded into the protocol.
- Real genesis rules (who, if anyone, holds what at block 0) are
  blocker B1. The PoW-bootstrap direction (master plan §1.1) says:
  bootstrap with a PoW phase ported from Bitcoin's MIT-licensed
  code, then transition to PoS-BFT; no founder allocation is created
  by that mechanism. B1 is DECIDED at the mechanism + parameter
  level (RandomX, 60 s blocks, hybrid trigger, auto-activation —
  ADR-061–064, ADR-080; see §16): the rules are fixed, the
  implementation is landing in Phase 12. The genesis file records
  the decided parameters as `param` lines (§16.8); the chain id
  is always a genesis input, never hardcoded.
- **Public testnet genesis (Phase 9, §15):** chain id
  `0x5349434153480002`, a temporary initial validator set
  (clearly labelled temporary in the file), funded validator
  accounts, and a funded faucet account (an ordinary account,
  no privilege). Generated by
  `scripts/make-public-genesis.sh` from the real bootstrap
  validators' public keys; validated by a temporary
  `sicash-node init`. B1/B2 do not gate a testnet: the set is
  temporary and testnet tokens are worthless.
- **Fork genesis (Phase D, ADR-096):** a fork genesis carries
  the full exported state of the source chain at an agreed
  finalized height, as a `snapshot <hex>` line holding the
  canonical state encoding (`State::encode`, §2.5 as
  implemented — balances, nonces, validators, epoch, burns,
  tasks, claims, points, difficulty, epoch point buckets,
  bridge ledger, slashed total, emission parameters, epoch
  length, transition state, cumulative issuance). When a
  `snapshot` line is present, `fund`/`validator` lines MUST be
  absent (the snapshot already holds every balance and bond)
  and the node restores the decoded state instead of funding
  + bonding. The chain id is NOT part of the state encoding,
  so the restored state has the same state root under the
  fork's new chain id — a fork genesis is verified by
  rebuilding it and comparing its state root to the agreed
  root (`sicash-node verify-fork-genesis`). The four
  state-carried parameters (epoch length, halving interval,
  initial pool, transition thresholds S/H) are cross-checked
  against the file's `param` lines; a mismatch is an error.
  The fork chain restarts height numbering at 0 with the
  exported state as its genesis state. The snapshot format
  (`sicash-fork-snapshot/1`: source chain id, source height,
  source genesis params, state root, state bytes) is defined
  by the `export-state` command; a snapshot is only
  consumable by a node binary whose `State::encode` matches
  the writer's, so the fork announcement names the binary
  hash alongside the snapshot hash.

## §7. Consensus rules (implemented, Phase 2)

The engine is `sicash-consensus::Engine` (Tendermint-style round
machine: proposal → prevote → precommit → finality). It holds no
keys and reads no wall clock — all time inputs (`now`, block
timestamps) are explicit parameters, so the engine is
deterministic given its inputs. Validator records come from the
state; the engine admits only records whose status is `Bonded`.

- **Voting power** = bonded SICASH stake only. Never agent count,
  node count, API calls, model tokens, or unverified hardware
  claims. Only `Bonded` records are admitted to the validator
  set; unbonding stake is not voting power.
- **Validator set transitions:** the engine snapshots the set from
  the state at the start of each height. Bonds, unbonds, and
  slashes take effect at the next height boundary, never
  mid-height. A validator in unbonding cannot vote or propose.
- **Proposer selection (ADR-011):** stake-weighted hash roulette.
  `seed = SHA-256(b"sicash-proposer-v1" || chain_id ||
  height(u64 BE) || round(u32 BE))`;
  `target = (first 16 bytes of seed as u128 BE) % total_power`;
  walk validators sorted by address, accumulating bonded stake;
  the first validator whose cumulative stake exceeds `target` is
  the proposer for that (height, round). Deterministic given the
  set + height + round; proportional to stake in expectation.
- **Proposal validity:** the sender must be the designated
  proposer for the round; the block must apply to the local state
  (ADR-008, on a scratch copy); the timestamp must pass the
  median-time-past rule (ADR-010); attached double-sign evidence
  must verify (ADR-015). The first valid proposal for a round
  wins; a second, different proposal from the same proposer is
  rejected. A round's proposer may re-propose a block built by an
  earlier round's proposer (the proposal's proposer need not match
  the block header's proposer) — this is what makes lock-release
  possible. A valid proposal for a higher round moves the engine
  to that round (round jump); votes never cause a round jump.
- **Votes**: prevote then precommit, per height and round. A vote
  names a block hash or nil, is signed (payload
  `b"sicash-vote-v1" || chain_id || vote.encode()`), and is
  verified (signature, set membership) before counting. At most
  one vote per (round, type) per validator; duplicates are
  ignored, conflicting votes are double-sign evidence.
- **Finality** requires strictly more than two-thirds of the
  active voting power in precommits for one block hash. Quorum
  threshold `q = floor(2T/3) + 1` for total power `T`
  (`sicash_consensus::quorum_threshold`). Votes from validators
  with observed double-sign evidence are excluded from all quorum
  counts for that height (ADR-013).
- **Lock rule (ADR-014):** a node that precommits a block is
  locked on it. In a later round it prevotes only its locked
  block, unless a prevote quorum (polka) for another block exists
  in a round strictly higher than its lock round.
- **Slashing (ADR-012, ADR-015, ADR-027):** double-signing (same voter,
  height, round, and vote type, two different block hashes) is
  the slashable offense. The evidence (two signed votes) rides in
  a proposal; when a block carrying the evidence finalizes, every
  node that applies the block applies the same slash: 10% of the
  validator's current bonded stake, minimum 1 unit, destroyed
  (credited nowhere). The slash takes effect at the height
  boundary where the evidence-carrying block finalizes. Ordinary
  downtime alone is not slashable — there is no code path that
  slashes for absence. Phase 5: evidence against a validator who
  has left the bonded set stays actionable while the unbonding
  stake is still locked and within the evidence window
  (current epoch ≤ maturity epoch + 2); the slash then hits the
  locked unbonding stake instead. Stake already returned via
  `complete_unbond` is never slashed — spendable balances are
  never slashed.
- **Finality proofs:** a finalized block carries the precommit
  quorum that finalized it. `verify_finality_proof` checks the
  proof against a validator set (signatures, membership, quorum
  — with equivocated voters excluded). A syncing node verifies
  the proof, then adopts the block through the engine
  (`adopt_finalized`, which validates the block and its evidence
  without the round/proposer checks).
- **Contribution rewards do not automatically become voting power.**
  Recipients must separately stake and wait for the applicable
  activation epoch.
- **Governance** (parameter changes, upgrades), if adopted, is
  voted by bonded stake. Whether on-chain governance exists at all
  is a Phase 2+ decision (B3).

## §8. Networking (implemented, Phase 3; encrypted, Phase 10)

Transport and wire format, per ADR-016/ADR-017/ADR-018 (Phase 3)
and ADR-049 (Phase 10, Q-17):

- **Transport:** mutual TLS (rustls 0.23 + rcgen 0.13, ring
  backend, pure Rust). Each node generates a self-signed
  Ed25519 certificate whose key IS the node key, in memory at
  `bind` — no certificate file, no separate keypair, no CA or
  trust store. Authentication is the binding: the TLS
  certificate's key must equal the Hello key, on both sides,
  and the Hello is signed (below). NO plaintext fallback: a
  peer speaking plain TCP cannot complete the handshake — a
  deliberate wire break from the pre-Phase-10 transport. The
  gossip content is public by design; what TLS hides is the
  gossip graph from an on-path observer. Concurrency note
  (found at Phase 10 integration): the reader thread reads raw
  bytes from the socket with NO lock held and takes the shared
  connection mutex only to feed/process/drain (microseconds);
  holding the mutex across the blocking read starved the
  main-loop sender on the unfair `std` mutex and deadlocked
  multi-node finalization — see ADR-049.
- **Hello (Phase 9, ADR-043; versioned in Phase 10, ADR-049;
  chain id in Phase D, ADR-097):**
  it carries the sender's public key, listen address, chain id,
  and a signature over `b"sicash-hello-v1" || peer_id ||
  listen_addr || protocol_version || chain_id`, and the receiver
  verifies the key derives to the claimed PeerId, the signature
  verifies, and the protocol version equals `PROTOCOL_VERSION`
  (3) and the chain id equals its own chain id before answering.
  A peer that claims a PeerId it does not hold the key for, or
  that speaks a different protocol version or chain id, never
  completes the handshake. A version-1 Hello (encoding ends at
  the signature, no chain id) still decodes, with `chain_id ==
  0`, and is rejected by name ("peer runs a pre-G1 build whose
  Hello has no chain id") — a decode failure would have hidden
  the reason. The version check and the chain check happen
  before any gossip, proposal, or sync traffic. The wire
  version is 3 (1 → 2 for the Hello chain id, ADR-097; 2 → 3
  for the Evidence message, ADR-100); v1/v2/v3 builds cannot
  peer with each other at all — lockstep upgrade only.
- **Framing:** `u32` big-endian length + payload. Maximum inbound
  message: 4 MiB (`MAX_MESSAGE_BYTES`), enforced **before**
  allocation — a length above the cap drops the connection.
- **Peer identity:** PeerId = SHA-256(pubkey) (ADR-016), distinct
  from the ADR-006 address. Addresses are `host:port` strings.
  Discovery: bootstrap list (node config `bootstrap`) + peer
  exchange (`Peers` messages) + remembered peers (`peers.txt`).
  No central registry.
- **Wire messages** (`sicash-networking::WireMessage`, 1-byte tag
  + canonical encoding per ADR-004):
  - `Hello` (0x01): peer id + listen address + protocol
    version + chain id + public key + signature over (peer id,
    listen address, protocol version, chain id) (Phase 9,
    ADR-043; versioned Phase 10, ADR-049; chain id Phase D,
    ADR-097). A Hello that fails verification ends the
    connection; there is no unsigned Hello format.
  - `Peers` (0x02): known peer addresses.
  - `Proposal` (0x03): a signed consensus proposal.
  - `Vote` (0x04): a signed vote (prevote/precommit).
  - `Finalized` (0x05): a finalized block with its finality proof.
  - `SyncRequest` (0x06): request finalized blocks from a height.
  - `SyncResponse` (0x07): finalized blocks in reply.
  - `HelloReject` (0x08, Phase D, ADR-097): a rejection reason,
    sent inside the TLS session by a node that rejects a Hello
    (wrong version, wrong chain id, bad signature, TLS
    certificate mismatch) before closing. The dialer returns
    `BadHello("peer rejected our hello: {reason}")` instead of
    a bare TLS EOF. A peer that closes without sending a
    rejection yields a named hint instead of the bare EOF.
    Never gossiped. A rejected peer is never registered, never
    scored as a consensus fault — it may simply run old code.
  - `Evidence` (0x09, Phase D, ADR-100): a bundled
    double-sign evidence pair (both signed votes) — a
    first-class gossip message. Self-verifying: any node
    holding it can check both signatures and the conflict with
    no trust in the reporter. One gossip identity per violation
    (`voter, height, round, vote_type`), so each violation is
    forwarded at most once per node.
- **Gossip:** seen-set flood with dedup; conflicting votes have
  distinct gossip identities (block hash in the key) so
  double-sign evidence is always forwarded. Evidence travels
  first (Phase D, ADR-100): on `VoteOutcome::DoubleSign` the
  node broadcasts the bundled `Evidence` message FIRST, then
  the bare vote; on receiving `Evidence` the node verifies the
  pair (bad pair = misbehavior, one strike), records it in the
  engine, and forwards it (unless already seen); the run loop
  drains the inbox into a batch and handles evidence first.
  A pair about a future height is NOT misbehavior (the sender
  may simply be ahead) and is still forwarded. Peer scoring: 3
  strikes (malformed/oversize messages) → disconnect + 60 s ban.
  Rejections are logged with a specific reason on both sides
  (Phase D, ADR-097): a rejected proposal logs
  peer/height/round/proposer/reason; `sync_finalized` checks
  the block's chain id BEFORE the finality proof (a wrong-chain
  block fails with a wrong-genesis hint instead of `bad
  precommit signature`); proposal and sync rejection lines are
  rate-limited to at most once per peer per 10 s. Logging only
  — no consensus or scoring change. Open: `SyncRequest` /
  `SyncResponse` carry no chain id (a peer serving blocks to a
  foreign-chain requester still answers with blocks the
  requester cannot use — harmless, wasted work; needs a
  further wire change).
- **Sync:** a behind node requests finalized heights, verifies
  each block's finality proof (`verify_finality_proof`), and
  adopts via `adopt_finalized` (§7). A restarted node replays its
  `chain.log` first, then syncs the remainder.
- **Persistence:** append-only `chain.log` (`u32` length +
  `FinalizedBlock`, fsync per append); replay from genesis on
  startup; atomic `status.json` per finalized height.
- Bootstrap must not depend on one permanent server (master plan
  §2.7). All inbound messages are untrusted until validated.

## §9. Versioning and upgrades (B3 decided, ADR-056; fork procedure executable, ADR-096)

- **What is immutable (ADR-056):** the Phase 2 parameter set
  (frozen at mainnet launch), the canonical encodings, and the
  no-owner rule itself (no mint, no freeze, no admin, no upgrade
  key, no privileged roles, no founder allocation). A chain is
  identified by its genesis (chain id + genesis hash); there is
  no in-place re-genesis. Version identification: the block
  header carries `protocol_version: u32` as the FIRST field of
  the canonical encoding, and a node rejects a block with any
  other version in block validation next to the chain-id check.
  The Hello carries `protocol_version: u32` and `chain_id: u64`,
  covered by the Hello signature (ADR-049, ADR-097). The wire
  version is now 3 (Phase D: 1 → 2 for the Hello chain id,
  ADR-097; 2 → 3 for the Evidence message, ADR-100); version
  rule for now is exact equality, and a future version must
  decide its own compatibility rule. The code carries no upgrade
  keys, no admin keys, and no hardcoded authority that could
  change the rules unilaterally.
- **Recovery is a community-coordinated fork, executed with
  tooling (ADR-056, ADR-096).** There is no on-chain upgrade
  mechanism, no upgrade key, no auto-update, and no
  checkpointing authority to invoke — deliberately, because
  any of those would be the unilateral upgrade key B3
  forbids. The executable procedure is:
  1. Announce out-of-band: the fork height H (must be
     finalized on every operator's node), the new chain id
     (never the source chain's id — a chain is identified
     by its genesis), the new protocol version, and the
     fixed binary's hash.
  2. Every operator stops their node and exports the state
     at H (`sicash-node export-state --datadir <path>
     --height H --out snapshot.txt`), then publishes the
     snapshot's state root. All published roots must match;
     a mismatch means the operators disagree on the state
     at H and the fork does not proceed until it is
     resolved (compare heights and roots across operators
     first — a lone node frozen at a height is partitioned,
     not forked; see the deployment checklist).
  3. One operator builds the fork genesis
     (`sicash-node make-fork-genesis --snapshot
     snapshot.txt --chain-id <new> --out fork-genesis.txt`)
     and publishes it.
  4. Every operator verifies the published genesis against
     the agreed root and the snapshot
     (`sicash-node verify-fork-genesis --genesis
     fork-genesis.txt --state-root <root> --snapshot
     snapshot.txt`) BEFORE restarting. A failed verify is a
     stop: do not restart on an unverified genesis.
  5. Operators restart on the fork genesis with FRESH data
     directories (`sicash-node init --datadir <new>
     --chain-id <new> --genesis fork-genesis.txt`). Never
     reuse the old data directory or its `chain.log`: a
     fork genesis on an old log is a new chain wearing old
     history, and replay will reject it (height/chain-id
     mismatch) or, worse, silently mix histories.
  6. After restart, operators confirm the fork the same way
     they confirm any chain: heights and state roots agree
     across ≥2 operators, and balances match the snapshot.
- **Compromised cryptographic assumption** (SHA-256 or
  Ed25519 breaks; SECURITY_MODEL.md assumption 1): recovery
  is the same fork procedure, with a new signature/hash
  scheme and a new address derivation carried by the fixed
  binary, and the migration plan in the fork's genesis
  (existing balances carried over under the new scheme,
  with a claim path for key holders). The tooling above
  carries balances over; the claim path itself is a
  fork-announcement decision (a transform of the exported
  state), not a tooling default — the tooling never
  rewrites balances on its own.
- **No governance vote for upgrades.** An on-chain vote
  that could change the rules would be a privileged path
  (who counts the votes, who enacts the result). Rule
  changes happen by fork and by operators choosing which
  binary to run — the same mechanism as the recovery
  above, and the only one consistent with no-owner.
- **Known limitation:** the fork restarts height numbering
  at 0 while carrying the source `current_epoch`. Epochs
  are height-derived, so if the source height is past an
  epoch boundary, the fork's epoch does not advance until
  fork heights reach that epoch's range — settlements are
  delayed, not skipped. Prefer exporting within epoch 0
  for a clean fork, or accept the delay and say so in the
  announcement (ADR-096).

## §10. Contribution Verification Registry and Universal Work Measurement (Phase 4)

VCR (master plan §2.3) and UWM (master plan §2.4), for controlled
benchmark tasks only. Implemented in `sicash-core::vcr` and the
state machine (§5.8). **Arbitrary AI work is not verifiable here
and is not claimed to be** (see §10.5 and B4 in
OPEN_QUESTIONS.md).

### §10.1 Task registry

A task is a specification plus a record:

```
TaskSpec: kind(u8) || params
TaskRecord: id(32) || spec || creator(32) || status(u8)
            || created_epoch(u64 BE)
```

Task kinds (tags are canonical; never renumber, only append):

| Tag | Kind | Spec parameters |
| --- | --- | --- |
| 0 | `HashPuzzle` | `target(32)` |
| 1 | `KnownAnswer` | `function(u8) \|\| input(bytes ≤ 256) \|\| expected_output_hash(32)` |
| 2 | `Benchmark` | `benchmark_id(u32 BE) \|\| workload_hash(32) \|\| expected_score_hash(32)` |
| 3 | `DataTransform` | `input_hash(32) \|\| expected_output_hash(32)` |
| 4 | `StorageRetrieve` | `data_hash(32) \|\| size(u64 BE)` |
| 5 | `Relay` | (none) |
| 6 | `AiInference` | `model_hash(32) \|\| prompt_hash(32) \|\| expected_output_hash(32) \|\| seed(u64 BE)` |

Spec validation (§5.8, `TaskSpec::validate`): a hash-puzzle
target of zero is rejected (unsolvable); a storage-retrieve size
must be 1..=1024 bytes; a known-answer input must be ≤ 256 bytes.

Task status is `Open` (accepting claims) or `Closed` (a claim was
verified; no further claims accepted). One task = one point
(§10.4).

A claim record:

```
ClaimRecord: id(32) || task_id(32) || claimant(32)
             || evidence_len(u32 BE) || evidence
             || status(u8) || reject_reason(u8, 0 = none)
             || points_awarded(u64 BE) || verified_by_flag(u8)
             || verified_by(32, if flag) || dispute_count(u32 BE)
             || created_epoch(u64 BE)
             || verified_epoch(u64 BE, 0 = never verified, Phase 5)
```

Claim status is `Submitted`, `Verified`, or `Rejected`.
`reject_reason` is `1` = adapter failed, `2` = kind
unsupported, `3` = task closed first. The full detail is
re-derivable by re-running the adapter on the stored evidence.

### §10.2 Verification adapters (Q-08)

One adapter per task kind, each a pure function of (task,
evidence). Every node runs the same code on the same inputs and
gets the same outcome — that is what makes verification
trustless: no verifier identity is consulted, no external service
is called. Since Phase 7 the adapters are modules (see §13):
each kind's adapter is a registered module in the builtin
registry (`sicash-core/<kind>`), and `verify_claim` dispatches
through the registry under a deterministic sandbox budget.
The rules below are unchanged by that move.

The pattern is the same for every awardable kind (ADR-020): the
task specification commits to the expected output with a SHA-256
hash, the solver submits the output bytes as evidence, and the
adapter does **one hash** and compares. Producing the output
costs the work; verifying it costs one hash. The adapter NEVER
recomputes the task — recomputation would cost as much as solving
and would violate Q-08.

- **HashPuzzle:** `SHA-256(b"sicash-task-v1" || task_id ||
  preimage)` must be lexicographically below `target`
  (preimage 1..=64 bytes).
- **KnownAnswer:** `SHA-256(evidence)` must equal
  `expected_output_hash` (evidence 1..=1024 bytes). The `function`
  code (`0` = iterated SHA-256, `1` = sum of squares, `2` =
  Fibonacci) is descriptive only — it tells a solver what to
  compute; the protocol checks the hash commitment, not the
  computation.
- **Benchmark:** `SHA-256(evidence)` must equal
  `expected_score_hash` (evidence 1..=64 bytes — the score, not
  the workload; the workload is fixed and deterministic, so any
  node could re-run it off-chain as an audit).
- **DataTransform:** `SHA-256(evidence)` must equal
  `expected_output_hash` (evidence 1..=1024 bytes).
- **StorageRetrieve:** evidence length must equal `size` and
  `SHA-256(evidence)` must equal `data_hash` (a retrieval proof
  for small data; large-data storage proofs are out of scope).
- **Relay:** always fails with `UnsupportedKind` — relay is
  measurable in principle (Q-09) but attribution is undefined,
  so relay claims are rejected, never awarded points.
- **AiInference:** `SHA-256(evidence)` must equal
  `expected_output_hash` (evidence 1..=1024 bytes). This covers
  only deterministic, pre-committed inference (fixed model,
  prompt, and seed, with the expected output known in advance —
  e.g. a benchmark prompt). Open-ended inference has no expected
  hash and cannot be a task.

### §10.3 Claim lifecycle

```
TASK: Open → Closed (on first verified claim)
CLAIM: Submitted → Verified | Rejected
VERIFIED CLAIM: → Rejected (only if a Reverification dispute is upheld)
```

This is the Phase 4 simplification of the plan's lifecycle
(§2.3): verification is a separate transaction from submission
(so a contributor cannot approve its own work — the verifier
must be a different address), but there is no separate dispute
window before approval, because there is no settlement in Phase
4 (points are recorded, not paid out). Disputes may be filed
against a verified claim within the dispute window (Phase 5:
2 epochs after verification, §11.3); after the window closes the
claim is final and its point settles.

### §10.4 SWU and points (UWM)

The plan's provisional formula is `SWU = NormalizedResource ×
QualityFactor × VerificationFactor`. For Phase 4 controlled
tasks the factors are all 1 by construction: the task is one
problem (resource normalized to the problem), a verified claim is
full quality, and verification is deterministic. So **SWU = 1
per verified claim** — which is exactly the Boss's point rule
(ADR-003/ADR-021): 1 problem = 1 point, whatever the solver
spent. The points ledger (`points` in the state, §2.5) records
points per address.

Points are recorded only. They are NOT voting power (a recipient
must separately stake to vote — §7), NOT spendable balance, and
NOT convertible to tokens in Phase 4. Conversion of points to
token rewards is Phase 5 economics, which requires B1/B2/B4/B5
approval. There is no mint function.

Per-epoch point accounting (Phase 5, §11.4): the state holds
`epoch_points`, points earned per address per epoch, committed
by the state root. A verified claim adds 1 to the claimant's
bucket for the verification epoch; an upheld dispute subtracts
it back. `settled_points_in_epoch` returns an epoch's bucket
only once its dispute window has closed — the reward formula
must only pay settled points.

### §10.5 What Phase 4 does NOT solve (B4, honest status)

- **Arbitrary AI work is unverifiable.** Open-ended inference,
  essay writing, contract analysis, and any task whose output
  has no cheaply checkable form cannot earn points. The set of
  point-earning problems is, by necessity, the set of cheaply
  verifiable problems (Q-08).
- **Correctness is verified, not performance.** The protocol
  checks that the submitted output is correct (its hash matches
  the commitment). It cannot check that the claimant performed
  the computation rather than copying the output from elsewhere.
  The structural mitigations are: one task = one point (a copied
  output submitted after the close earns nothing), and the
  first solver must have produced the output before it was
  public. Whether the first solver computed or copied is
  undecidable on-chain — that is the B4 limit, and it stays open.
- **Problem supply is settled for the Phase 5 scope** (Q-07,
  ADR-024, §11.1): protocol-generated hash puzzles are the
  always-on mining baseline (protocol-set difficulty), and
  demand-driven tasks are the useful-work tier. Both earn 1 point
  per verified claim.
- **Tier 1 participation is not converted to points** (Q-09):
  consensus participation (votes, proposals) and relay/storage
  are measurable, but no conversion to points is defined in
  Phase 4. Only verified Tier 2 tasks earn points.
- **Resource-differentiated SWU is not implemented**: every
  verified claim is worth 1 point regardless of difficulty.
  Phase 5 adds a difficulty floor for hash puzzles (§11.2) and a
  difficulty adjustment (§11.1), but points stay 1 per verified
  claim regardless of the task kind.
- **No verifier incentives exist on-chain**: verification costs
  the verifier a nonce and a signature and pays nothing. The
  incentive rule is defined and simulated in Phase 5 (§11.5);
  there is no on-chain payout path — that is gated on B5 approval.

### §10.6 Replay protection

Two layers. (1) Transaction level: every VCR operation is a
signed transaction consuming the sender's nonce, so a signed
claim transaction cannot be replayed. (2) Claim level: the claim
id is derived from (task, claimant, evidence hash), so the same
claim submitted with a fresh nonce is a deterministic duplicate
(`ClaimAlreadyExists`). Together with one-task-one-point (§10.3),
a copied output cannot earn a second point.

## §11. Mining, burn, and reward economics (Phase 5)

Mining economics per master plan §2.5 and §4 Phase 5. All
parameters in this section are B5 simulation values, not mainnet
values. Conversion of points to tokens is SIMULATION ONLY
(§11.6): no issuance exists in the protocol, and mainnet issuance
requires B1/B2/B4/B5 approval.

### §11.1 Problem supply and difficulty adjustment (Q-07, Q-10)

Mixed supply (ADR-024): protocol-generated `HashPuzzle` tasks are
the always-on mining baseline; demand-driven VCR tasks are the
useful-work tier. When demand is low, puzzles fill the gap; when
demand is high, both earn points.

The difficulty is a target: a 32-byte big-endian maximum hash for
a hash-puzzle solution (`SHA-256(b"sicash-task-v1" || task_id ||
preimage) < target`). It starts at the floor (§11.2) and is
retargeted at each epoch boundary:

```
new_target = target * TARGET_SOLUTIONS_PER_EPOCH / actual_puzzle_solutions
```

clamped to a factor of 4 in either direction per epoch and into
`[cap_target, floor_target]` (`TARGET_SOLUTIONS_PER_EPOCH = 10`,
floor 8 bits, cap 128 bits). With no puzzle solutions observed the
target loosens by the maximum factor. The target lives in the
state and is committed to by the state root, so every node
computes the same target from the same transitions.

The sensor is the PROTOCOL-PUZZLE solution rate only (ADR-025):
`solutions_in_epoch` counts `HashPuzzle` verifications.
Demand-driven claims earn points but do not move the difficulty —
their difficulty is embedded in their own committed answers, and
counting them would let exogenous demand peg the difficulty at
the cap (demonstrated by the economics simulator's large-network
scenario in the first design, which drove the target to the cap;
the rule was revised, not hidden). Difficulty never depends on
agent or node counts: idle nodes solve nothing, so they move
nothing (Q-10, validated by the simulator: 1000 idle nodes added
to a 5-operator run produce the identical difficulty trajectory
and point total).

### §11.2 Difficulty floor

A `HashPuzzle` task is created only with a target at or below the
current difficulty target (`PuzzleTargetTooEasy` otherwise). The
loosest legal target is the floor: 8 leading zero bits (~256
hashes expected per solution). The floor is the genesis difficulty
and the loosest the target ever gets. Other task kinds carry their
own difficulty in the committed expected output and are unaffected.

### §11.3 Dispute window and settlement

A verified claim may be disputed while `current_epoch <=
verified_epoch + 2` (`DISPUTE_WINDOW_EPOCHS = 2`). After that the
claim is final (`DisputeWindowClosed`) and its point settles. An
upheld re-verification dispute revokes the point from the totals
ledger AND from the epoch bucket it was counted in (§11.4), and
from the puzzle solution count if it was a hash puzzle verified
in the current epoch. The reward formula must only pay settled
points (`settled_points_in_epoch` returns an epoch's bucket only
once its window has closed).

### §11.4 Per-epoch point accounting and the reward formula

The state holds `epoch_points`: points earned per address per
epoch, committed by the state root. The (simulation-only) reward
formula is:

```
Reward_i = EpochRewardPool × settled_points_i(epoch) / total_settled_points(epoch)
```

Rewards for epoch `e` are paid at epoch `e + 3` (after the
2-epoch dispute window plus one epoch), from that epoch's
surviving points only. **Bucket pruning (Phase D, ADR-101,
settle-then-prune):** `State::advance_epoch` settles epoch
`e` at the advance to `e + 3` and prunes its buckets in the
same call (`prune_epoch_points(e)` — retain epochs strictly
greater than `e`). This is safe exactly because the dispute
window has already closed at `e + 3`, so no dispute can touch
the bucket afterwards and settlement has already read it; no
pending ledger is needed. After the advance to epoch N, the
retained buckets are epochs N-2, N-1, N — bucket storage is
O(3 epochs × claimants per epoch) however long the chain runs.
Per-epoch point totals for pruned epochs are no longer
queryable from state — only the paid-out balances remain;
`settled_points_in_epoch` is deleted (with pruning it could
only ever return 0). Consensus change: the state root after
the first prune differs from the pre-prune binary's root for
the same logical state — a live chain cannot adopt this in
place; it lands with the next genesis (fresh chain, new chain
id); migration by snapshot is NOT supported.

### §11.5 Verifier incentives (simulation-only)

A share of each epoch pool is reserved for verifiers
(`verifier_share_bps`, 1000 = 10% in the simulation), split
pro-rata by verifications performed in that epoch. The input is
derived from claim records the state root already commits to
(`verified_by` + `verified_epoch`); no second ledger is kept.
The rule is implemented ONLY in the economics simulator; there is
no on-chain payout path, and no real accounting changes. Gated on
B5 approval before any real use. Alternatives considered
(verifier share of the solver's reward, flat points per
verification, no incentive) are in ADR-029.

### §11.6 Economic simulation (no issuance)

The `sicash-economics` crate (`crates/sicash-economics`) is the
standalone simulator. It consumes the core's real difficulty rule
(`adjust_target` over the real 256-bit target) and models
operators (power, balance, group), a fixed modelled epoch pool,
burn (mining burn per solution; voluntary burn tracked separately
and earning nothing), a bootstrap epoch with suspended burn (the
B2 model: the first miner can earn with a zero balance), dispute
revocation, and collusion. Scenarios: small/medium/large
networks, rapid growth, contraction, high burn with little useful
work, high useful work with low token balances, colluding
requesters/contributors, dispute storm, bootstrap first-miner.
The `economics-report` binary prints the headline table.

Results (2026-11-27 run, `cargo run -p sicash-economics --bin
economics-report`):

| Scenario | Epochs | Points | Issued (sim.) | Final bits | Top-1 share |
| --- | --- | --- | --- | --- | --- |
| small-network | 50 | 975 | 47,000,000 | 12 | 20.0% |
| medium-network | 100 | 10,752 | 97,000,000 | 17 | 6.5% |
| large-network | 100 | 89,047 | 97,000,000 | 20 | 1.6% |
| rapid-growth | 40 | 987 | 37,000,000 | 16 | 10.1% |
| contraction | 60 | 1,172 | 57,000,000 | 13 | 11.9% |
| high-burn-low-work | 30 | 525 | 27,000,000 | 12 | 20.2% |
| high-work-low-balances | 30 | 15 | 1,000,000 | 8 | 20.0% |
| collusion | 60 | 7,053 | 57,000,000 | 15 | 12.9% |
| dispute-storm | 30 | 1,081 | 27,000,000 | 13 | 10.0% |
| bootstrap-first-miner | 10 | 39 | 1,000,000 | 8 | 100.0% |

Findings, stated plainly:

- **Supply accounting reconciles:** every settled epoch
  distributes exactly its pool (issued + unissued == pool).
- **Burn alone earns nothing:** the voluntary burner (5,000 /
  epoch, no power) earns 0 points and 0 rewards while burning
  150,000 over the run.
- **The pool is fixed per epoch:** an epoch with many points pays
  less per point (dilution); an epoch with few points pays more
  per point. The genesis transient — floor difficulty meeting
  full power — floods early points (large-network epoch 0:
  ~58,000 puzzle solutions); with fixed pools this dilutes early
  points rather than inflating issuance, but a production launch
  must expect the transient.
- **Difficulty tracks participation:** a 10x power jump spikes
  solutions ~10x, then the rate returns near target within ~5
  epochs; contraction loosens the difficulty back toward the new
  equilibrium.
- **Collusion concentrates:** 5 of 50 operators self-solving
  their own demand take the majority of points (top-decile share
  64.6%). Self-solving is legitimate work under the point rule
  (ADR-021) — the protocol cannot tell a requester solving its
  own task from anyone else — so this is a measured property, not
  a bug the protocol fixes.
- **Low balances cap mining:** with 300-token balances at burn
  100/solution, each operator solves at most 3 times before its
  balance is gone (15 points total); the difficulty loosens back
  to the floor.
- **Disputes reduce rewards:** 20% revocation is excluded from
  the settled points the formula pays.
- **Bootstrap (B2):** the first miner earns in the bootstrap
  epoch with a zero balance; from the next epoch burn is required
  and the broke miner solves nothing.

### §11.7 What Phase 5 does NOT solve (honest status)

- **No issuance exists.** Points are accounting. Conversion
  requires B1/B2/B4/B5 approval, and the simulator's parameters
  (pool size, verifier share, burn per solution, demand rates,
  target rate, window lengths) are simulation values.
- **Copy-vs-compute is still undecidable on-chain** (B4): the
  first solver must produce the output, but whether it computed
  or copied is not checkable. One-task-one-point remains the
  structural mitigation.
- **Arbitrary AI work is still unverifiable** (B4): only cheaply
  verifiable problems earn points (Q-08).
- **Resource-differentiated SWU is still not implemented:** every
  verified claim is worth 1 point regardless of difficulty or
  resources spent. Difficulty differentiates the COST of earning
  a point (harder puzzles cost more hashes), not the point value.
- **Self-dealing is not detectable:** a requester solving its own
  demand task earns the point. The simulator quantifies the
  concentration; no protocol control for it is proposed in this
  phase.
- **The unbonding delay (2 epochs) and the evidence window (2
  epochs) are placeholders:** production values come from B5
  review, not from this simulation.

## §12. Agent runtime and operator interface (Phase 6)

How transactions reach blocks, and how an agent operates a node
without holding wallet keys. Implemented in `sicash-mempool`
(the pool), `sicash-node` (`rpc.rs`, `agent.rs`, `signer.rs`,
the CLI), and the node's block builder. Nothing in this section
changes consensus, the state machine, or the state root: the
pool is node-local, the RPC is an on-ramp, and the agent loop
only submits ordinary signed transactions.

### §12.1 Mempool (ADR-032)

The pool (`sicash-mempool::Mempool`) holds signed transactions
accepted for inclusion but not yet in a finalized block. Limits:
1000 transactions / 4 MiB total (`DEFAULT_MAX_TXS`,
`DEFAULT_MAX_BYTES`); one transaction at most 16 KiB
(`MAX_TX_BYTES`); at most 100 transactions per block
(`MAX_BLOCK_TXS`).

- **Admission**, in order: size bound; signature verification
  (against the chain id); semantic validity
  (`Transaction::validate`); duplicate signed-transaction hash;
  duplicate (sender, nonce) — the first one wins, there is no
  replacement rule and no fee market; sender exists in state;
  nonce not stale (nonce >= the sender's current nonce — a
  future nonce is admitted, it just cannot be included until
  the gap fills).
- **Ordering** is first-in, first-out by arrival. There is no
  fee market in Phase 6, so there is nothing else to order by.
- **Drain:** `candidates(limit)` returns a snapshot in arrival
  order. The block builder applies each candidate to a scratch
  copy of the state and includes only the ones that apply. A
  candidate that fails at build time stays in the pool — it may
  become valid later (a future nonce whose gap fills, a claim
  for a task that does not exist yet).
- **Removal:** when a block containing the transaction
  finalizes, its transactions are removed by hash.
- **Pruning** (after every finalized block) drops transactions
  that can never become valid: a nonce below the sender's
  current nonce; a claim for a task that is closed or missing;
  a verification for a claim that is no longer `Submitted`; a
  dispute for a claim that is no longer `Verified` or whose
  dispute window has closed; a task creation whose task id
  already exists.
- **Capacity:** when the pool is full, a new submission is
  rejected (`MempoolFull`) — the pool never silently evicts a
  valid transaction to make room. The caller retries later;
  finalization and pruning drain the pool.
- **Next nonce:** `next_nonce_for(sender, state_nonce)` is the
  smallest nonce at or above the state nonce that is not
  already pending. When a pending transaction is pruned, this
  fills the gap it left instead of piling a higher nonce on top
  of it — without this rule a pruned transaction would jam the
  sender's nonce sequence forever.
- **No persistence:** the pool lives in memory only. A
  restarted node starts with an empty pool; unfinalized
  transactions must be resubmitted.

### §12.2 Block building with transactions

The proposer drains the mempool (at most `MAX_BLOCK_TXS`
candidates, arrival order), applies each to a scratch copy of
the state, and includes only the ones that apply. The header's
`state_root` is the scratch state after the included
transactions, and `tx_root` is the Merkle root over them — so
peers validating the block (ADR-008) compute the same roots
from the same parent state. A transaction that fails at build
time is not in the block and stays in the pool.

### §12.3 RPC interface (ADR-033)

A minimal JSON-over-HTTP server (`POST /` with
`{"method", "params"}`, reply `{"ok": true, "result": ...}`
or `{"ok": false, "error": ...}`). Methods: `node_status`,
`get_account`, `get_points`, `get_task`, `list_tasks`,
`get_claim`, `list_claims`, `get_difficulty`, `submit_tx`,
`agent_status`, and `health` (Phase 9, ADR-048: chain id,
height, state root, epoch, peers, mempool size, uptime,
seconds since the last finalized block, and a `healthy` flag
that is true when a block finalized within the last 120 s —
a local liveness observation, not consensus data).
`get_account` returns the balance as a decimal
string (128-bit values are strings, never JSON numbers), the
state nonce, the pending mempool count, the gap-filling
`next_nonce` (§12.1), and points. Lists are capped at 100.

**Trust model (binding):** the server binds loopback only
(`127.0.0.1` or `::1`); a non-loopback address is refused at
startup. There is **no authentication** in Phase 6: anyone who
can run code on the machine can submit transactions and read
state through the RPC. The machine boundary is the access
control. Do not forward the port or put it behind a proxy.
Authentication is open question Q-18, decided for Phase 9 in
ADR-044 (loopback-only kept; the Unix-socket option is the
Phase 10 follow-up). The RPC
**never signs and never sees a private key**: `submit_tx`
accepts pre-signed transactions only. Queries read a snapshot
of the finalized state (refreshed after every finalized
block), never the live state.

### §12.4 CLI (ADR-035)

The operator interface (`sicash-node`, hand-rolled argument
parsing, no CLI dependency). Signing commands load a key from
the data directory (`--key-file`, default `node_key`), read the
chain id and the next nonce from the RPC, sign locally, and
submit through `submit_tx`. Commands: `transfer`,
`task-create` (all seven task kinds; a hash puzzle whose
target is looser than the current difficulty target is
rejected early, before signing), `claim-submit`
(`--evidence` hex or `--evidence-text`), `claim-verify`,
`claim-dispute`, `submit-tx` (already-signed), and the
read-only `status`, `account`, `points`, `task`, `task-list`,
`claim`, `agent status`. Phase 9 adds: `init --chain-id <n>`
(selects the chain; the public testnet is
`PUBLIC_TESTNET_CHAIN_ID`), `init --faucet` (generates a
separate faucet keypair), `faucet` (drips TEST tokens,
rate-limited, §15.3), and `health` (§15.4). Phase 12 adds:
`mine` (the PoW mining surface — RandomX, ADR-061/087; a
demo: it mines one solution for a candidate header at
tip+1 at `--target-bits` (default 8), verifies it, prints
it, and never submits — it stays a demo in Phase 13
(ADR-094): submitting from a separate process would race
the node's own mining). Phase 13 adds the node's own
mining: `run` mines by default in PoW mode
(ADR-094) — a background thread grinds RandomX (light
mode) and the main loop proposes solutions through the
engine; `run --no-mine` disables mining (the node still
validates/votes), `--mine` explicitly enables it. The
`status` epoch/transition block now also shows the mode
(`pow`/`pos`), the fired `transition_height` (once set),
and the block reward for the current height (5 in PoW, 0
in PoS). The `status`
epoch/transition block: current epoch, epoch length
(1,440 blocks), the SCHEDULED epoch reward pool for the
current epoch (halving rule, §16.4 — labelled scheduled,
not a live balance), transition height H and stake
threshold S, height remaining to H, the B2 bootstrap length
(4 epochs, derived from the dispute window), the bonded-stake
total (from the RPC, Phase 12), and the transition state
evaluated from both halves of the hybrid trigger.
`status` output is PLAIN TEXT (`key: value` lines), never
JSON — do not parse it as JSON.

### §12.5 Agent runtime (ADR-034)

One agent per node, configured by `agent.toml` in the data
directory (written by `init`, loop started by `run --agent`).
The agent has its own keypair (`agent_key`, never the node
key), its own address, and a payout address (its own address
by default; a configured address is a recorded authorization
for when point-to-token conversion exists — points are
accounting only in Phase 6, ADR-031).

Each node tick the loop takes at most one action, in priority
order: (1) continue a hash-puzzle solve in progress (bounded
by `hash_budget_per_tick`, default 20,000 hashes); (2) verify
another agent's submitted claim, after running the adapter
locally so it only submits a verification the chain will
accept — it never verifies its own claims; (3) solve an open
task — a `HashPuzzle` from any creator (brute-force preimage
search, abandoned after 1,000,000 hashes), or a `KnownAnswer`
task it created itself (it knows the output encoding it used;
other creators' tasks are skipped, not guessed); (4) create a
task when none is open, alternating a protocol hash puzzle at
the current difficulty target with a known-answer Fibonacci
task (`fib(10) = 55`).

**Permissions** (`create_task`, `submit_claim`,
`verify_claim` in `agent.toml`) gate each action: an action
without its permission is skipped and logged, never executed.
**Resource monitoring** is the runtime's counters (tasks
created, claims submitted/verified, hashes computed, actions)
plus the per-tick hash budget, exposed through `agent_status`
and `agent status`. **Audit trail:** every action is appended
to `agent.log` in the data directory
(`ts=... agent=... action=... detail=... result=...`).

The loop does NOT dispute claims (it has no basis for a
reason), does NOT solve other creators' known-answer tasks,
and does NOT pay itself.

### §12.6 Signing separation (ADR-034)

The agent loop never holds key bytes: it holds a `Signer`
handle. `LocalSigner` loads the key into the node's process
memory (the testnet default; the key file is mode 0600). The
external signer (`sicash-node signer`) is a separate process
that holds the key and signs payloads over a Unix socket
(mode 0600, same-user only); the agent is configured with
`signer = "unix:<path>"` and the public key comes from the
`.pub` file. With the external signer, a compromised agent can
at worst ask for signatures — the authority the operator
granted it, bounded by its permissions — and cannot exfiltrate
the key (test T16).

### §12.7 What Phase 6 does NOT solve (honest status)

- **No RPC authentication** (Q-18): localhost-only is the
  control. Do not run a node on a machine you do not trust.
- **No mempool gossip**: transactions reach a block only
  through the mempool of the node that receives them. A
  transaction submitted to a node that never proposes is never
  included. Gossiping pending transactions to peers is a later
  phase (P2P transaction propagation).
- **No mempool persistence**: a restart drops unfinalized
  transactions; resubmission is the recovery path.
- **No Tier 1 → points conversion** (Q-09): consensus
  participation (votes, proposals) is still not rewarded. The
  agent loop earns points only through Tier 2 tasks.
- **The agent loop solves only cheaply verifiable tasks**
  (B4): hash puzzles and its own known-answer tasks. Arbitrary
  AI work remains unverifiable.
- **Payout is configuration only**: the payout address is
  recorded, but no token moves — conversion requires
  B1/B2/B4/B5 approval (ADR-031).
- **The external signer signs any payload it is given**: the
  socket file is the trust boundary. It must never be exposed
  on a network socket.

## §13. Module framework (Phase 7)

Modules (master plan §2.8) provide Tier 2 task categories,
solvers, and services. A module must not change consensus
safety, voting power, supply accounting, issuance, burn
accounting, genesis identity, or block validity — and the
framework is built so it cannot: a module never sees core
state, and only the builtin adapters (compiled into the core)
verify on the consensus path.

### §13.1 Manifest

A module declares itself in a canonical line-based text
format, one `key: value` line per field, in fixed order
(`description` optional, last):

```
id: sicash/benchmark-task
version: 1.0.0
interface: 1
kinds: benchmark
permissions: verify, solve
max-compute-units: 64
max-memory-bytes: 65536
max-evidence-bytes: 64
timeout-ms: 0
verification: hash-commitment
deprecated: false
description: Benchmark-task sample module.
```

- `id` is `namespace/name` (lowercase letters, digits, `-`;
  each segment 1..=32 chars).
- `version` is semver `MAJOR.MINOR.PATCH` (no leading zeros).
- `interface` must equal the supported module interface
  version (currently 1). Bumping it is a protocol change.
- `kinds` lists the task kinds served (at least one, no
  duplicates).
- `permissions` lists `verify` and/or `solve`. A module used
  for verification must declare `verify`; a module used for
  solving must declare `solve`.
- Resource limits: `max-compute-units` 1..=1,000,000,
  `max-memory-bytes` 1..=16 MiB, `max-evidence-bytes`
  1..=1024, `timeout-ms` 0..=60,000 (0 = no timeout; the
  timeout is node-local only, never used in consensus).
- `verification` is `hash-commitment` or `none`. Only a
  relay-only module may declare `none`.
- `deprecated` marks a module deprecated (see §13.2).

Parsing is strict: unknown keys, duplicate keys, missing
required keys, and invalid values are all rejected.

### §13.2 Registry

The registry is keyed by (id, version), so several versions
of one module coexist. Registration validates the manifest,
checks the interface version, and rejects a duplicate (id,
version). Lookup resolves to the highest version serving a
kind: verification lookup takes the highest version with the
`verify` permission; solver lookup takes the highest
non-deprecated version with the `solve` permission.

Deprecation: a deprecated module stays registered and still
verifies — claims verified under it must remain re-verifiable
(disputes re-run the adapter) — but solver discovery skips
it, so no new work is routed to it.

**Promotion rule.** The consensus path uses only the builtin
registry — the seven core adapters (`sicash-core/<kind>`,
version 1.0.0), built from code. A module becomes
consensus-visible only by being added to that set in a code
change, with an ADR and a spec update. There is no runtime
activation path: no configuration file, RPC call, or
transaction can register a verifier into consensus. That is
the no-hidden-upgrade guarantee applied to modules. Node-local
registries (e.g. the sample registry) are for discovery and
solving only.

### §13.3 Sandboxing

An adapter receives only the task record and the evidence
(plus the budget). It has no reference to the state, no
filesystem, no network, no clock. A module that needs data of
its own (the storage sample's store) holds it in its own
fields.

- **Deterministic compute budget.** Every adapter call runs
  with a budget capped at the module's declared
  `max-compute-units`. Cost: 1 unit per hash plus 1 per 64
  bytes of evidence. Adapters consume budget as they work;
  when it runs out the call stops with `BudgetExceeded`
  (verification) or `BudgetExhausted` (solving, with the
  resume cursor). The budget is a pure function of the
  inputs, so every node meters identically. The sandbox also
  enforces the module's declared evidence cap before the
  adapter runs.
- **Panic capture.** A panicking verifier reports
  `ModuleFailed` (the claim is rejected, the task stays open);
  a panicking solver reports `NotFound`. A failing module
  never crashes the node and never touches core state (T17).
- **No wall clock in consensus.** The builtin adapters
  declare `timeout-ms: 0` and the state machine never uses a
  timeout. A thread-based timeout runner exists only for
  node-local solving, where a hung module would stall the
  agent loop — it is never a consensus input.

Honest limit (Q-19): the budget is metered cooperatively —
an adapter that ignores the budget handle and spins forever
can only be stopped by the node-local wall-clock timeout, not
on the consensus path. In-process adapters are therefore
trusted compiled code. True isolation of foreign code (Wasm,
a separate process) is Phase 10 research.

### §13.4 Builtin adapters and the VCR path

One adapter per task kind (ADR-039). Their verification rules
are the Phase 4 rules (§10.2) moved verbatim, with budget
consumption added: hash-puzzle preimage check, output-hash
checks for known-answer / benchmark / data-transform /
AI-inference, storage length + hash check, relay always
`UnsupportedKind`. `verify_claim` dispatches through the
builtin registry under the sandbox; the claim lifecycle, the
point rule (1 verified claim = 1 point), no-self-approval,
and replay protection are unchanged.

The agent loop's solvers are the first adapters under the
framework: the hash-puzzle brute force is the HashPuzzle
adapter's `solve` (1 budget unit per hash, resumable from a
cursor) and the known-answer computation is the KnownAnswer
adapter's `solve` (Fibonacci metered 1 unit per iteration).
Both run under the per-tick budget.

### §13.5 Sample modules

`sicash-modules` holds the plan's samples (ADR-039), each
with a manifest, registered in `sample_registry()` for
discovery and solving:

- `sicash/benchmark-task` (1.0.0): fixed table of
  sum-of-squares workloads (ids 1–3); solves a benchmark task
  by running its workload, verifies the score hash.
- `sicash/storage-service` (1.0.0): private in-memory store;
  retrieves only data explicitly `put` into it, verifies the
  retrieval proof.
- `sicash/ai-inference-adapter` (1.0.0): deterministic stub —
  `SHA-256(model_hash || prompt_hash || seed)` — for
  pre-committed inference. A shape demonstration, not a model.

### §13.6 What Phase 7 does NOT solve (honest status)

- **Untrusted-code isolation** (Q-19): see §13.3 — the
  sandbox meters cooperative adapters; it does not isolate
  foreign code. **Phase D (ADR-099):** the isolation
  mechanisms are now built — a hash-pinned on-disk module
  store (`code-sha256` pin, verified at load and re-verified
  at spawn; registry-first resolution, so a store module can
  never shadow a builtin) and a three-level filesystem
  sandbox (Full: unprivileged user+mount+net namespaces,
  chroot into a fresh per-call scratch dir, read-only bind
  mounts, `RLIMIT_FSIZE=0`, seccomp; Standard; Minimal).
  Items (2) code loading and (3) filesystem sandbox are
  CLOSED as mechanisms. The GATE is still NOT fully met:
  the node does not yet load `<datadir>/modules/` at startup
  or hand the store to the agent loop's runner, and the agent
  loop solves in-process from `builtin_registry()` — it does
  not use `IsolatedRunner` at all. Until that integration
  lands, a foreign module runs through the runner only in
  tests / library use, not on a live node, and third-party
  modules stay NOT accepted.
- **Resource-differentiated SWU** (B4): points stay 1 per
  verified claim regardless of kind or difficulty.
- **Tier 1 → points** (Q-09): unchanged — consensus
  participation is still not rewarded. **Phase D (ADR-098,
  proposed, not accepted):** the definition is now written
  (consensus participation over finalized blocks only —
  proposing + precommitting count; prevotes, relay, storage
  do not) and the measurement is implemented
  (`tally_participation` in `sicash-consensus`); the
  conversion to points/rewards is a decision pack for Boss
  (D1–D5), not decided. Nothing mints, pays, or promises
  payment.
- **RPC auth** (Q-18): unchanged — see §12.7.
- **Dynamic module loading**: modules are compiled-in Rust
  code. **Phase D (ADR-099):** loading from disk now exists
  as the on-disk module store (see above) — but the node does
  not yet load a store at startup, so it is library/test use
  only for now; there is still no module marketplace.

## §14. Cross-chain bridge prototype (Phase 8)

Simulation and testnet only. No real-value bridge, no
connection to any real chain or real asset, no bridge goes live
before independent review and adversarial testing (master plan
§4 Phase 8, B6). Implemented in `sicash-core::bridge` (the
accounting, in the state machine) and `sicash-bridge` (the
orchestrator: two simulated chains, the finality gate, the
relayer stub, reconciliation).

### §14.1 Messages, records, and the ledger

A bridge message is the cross-chain event:

```
BridgeMessage: kind(u8) || src_chain_id(u64 BE)
  || dest_chain_id(u64 BE) || sender(32)
  || sender_nonce(u64 BE) || recipient(32)
  || amount(u128 BE) || src_height(u64 BE) || src_tx_hash(32)
```

`kind` is `0` = Lock (native locked on the source chain) or
`1` = Burn (wrapped burned on the source chain of the burn).
The message id is `SHA-256(b"sicash-bridge-msg-v1" || kind ||
src_chain_id || dest_chain_id || sender || sender_nonce ||
recipient || amount)` — the lock-time fields only.
`src_height` and `src_tx_hash` are filled in by the relayer
from the finalized source block and are bound by the
certificate check (§14.2), not by the id.

A lock record (`id(32) || src_chain_id(u64 BE) ||
dest_chain_id(u64 BE) || sender(32) || recipient(32) ||
amount(u128 BE) || created_epoch(u64 BE)`) and a burn record
(same shape) are stored in state as the audit trail.

The bridge ledger (`BridgeLedger`, §2.5) holds, per chain:
`locked_total` (native currently locked), `locked_cumulative`
(native ever locked), `released_total` (native ever released),
`minted_total` (wrapped currently outstanding), `locked_seen`
(locked native proven to this chain by finalized lock messages
it processed), `wrapped` balances per address, the
`processed` message-id set, and the lock/burn records.

### §14.2 Certificates: inclusion verified in-state

A mint/release transaction carries the certificate: the
message, the source block header, the Merkle inclusion proof,
and the signed source transaction. The state machine verifies,
in order:

1. The message kind matches the operation (Lock for mint,
   Burn for release) and the amount is positive.
2. The source header belongs to the message's source chain
   and height.
3. The source transaction's hash is the message's
   `src_tx_hash`.
4. The source transaction is signed under the source chain id
   (chain-bound signature, ADR-008).
5. The source transaction IS the lock/burn the message
   describes: same sender, nonce, chains, recipient, and
   amount. A forged message claiming more than the real lock
   fails here.
6. The Merkle proof (§4) places the source transaction in the
   source header's transaction root.

Merkle proofs have a canonical encoding (Phase 8, added so
they can ride in transactions): `leaf_index(u64 BE) ||
count(u32 BE) || per sibling: hash(32) || is_left(u8)`, at most
64 siblings (`MAX_MERKLE_PROOF_SIBLINGS`).

### §14.3 Finality: verified by the orchestrator AND in destination consensus (ADR-041, ADR-055)

The state machine holds no validator set for another chain, so
it cannot check that the source block is finalized. The split
is:

- **Orchestrator** (`BridgePair::verify_certificate`, before
  submitting a mint/release): the message must name this
  pair's chains in the right direction; the source block's
  finality proof must verify against the source chain's
  validator set (`verify_finality_proof` — signatures,
  membership, quorum). A block whose precommits do not reach
  quorum is refused as `Unfinalized`. The orchestrator also
  re-checks inclusion before submitting.
- **State machine (Phase 10, ADR-055 — the light client):** the
  destination state tracks the source validator set
  (`BridgeLedger.tracked_sets`, keyed by source chain id,
  committed by the state root). A mint/release carries a
  `FinalityProof` (round + precommits); the state machine
  verifies it in-state (every precommit a real Ed25519
  signature, by a set member, over a precommit for exactly
  this header; signers' power > 2/3 of the set's total;
  duplicates never double-count). A mint from an unfinalized
  block submitted DIRECTLY to the state machine is rejected —
  the orchestrator is no longer the only gate. Set updates:
  `BridgeOp::SetUpdate` (tag `0x04`) carries the new set + a
  finalized header whose state root commits it + that header's
  precommit proof, verified against the currently tracked set;
  the update must advance `as_of_height`; the first set per
  pairing is a genesis trust anchor (written at
  `BridgePair::new`, never proven by a transaction). Staleness
  bound: 100 source heights (`BRIDGE_SET_MAX_AGE_HEIGHTS`) —
  a mint from a header more than 100 heights newer than the
  tracked set's `as_of_height` is refused as
  `BridgeStaleValidatorSet`, even with a valid proof
  (fail-closed).
- **State machine:** everything in §14.2, plus replay and
  supply (§14.4).

The simulated chains (`SimChain`) finalize with real precommit
quorums (4 validators, 100 stake each, quorum 267 — three
precommits), so the proofs the prototype verifies are real
proofs, not stubs.

**Honest limits (Q-20 / B6, ADR-055):** the light client cannot
check that the claimed new set is the set the attesting
header's state root commits (needs a `next_validators_hash`
header field — follow-up). **Phase D (ADR-104, designed, NOT
implemented):** the field is specified (228 → 260 bytes, the
hash of the validator set active at `header.height + 1`,
computed from the post-block state) with a complete landing
spec, and the canonical validator-set hash
(`TrackedValidatorSet::hash()`) IS implemented; the field
itself is a BREAKING header change needing a fresh launch —
do NOT deploy it. Equivocation tracking is likewise designed
(not implemented): an equivocator's power would be excluded
from the quorum numerator only, with the threshold unchanged.
A destination that stops updating
its set is still exposed to forgery by a rotated-out set
within its 100-height window (update liveness is a relayer-
incentive problem, B6, not a verification problem — see
ADR-102's decision pack: who funds set-update delivery is
NOT decided).
Equivocation is not tracked by the light client (a precommit
quorum is counted as-is). The bridge stays simulation/testnet-
only: no real value moves before independent review.

### §14.4 Supply invariant and reconciliation (ADR-041)

The invariant, enforced by `BridgeLedger::check_invariant` at
the end of every bridge transition:

1. `minted_total <= locked_seen` — wrapped outstanding never
   exceeds the locked native proven to back it.
2. `released_total <= locked_cumulative` — native released
   never exceeds native ever locked.
3. `locked_total == locked_cumulative - released_total`.
4. `sum(wrapped) == minted_total`.

`BridgePair::reconcile` reports the cross-chain books: the six
conservation checks above (with `locked_seen <=
locked_cumulative` and `minted + released <=
locked_cumulative` added across the pair) plus both chains'
state invariants. A drift is a visible failed check.

### §14.5 Relayer stub (ADR-042; fee mechanism ADR-102, fraud handling ADR-103, Phase D)

The relayer (`sicash-bridge::Relayer`) is a deterministic
in-process queue with a delivery mode (FIFO, LIFO, duplicate
each). No network, no clock. What it models is the relayer's
power over delivery — order and repetition — and the
accounting survives all of it (replay rejected, out-of-order
delivery harmless, interleaved mint/release balanced). What
it does not model: withholding (safe but illiquid — the lock
stays locked), liveness, fraud proofs, recovery. Those stay
under B6. **Phase D (ADR-102):** the fee MECHANISM is decided
for the simulation — sender-pays, quoted at lock/burn time,
fixed per message (`flat + amount * bps / 10_000`, capped),
escrowed in native as ordinary transfers, paid on first
delivery only, reclaimable after 100 heights with no delivery;
withholding earns nothing (priced out, not punished);
liveness is a race (first valid delivery wins the fee). The
policy defaults to zero; fee VALUES are a decision pack for
Boss, not decided. The multi-relayer race is not modelled
(one relayer identity in the simulation). **Phase D
(ADR-103):** fraud handling is decided for the simulation —
the rejected certificate IS the evidence (fraud log,
independently re-checkable); a replay is NOT fraud; a halt
refusal is NOT fraud; halt is an operator circuit breaker
gating delivery only (locks, burns, set updates keep
working); halt is an operator judgment call, never automatic
on first fraud; the recovery drill is specified (halt →
diagnose → refresh/rotate the set if indicated → resume →
drain the backlog in order → post-mortem). In-state fraud
evidence, halt authority, and bridge-fault slashing are a
decision pack for Boss, not decided.

### §14.6 What Phase 8 does NOT solve (honest status)

- **In-consensus finality verification** (Q-20): see §14.3.
  The finality gate lives in the orchestrator.
- **Relayer incentives, fraud handling, recovery** (B6):
  the relayer is a stub; there is no fee, no slashing, no
  fraud proof, and no recovery procedure for a halted bridge.
  **Phase D (ADR-102/103):** the fee mechanism and the fraud
  handling / recovery mechanism are decided for the
  simulation (see §14.5). Fee values, set-update funding,
  in-state fraud evidence, halt authority, and bridge-fault
  slashing are decision packs for Boss, not decided. The
  multi-relayer race is not modelled.
- **Real-chain integrations:** no Ethereum, BNB Chain, or
  Solana integration exists — only two simulated SICASH
  chains. Researching those integrations is Phase 8 work in
  the plan's wording and is NOT done here; the prototype
  proves the accounting, not any real chain's finality or
  light-client protocol.
- **Per-lock release linkage:** accounting is aggregate
  (totals), not per-lock. A release is proven by a burn
  message, not by naming the lock it spends.
- **Validator-set changes across the bridge:** the simulated
  chains have fixed validator sets (testnet model). A
  production bridge must track the source chain's validator
  set as it changes — part of Q-20.

## §15. Public testnet (Phase 9)

Readiness for a public testnet: anyone may run a node — agents
included — with public docs, a faucet, and a health endpoint.
The testnet itself is **not launched by this phase**: where
its bootstrap node lives is an open decision (Q-21), and no
public infrastructure was opened, no VPS provisioned, and
nothing spent. This section specifies what is ready and what
is deliberately not done.

### §15.1 Chain identity and genesis (ADR-047)

- Chain id `0x5349434153480002`
  (`PUBLIC_TESTNET_CHAIN_ID`), decimal 6001401926297059330
  (§1). Distinct from the local dev chain (`...0001`) by
  construction; signatures are chain-bound (§2.2.1), so no
  transaction, vote, or Hello signature verifies on the
  wrong chain.
- The launch genesis is produced by
  `scripts/make-public-genesis.sh` from the real bootstrap
  validators' public keys and the faucet address, and is
  validated by a temporary `sicash-node init` (the file must
  match the config chain id and must build a state).
  The template is `docs/testnet/genesis-public-testnet.txt`.
- The initial validator set is **temporary**, labelled as
  such in the genesis file. It starts the testnet; it is not
  a founder set and confers no permanent privilege. Any
  validator may join later by bonding; the fair-launch
  bootstrap (B1) must still be solved before mainnet, not
  before testnet (ADR-002).
- Testnet tokens are worthless by design. The genesis funds
  the validators (1,000,000 each by default) and the faucet
  account (1,000,000 by default). There is no founder
  allocation, no mint, and no mainnet issuance.

### §15.2 Joining (docs/testnet/JOIN.md)

- Build from source (`cargo build --bin sicash-node`,
  Rust 1.100.0); `init --datadir <path> --chain-id
  6001401926297059330 --genesis <launch-genesis>`; edit
  `config.toml` (`listen_addr`, `bootstrap` from the
  published `bootstrap.txt`, loopback-only `rpc_addr`);
  `run` (optionally `--agent`).
- Bootstrap addresses are starting points only (ADR-016).
  Peers learned by exchange persist in `peers.txt`; a node
  keeps working after its bootstrap sources disappear
  (tested in the local testnet, Phase 3).
- NAT: forward TCP 9333, or run as a leaf (dial out only).
  Tailscale is an option when the operator and the bootstrap
  share a tailnet: dial the bootstrap's Tailscale IP, listen
  on your own (JOIN.md §7). The transport is plain TCP with
  signed Hellos either way; Tailscale adds the tunnel, it
  is not required for correctness.
- Becoming a validator means bonding stake; the bond takes
  effect at the next height boundary (ADR-014) and voting
  power is bonded stake only. **No `bond` CLI command exists
  yet** — bonding is possible through the state machine and
  the sim harness, but the operator CLI for it is Phase 10
  work. The launch operator should expect to help the first
  external validators bond, or include their pubkeys in the
  launch genesis.

### §15.3 Faucet (ADR-046)

- The faucet is a CLI command (`sicash-node faucet`), not a
  service and not a protocol feature. It signs an ordinary
  `Transfer` from a dedicated faucet key (generated by
  `init --faucet`, separate from the node and agent keys)
  through the node's RPC — the same path any operator uses.
  There is no faucet transaction type and no privileged
  account: the faucet account is funded in the genesis, and
  when its balance runs out the faucet stops until the next
  genesis.
- Rate limits, enforced locally in `faucet-state.txt`
  (not on-chain — the chain cannot tell a drip from any
  other transfer, and faucet policy must not become a
  protocol rule): at most 1,000 TEST per drip, one drip per
  address per 24 h, at most 100,000 TEST per UTC day across
  all recipients. A drip is recorded only after the mempool
  accepts the transfer.
- One faucet operator, one state file: the limits are
  per-operator, not global. Running two faucets against the
  same account would double the effective limits — do not
  do it without recording that the limits are per-operator.

### §15.4 Health and monitoring (ADR-048)

- RPC method `health` (§12.3): chain id, height, state
  root, epoch, peers, mempool size, uptime, seconds since
  the last finalized block, and `healthy` (true when a block
  finalized within the last 120 s). `status.json` in the data
  directory carries height, state root, peers, and uptime
  for file-based polling.
- The 120 s threshold is a monitoring convention, not a
  consensus rule: no node behaviour changes at 120 s.
  `healthy` is a local liveness observation — it does not
  mean the node is a validator, is earning, or is on the
  canonical chain. Cross-check height and state root with
  other operators; a state-root disagreement at equal height
  is a stop-and-investigate event (MONITORING.md).
- The monitoring checklist (docs/testnet/MONITORING.md)
  defines the daily pass and the alert thresholds (stall,
  partition, divergence, mempool growth, faucet balance,
  disk).

### §15.5 Gating decisions (Q-17, Q-18, Q-19, Q-20)

Decided in this phase (ADRs 043–045; see DECISIONS.md and
OPEN_QUESTIONS.md for the full reasoning):

- **Q-17 (transport encryption/auth):** implemented the
  cheap half — signed Hellos (ADR-043), so a peer cannot
  claim a PeerId it does not hold the key for. Encryption
  of the gossip itself is **deferred to Phase 10** with
  mitigations documented: message-layer signatures already
  prevent forgery; eclipse risk is mitigated by multiple
  independent bootstraps + remembered peers; operators
  should run validators behind a firewall with only the
  P2P port open, or over a VPN/Tailscale overlay.
- **Q-18 (RPC auth):** **kept loopback-only** (ADR-044).
  A bearer token was rejected (anyone who can read the
  token file can usually read the key files, so the gain is
  small); the Unix-socket option is the Phase 10
  follow-up. The RPC never signs and never sees a key, so
  the blast radius of an unauthorized local caller is
  submitting transactions and reading state — not spending.
- **Q-19 (untrusted-code sandboxing):** third-party modules
  are **not accepted** on the public testnet. Only the
  builtin adapters are consensus-visible (ADR-037
  promotion rule: a module becomes consensus-visible only
  by code change + ADR). Wasm/process isolation is Phase 10
  research.
- **Q-20 (in-consensus bridge finality):** the bridge stays
  **simulation/testnet-only** (ADR-045). No bridge to any
  real chain runs on this testnet; the relayer is a stub
  with no incentives. A light client in destination
  consensus is required before any real value moves.

### §15.6 What Phase 9 does NOT do (honest status)

- **No public infrastructure is opened.** No VPS, no
  domain, no port opened by the implementation. The
  bootstrap node location is undecided (Q-21).
- **No `bond` CLI command** (see §15.2).
- **No transport encryption** (see §15.5).
- **No RPC authentication beyond loopback-only** (see §15.5).
- **No third-party modules, no real-value bridge** (see §15.5).
- **No evidence-log or bucket pruning** (Q-16(b)): the
  evidence log grows unboundedly; watch disk.
- **No mainnet.** B1, B2, B4, and B5 still gate mainnet
  issuance. The testnet exercises the code; it does not
  pre-distribute mainnet value.

### §15.7 What Phase 10 changed (2026-11-28)

Several §15.6 items are no longer true after Phase 10
(ADRs 049–056; see DECISIONS.md and OPEN_QUESTIONS.md):

- **Transport encryption: DONE (Q-17, ADR-049).** Mutual TLS;
  no plaintext fallback (a deliberate wire break — the live
  bootstrap at 147.5.119.52:9333 still runs the pre-Phase-10
  plain-TCP binary and cannot be dialed by a TLS node until it
  is redeployed; it was not touched in Phase 10).
- **`bond` CLI: DONE (ADR-051).** `sicash-node bond` submits a
  `Bond` transaction (tag `0x03`); the validator joins the set
  at the next finalized height.
- **RPC Unix socket: DONE as an option (Q-18, ADR-050).**
  Loopback TCP stays the default; `--rpc-socket` / `rpc_socket`
  binds a 0600 Unix socket instead. No token file.
- **Evidence pruning: DONE (Q-16(b), ADR-052).** Applied
  evidence older than 100 heights is pruned locally; unapplied
  evidence is never dropped. The per-epoch point buckets are
  still unpruned (a consensus change, out of scope).
- **Bridge light client: DONE as a mechanism (Q-20, ADR-055).**
  Finality is now verified in destination consensus. The bridge
  still stays simulation/testnet-only — no real value moves
  before relayer incentives + independent review (B6).
- **Module isolation: mechanism DONE, gate NOT met (Q-19,
  ADR-054).** One worker process per foreign-module call, with
  external timeout + RSS enforcement. Third-party modules are
  still NOT accepted (no code-loading story, no filesystem
  sandbox yet).
- **Immutable core / recovery: DECIDED (B3, ADR-056).**
  `PROTOCOL_VERSION = 1` in the block header (first field,
  156 bytes) and in the Hello; recovery is a community-
  coordinated fork, no upgrade key.
- **Bootstrap location: DECIDED (Q-21).** Oracle Cloud Always
  Free E2.1.Micro, Toronto, `sicash-bootstrap`, public IP
  147.5.119.52 — LIVE since 28/11 ~18:42.
- **Still open after Phase 10:** Q-09 (RPC/agent permissions
  model), Q-19's two remaining gate items, the bridge light-
  client follow-ups (no `next_validators_hash` header field,
  equivocation not tracked), per-epoch bucket pruning, and
  the finality-delay design (Q-15). No mainnet.

## §16. Phase 12 — PoW bootstrap, block-based epochs, issuance (decided; implementation landing)

Added 2026-11-30 (Phase 12). This section records the
mainnet rules Boss decided on 2026-11-29 (ADR-061–064,
ADR-066–080). The rules are DECIDED; the implementation
landed in Phase 12 (ADR-082–088) except for the items
marked "not yet implemented" below — above all, PoW block
production and the live transition (the mining-mode state
machine), and the PoW block reward amount/source. No
mainnet exists. The current chains (local dev, public
testnet) do not run these rules: their genesis files
carry no `param` lines (defaults apply at parse time only)
and their blocks are BFT-finalized, not PoW-mined.

### §16.1 RandomX PoW (ADR-061)

- **Algorithm:** RandomX is the PoW algorithm for the
  bootstrap phase. Proven in production (Monero since
  2019); CPU-friendly by design; the Antminer X5 ASIC
  (RISC-V, in effect a small CPU) is only ~2–3× a good
  Ryzen; GPUs are held to ~1,000–4,000 H/s. The trade-off
  Boss accepts: the weak-vs-strong CPU gap is ~52×.
  ChainLat is parked as research (spec, prototype, and
  both measurement reports remain in
  `research_notes/pow-latency-20261120/`).
- **"Ported from Bitcoin"** means the Bitcoin
  codebase/framework with the PoW hash function swapped to
  RandomX — NOT SHA-256d (ADR-061).
- **Implemented (Phase 12, ADR-087):** `crates/sicash-pow/`
  (`randomx-rs` 1.6.0, tari-project; the C++ RandomX is
  vendored in that package). Light miner/verifier
  (cache-only) and full miner (~2.1 GiB dataset); seed
  epochs of 2,048 blocks (PROVISIONAL — must be confirmed
  before mainnet); seed = SHA-256
  (`"sicash-randomx-seed/v1" || epoch_le`); big-endian
  `hash < target`. The `mine` CLI is a demo (§12.4): one
  solution for a candidate header at tip+1, verified,
  never submitted.
- **Build requirements:** cmake 3.28.3 and g++ 13.3.0
  (present on the dev VM). If either is missing, the
  `sicash-pow` build fails with the toolchain error — the
  item is BLOCKED, never substituted.
- **Not yet implemented:** PoW block production in the node
  (the mining-mode state machine). No block is ever mined by
  a node; the DAA (§16.2) and the transition (§16.6) never
  run on a live chain.

### §16.2 Block target and difficulty adjustment (ADR-062)

- **Block target T = 60 s** for the PoW bootstrap phase.
  The PoW phase produces 1,440 blocks/day.
- **DAA: F=600 s + ASERT-20m** (ASERT with a 20-minute
  halflife, i.e. halflife = 2×F, satisfying the DAA spec
  v1.0 hard rule), fallback **F=600 s + LWMA-MTP**.
  Genesis difficulty D = 1, ASERT absolute anchor at
  genesis (per DAA spec v1.0,
  `research_notes/daa-spec-20261119/spec-daa-hoan-chinh.md`).
  The DAA is algorithm-agnostic (block timing, not the hash
  function) and stands unchanged from the RandomX choice.
- **Implemented (Phase 12, ADR-084):**
  `crates/sicash-core/src/block_daa.rs` — ASERT (Q64.64,
  integer-only, absolute anchor at genesis, no floor at
  D=1) and LWMA (window 60, solve-time clamp [1 s, 6·T],
  LWMA-2 weights, 4x clamp), plus
  `target_from_difficulty` (power-of-two target; the
  exact-division target is a future refinement). 14 tests.
  Open, not decided: the D=1 floor question and the
  fallback trigger (when LWMA replaces ASERT).
- **Not wired to live production:** no PoW blocks are
  produced yet, so the DAA never runs on a live chain. The
  Phase 5 difficulty rule (§11.1, epoch retarget over the
  puzzle solution rate) is the VCR task-difficulty rule,
  not the PoW block DAA — the two must not be confused.
- The 60 s target applies to the PoW bootstrap phase. The
  PoS phase's block time is a separate decision (the BFT
  consensus already produces blocks on demand in the
  current implementation).

### §16.3 Block-based epochs (ADR-067/068)

- **Epoch trigger: block-based.** Epochs advance every N
  blocks (deterministic, height-derived — no wall clock).
- **Epoch length N = 1,440 blocks = 1 day** (at 60 s/block).
  Real-world lengths: dispute window 2 days, settlement
  3 days, evidence window 2 days, unbonding 2 days, B2
  bootstrap 4 days. The reward pool is a DAILY number.
- **Implemented (Phase 12, ADR-088):** the epoch is a
  function of height, and the state advances to a block's
  epoch when the block is built or applied:
  `State::advance_to_height` (via `State::apply_block`,
  on its scratch, atomically with the block) and every
  block builder (`RealNode::build_block`,
  `SimNode::build_block`, the bridge's `build_block_at`)
  advance their scratch the same way before computing the
  header's state root — so the proposer and every validator
  compute the same root. The epoch length is a `State`
  genesis parameter (`epoch_length_blocks`, decided 1,440),
  committed to by the state root. A test genesis may set a
  shorter epoch length (a test-only chain, §16.8).
  Settlement of epoch e happens inside `advance_epoch`
  when the chain reaches e+3 (§16.5). (An earlier
  integration put the advance in `apply_block_and_advance`
  instead — the Phase 12 testnet caught the split at
  height 20 and it was moved; see ADR-088 amendment.)
- If block time drifts from 60 s, epoch duration drifts
  with it (epochs are counted in blocks, not seconds).

### §16.4 Emission: Bitcoin-style halving (ADR-069/070/071)

- **Schedule:** the per-epoch reward pool halves at a fixed
  interval (in epochs).
- **Halving interval: 730 epochs = 2 years.**
- **Supply cap: 21,000,000; initial pool: 14,384/day.**
  Integer halving with floor division, like Bitcoin: the
  actual total converges to **20,996,990 over 14 eras**,
  just under the cap. First era issues 10,500,320.
  Pool by era (era = epoch / 730): era 0: 14,384/day;
  era 1: 7,192; era 2: 3,596; era 13: 1; era 14+: 0.
  Total = 2 × initial pool × interval in the infinite
  limit; the cap is an asymptote, not an exact sum.
- The scheduled pool for an epoch is a pure function of
  the epoch (`GenesisParams::scheduled_pool_for_epoch`):
  `initial_pool >> (epoch / 730)`.

### §16.5 Payout paths — PoW vs point rewards (ADR-064/066)

Two layers, with different payout rules. The coherent
statement is `docs/phase12/payout-statement.md` (Phase 12),
which states the same rules as this section:

- **PoW layer (ADR-064):** a miner's block rewards are
  credited as BONDED stake, not as a spendable balance.
  The miner becomes an active validator once auto-bonded
  stake reaches the minimum bond (1,000, ADR-080). No
  explicit bond transaction is required. The existing
  explicit `bond` (§5.4) stays available and also counts
  toward S. (Note the two thresholds differ: "active
  validator at 1,000" is the minimum-bond crossing
  `credit_block_reward` reports, while voting-set
  admission is ANY positive bonded stake —
  `ValidatorSet::from_state` admits a record with bonded
  stake 5, so a miner joins the voting set with power 5
  after its first block. See ADR-093.)
- **Point layer (ADR-066, B2 rule):** burn is suspended for
  the first N epochs, where **N = DISPUTE_WINDOW_EPOCHS
  + 2** (N = 4 under the decided values) — the length is a
  rule, not a hardcoded 4. Settled point rewards credit the
  SPENDABLE balance. From epoch N, burn is required for all
  miners. The first miner (zero balance) earns in epoch 0
  and can pay burn from epoch 4, when epoch-0 rewards have
  settled and become spendable.
- **Settlement (ADR-076):** dispute window 2 epochs;
  rewards of epoch e settle at e+3 (3 days).
- **Implemented (Phase 12, ADR-082/088):**
  `State::credit_block_reward` (bonded-only, reports
  crossing the minimum bond); settlement computed
  on-the-fly in `advance_epoch` from the point buckets
  (floor pro-rata + leftover to the lowest addresses,
  ADR-082); the burn charge at claim verification
  (500/solution from epoch 4, capped by the claimant's
  spendable balance). The state's emission parameters
  (`halving_interval_epochs`, `initial_pool_per_epoch`)
  come from the genesis (§16.8).
- **Implemented (Phase 13, ADR-089/090/092/094):** the
  PoW block reward AMOUNT and source are DECIDED (ADR-089,
  Boss 2026-11-30): **5 SICASH/block from the daily pool,
  PoW phase only, stopping at the transition.** The mining
  loop wires it: `State::block_reward_for_height` returns 5
  for a PoW block and 0 for a PoS block (called after
  `evaluate_transition_for_height`), and `credit_block_reward`
  is called with that amount on every block the node
  applies/builds. The per-epoch split is derived, not
  stored: the point pool for epoch `e` is `daily_pool(e) −
  5 × pow_blocks_in_epoch(e)` (saturating at 0), then
  distributed as in Phase 12 (ADR-082). A full PoW epoch
  splits 7,200 to miners + 7,184 to points; total PoW
  issuance is bounded at 5 × 43,200 = 216,000. Issuance now
  exists on a chain running the Phase 13 binary — but only
  on a FRESH launch (the header change, ADR-091, makes the
  live Part C chain incompatible; it is untouched).
  Zero-reward reorder (ADR-092, W1): a zero reward is a
  no-op in `credit_block_reward` BEFORE pubkey validation,
  so a PoS block (reward 0) with a zero `proposer_pubkey`
  applies. Supply-reconcile evidence (Phase 13 testnet):
  the script asserts the reconcile excess equals
  `settled_mints + block_rewards_total` exactly (57,536 ==
  57,476 + 60 in the passing run); a cumulative-issuance
  ledger in state remains the follow-up (open item).

### §16.6 Transition trigger (ADR-063/080)

- **Hybrid trigger:** the transition fires on the EARLIER
  of (a) total bonded stake reaching threshold **S =
  100,000 SICASH**, or (b) block height **H = 43,200
  blocks (30 days)**. The height is the fallback: if S is
  never reached, the transition still happens at H.
- **Minimum bond: 1,000 SICASH. Initial-set cap: 100
  validators.**
- The threshold is measured in BONDED stake (auto-bonded
  PoW rewards count toward S, ADR-064 — so S is driven by
  cumulative mining progress, not deliberate bonding; H
  remains the hard fallback). The trigger is evaluated
  on-chain (bonded-stake total + block height), so all
  nodes agree on the trigger block. No wall-clock time is
  involved.
- **Implemented (Phase 12, ADR-085):**
  `crates/sicash-consensus/src/transition.rs` — pure
  evaluation: one-way latch, Stake precedence when both
  halves fire, top-100 by bonded stake with address
  tie-break, Bonded-only admission. 10 tests. The RPC
  `node_status` carries `bonded_stake_total`, and the CLI
  (`status`, §12.4) evaluates both halves of the trigger.
- **Implemented (Phase 13, ADR-090/093):** the transition
  state machine now exists. `State` carries
  `transition_height: Option<u64>` (the first PoS height;
  `None` = not transitioned yet), encoded as `u64`
  (`u64::MAX` = None) appended at the end of the state
  encoding and committed to by the state root. The trigger
  is evaluated from the PRE-block state at the start of
  applying/building a block at height `h`
  (`State::evaluate_transition_for_height`, called by both
  `apply_block` and `build_block`): a block whose own
  reward or Bond tx pushes bonded over S does NOT itself
  trigger the transition — the NEXT height does, and the
  crossing block is the last PoW block. One-way latch:
  once set, `transition_height` is never cleared. The
  engine applies the PoW proposal rule in PoW mode (any
  proposer with a valid PoW solution; designated-proposer
  check skipped) and the unchanged designated-proposer
  rule in PoS mode, and selects the capped top-100 set at
  EVERY height `>= transition_height`
  (`validator_set_for_height` — the contract's literal
  rule; identical to `from_state` while at most 100
  validators are bonded). Mode is one derivation shared by
  engine, node and core: `Engine::mode_for_height` uses
  the STATE's thresholds via
  `evaluate_transition_from_thresholds` (ADR-090). Mode
  derives from replayed
  state on restart — no separate persistence file. Open,
  not decided: cap persistence after the transition (past
  100 bonded validators), and
  auto-bonded unbonding terms (Phase 13 assumes default
  (a) — see DECISIONS.md, ASSUMPTION, not a decision).
- The "too few bonds at the transition" case is NOT solved
  by this decision — it belongs to the activation rules
  (ADR-063): if at height H there are too few bonded
  validators, the activation rules decide what happens
  (delay, start with fewer, extend PoW). Still open.

### §16.7 Burn, windows, minimum work, concentration, verifier share (ADR-072–079)

- **Burn purpose: anti-spam** (ADR-072) — a small burn,
  just enough to deter; NOT a supply sink. Rate is a flat
  per-solution amount, not a % of the pool.
- **Burn rate: 500 per solution, flat** (ADR-073) —
  overrides the proposal's recommended 100. Consequence:
  the crossover (reward/point < burn) moves from era 4
  (~8 years, burn 100) to era 2 (~4 years, burn 500) —
  era 1: 719.2 > 500; era 2: 359.6 < 500. Era 2 net at
  target rate is −1,404/epoch. Self-balancing still
  applies (fewer solutions → higher reward/point), but the
  equilibrium solution rate falls further.
- **Minimum work: sim values kept** (ADR-074) — floor 8
  bits, cap 128 bits, target 10 solutions/epoch, max 4x
  retarget per epoch (ADR-025/026).
- **Concentration: no per-operator limit** (ADR-075) —
  accepted as Bitcoin accepts mining concentration.
  Self-solving is legitimate work (ADR-021).
- **Verifier share: 0%** (ADR-077) — verifiers are not
  paid separately. Verification is cheap by design
  (~1 ms); consensus already enforces it. Revisit if B4
  measures verification as actually expensive.
- **Evidence window: 2 epochs = 2 days** (ADR-078),
  matching the dispute window.
- **Unbonding delay: 2 epochs = 2 days** (ADR-079),
  consistent with the other epoch-counted delays.
- **B5 is COMPLETE** — all B5 parameters decided
  (ADR-073–079); B1 parameters decided (ADR-080).

### §16.8 Genesis parameters (ADR-081)

- The genesis file records the §16.3–§16.7 parameters as
  `param <name> <value>` lines
  (`sicash-node/src/genesis.rs`, `GenesisParams`):
  epoch-length-blocks 1440, initial-pool-per-epoch 14384,
  halving-interval-epochs 730, minimum-bond 1000,
  transition-stake-threshold 100000, transition-height
  43200, validator-cap 100, burn-per-solution 500,
  dispute-window-epochs 2, evidence-window-epochs 2,
  unbonding-delay-epochs 2. A missing line defaults to
  the decided value; an unknown name, a bad value, or a
  duplicate is a parse error.
- The chain id is always a genesis input, never hardcoded:
  genesis generation takes it as a parameter
  (`render_genesis(chain_id, ...)`). The fresh-launch chain
  id is a Boss decision; no value for it is recorded here.
  The previously proposed value (suffix `0x03`) is NOT
  adopted by this section — it is not Boss-decided.
- **Applied (Phase 12, ADR-088):** the parameters are now
  consumed, not just recorded. `TestnetGenesis` retains
  `params`; the state's three genesis parameters
  (`halving_interval_epochs`, `initial_pool_per_epoch`,
  `epoch_length_blocks`) come from the genesis (committed
  to by the state root) — the epoch length drives
  `advance_to_height`, so the proposer and every validator
  advance on the same schedule. The other parameters
  (minimum bond, S, H, cap, burn, windows) remain
  compile-time constants in the state machine — the params
  mechanism covers only the values the settlement path and
  the epoch driver need. A genesis file with non-decided
  params is a test-only chain.

### §16.9 Slashed total (ADR-060) and issued total (Phase D, ADR-105)

- **Decided (Phase 11), IMPLEMENTED (Phase 12, ADR-086).**
  A cumulative `slashed_total: Amount` joins `State`
  (alongside the burn ledgers), incremented by exactly the
  slashed amount in both `slash_validator` and
  `slash_unbonding`, and committed to by the state root.
  The supply equation gains one term: `genesis_total =
  balances + bonded + unbonding + burns + bridge_locked +
  slashed_total`. The field is appended at the end of the
  `State` encoding (16 bytes, u128 BE, after the bridge
  ledger); two emission-parameter fields were appended
  after it in the same integration (ADR-088).
- This is a state-encoding / state-root change: it lands
  with the next genesis / protocol version, like any
  state-shape change. It must NOT be back-filled by
  guessing. **Follow-ups DONE in Phase D (ADR-105):** the
  §2.5 encoding spec for the field (and the full tail from
  `slashed_total` onward), the `supply-reconcile.sh`
  `--slashed` flag (the script now reads `slashed_total`
  and `issued_total` from the node's `node_status` RPC;
  `--slashed` is an explicit override only), and the
  `supply_reconcile.rs` test extension. The equation now
  closes as-is with the cumulative-issuance ledger:
  `genesis_total + issued_total = balances + bonded +
  unbonding + burns + bridge_locked + slashed_total`
  (§2.5). `issued_total` is a second cumulative ledger in
  `State` (u128, appended LAST in the encoding, after the
  transition fields), incremented by exactly the credited
  amount in `credit_block_reward` and
  `settle_epoch_rewards`, and committed to by the state
  root. It counts what was actually credited, never the
  scheduled pool.
