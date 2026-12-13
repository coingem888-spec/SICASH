//! Cross-chain bridge accounting (Phase 8, ADR-040/ADR-041).
//!
//! Simulation/testnet only. No real-value bridge, no connection to
//! any real chain or real asset. A bridge moves value between two
//! simulated SICASH chains: native SICASH is **locked** on the
//! source chain and **wrapped** SICASH is minted on the destination
//! chain; burning the wrapped token releases the locked native.
//!
//! What this module is and is not:
//!
//! - It IS the accounting: lock/mint/burn/release transitions on
//!   the state machine, the bridge ledger committed to by the
//!   state root, the supply invariant (`minted <= locked`), and
//!   replay protection (one message id applies once, ever).
//! - It IS the inclusion check: a mint/release transaction carries
//!   the source block header, the source lock/burn transaction,
//!   and its Merkle inclusion proof, and the state machine
//!   verifies that the transaction is really in that block and
//!   that its fields match the message. A forged message (an
//!   amount larger than the real lock) cannot pass, because the
//!   proof binds the message to the signed source transaction.
//! - It IS finality verification (Phase 10, ADR-055, Q-20):
//!   a mint/release transaction carries a finality proof — the
//!   source block's precommits — and the state machine verifies
//!   it against the source chain's validator set, which the
//!   destination tracks in its bridge ledger (`tracked_sets`).
//!   The set is updated by `SetUpdate` transactions, each proven
//!   by a finality proof against the previously tracked set, and
//!   a mint from a block newer than the tracked set's staleness
//!   bound is refused. The orchestrator (`sicash-bridge`) runs
//!   the same verification before submitting, so both layers
//!   agree; neither trusts the other. A mint for an unfinalized
//!   lock is refused in-state even when submitted directly,
//!   bypassing the orchestrator.
//! - It is NOT a relayer. The relayer is a deterministic
//!   in-process stub in `sicash-bridge` (ADR-042): no network.
//!   The fee path, the fraud log, and the operator halt now
//!   exist in the simulation (`BridgePair`, Phase D, W6 — the
//!   locker escrows a fee, the first delivery pays the relayer,
//!   rejected certificates are logged, delivery can be halted
//!   and resumed). What remains B6 work beyond this phase is the
//!   production side: a multi-relayer race, slashing for bridge
//!   faults, and a recovery procedure with real governance.
//!
//! Wrapped tokens are a separate ledger (`BridgeLedger::wrapped`):
//! they are NOT native balances, they never enter the native
//! supply accounting, and burning wrapped is NOT a mining burn —
//! the bridge burn ledger (`BurnLedgers::bridge`) is untouched by
//! wrapped burns, and native burns are untouched by the bridge
//! (master plan §2.5: bridge burn is never mining burn).
//!
//! Message ids follow the claim-id pattern (ADR-019/ADR-022):
//! `SHA-256(b"sicash-bridge-msg-v1" || kind || src_chain_id ||
//! dest_chain_id || sender || sender_nonce || recipient ||
//! amount)`. The sender nonce makes the id unique per lock/burn
//! transaction; the chain ids keep ids distinct across chains.
//! `src_height` and `src_tx_hash` are filled in by the relayer
//! when the certificate is built from the finalized source block
//! — they are NOT part of the id (the height is unknown at lock
//! time) — but the state machine binds them: the header's chain
//! id and height must match the message, and the source
//! transaction's hash must match `src_tx_hash`.

use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signer, SigningKey, Verifier};

use crate::encoding::{put_fixed, put_u128, put_u32, put_u64, put_u8, DecodeError, Reader};
use crate::hash::{sha256_multi, to_hex};
use crate::merkle::MerkleProof;
use crate::state::StateError;
use crate::types::{Address, Amount, BlockHeader, Hash, SignedTransaction};

/// Domain separator for validator-set hashes.
pub const VALIDATOR_SET_HASH_DOMAIN: &[u8] = b"sicash-validators-v1";

/// Domain separator for bridge message ids.
pub const BRIDGE_MESSAGE_DOMAIN: &[u8] = b"sicash-bridge-msg-v1";

/// Maximum age, in source-chain heights, of a tracked validator
/// set that may still authorize a mint or release (Q-20,
/// ADR-055). A mint/release from a source block more than this
/// many heights newer than the tracked set's `as_of_height` is
/// refused: the destination must first learn the source chain's
/// current set through a `SetUpdate`. The value is a testnet
/// policy constant, not a mainnet value: honest relaying lands
/// a mint a few heights after the lock, so 100 is two orders of
/// magnitude above normal relay delay and still far below any
/// horizon on which a rotated-out validator set could be
/// mistaken for the live one. Before any production bridge it
/// must be re-derived from the source chain's validator
/// rotation cadence and unbonding period.
pub const BRIDGE_SET_MAX_AGE_HEIGHTS: u64 = 100;

/// Domain separator for the set-update record hash (the receipt
/// hash of a `SetUpdate` transaction).
pub const BRIDGE_SET_UPDATE_DOMAIN: &[u8] = b"sicash-bridge-set-update-v1";

/// Domain separator for set-update attestation signatures
/// (audit fix E-09): the bytes a currently tracked validator
/// signs to attest that `new_set` is the source chain's
/// validator set as of the attesting header.
pub const SET_UPDATE_ATTESTATION_DOMAIN: &[u8] = b"sicash-set-update-v1";

/// Encoded size of one [`TrackedValidator`]:
/// `address(32) || public_key(32) || power(16)`. Decode uses it
/// to bound a declared validator count by the remaining input
/// before allocating (audit fix E-02).
pub const TRACKED_VALIDATOR_LEN: usize = 32 + 32 + 16;

/// Encoded size of one [`LightPrecommit`]:
/// `voter(32) || public_key(32) || signature(64)`. Decode uses
/// it to bound a declared precommit count by the remaining
/// input before allocating (audit fix E-02).
pub const LIGHT_PRECOMMIT_LEN: usize = 32 + 32 + 64;

/// What a bridge message carries: a lock of native on the source
/// chain, or a burn of wrapped on the source chain (of the burn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeMessageKind {
    /// Native locked on the source chain; mints wrapped on the
    /// destination chain.
    Lock = 0,
    /// Wrapped burned on the source chain (of the burn); releases
    /// locked native on the destination chain.
    Burn = 1,
}

impl BridgeMessageKind {
    pub fn tag(self) -> u8 {
        self as u8
    }

    pub fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            0 => Ok(BridgeMessageKind::Lock),
            1 => Ok(BridgeMessageKind::Burn),
            _ => Err(DecodeError::InvalidValue("unknown bridge message kind tag")),
        }
    }
}

/// A bridge message: the cross-chain event, as carried by a
/// mint/release transaction and proven by the certificate
/// (source block header + source transaction + Merkle inclusion
/// proof) that accompanies it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeMessage {
    /// Lock (native locked) or Burn (wrapped burned).
    pub kind: BridgeMessageKind,
    /// Chain the lock/burn happened on.
    pub src_chain_id: u64,
    /// Chain the mint/release happens on.
    pub dest_chain_id: u64,
    /// Who locked the native / burned the wrapped.
    pub sender: Address,
    /// The sender's transaction nonce at lock/burn time. Part of
    /// the id: the same sender can lock repeatedly, each lock a
    /// distinct message.
    pub sender_nonce: u64,
    /// Who receives the wrapped (mint) / the released native.
    pub recipient: Address,
    /// Amount locked / burned, and therefore minted / released.
    pub amount: Amount,
    /// Height of the source block the lock/burn finalized in.
    /// Filled in by the relayer; bound by the certificate check
    /// (the header's height must match).
    pub src_height: u64,
    /// Hash of the signed lock/burn transaction on the source
    /// chain. Filled in by the relayer; bound by the certificate
    /// check (the transaction's hash must match).
    pub src_tx_hash: Hash,
}

impl BridgeMessage {
    /// The message id: SHA-256 over the domain separator and the
    /// lock-time fields. Deterministic: the same lock transaction
    /// always yields the same id on every node, so a replay is a
    /// deterministic duplicate.
    pub fn derive_id(
        kind: BridgeMessageKind,
        src_chain_id: u64,
        dest_chain_id: u64,
        sender: &Address,
        sender_nonce: u64,
        recipient: &Address,
        amount: Amount,
    ) -> Hash {
        let mut src = [0u8; 8];
        src.copy_from_slice(&src_chain_id.to_be_bytes());
        let mut dest = [0u8; 8];
        dest.copy_from_slice(&dest_chain_id.to_be_bytes());
        let mut nonce = [0u8; 8];
        nonce.copy_from_slice(&sender_nonce.to_be_bytes());
        let mut amt = [0u8; 16];
        amt.copy_from_slice(&amount.0.to_be_bytes());
        Hash(sha256_multi(&[
            BRIDGE_MESSAGE_DOMAIN,
            &[kind.tag()],
            &src,
            &dest,
            &sender.0,
            &nonce,
            &recipient.0,
            &amt,
        ]))
    }

    /// The id of this message, from its lock-time fields.
    pub fn id(&self) -> Hash {
        Self::derive_id(
            self.kind,
            self.src_chain_id,
            self.dest_chain_id,
            &self.sender,
            self.sender_nonce,
            &self.recipient,
            self.amount,
        )
    }

    /// Canonical encoding: `kind(u8) || src_chain_id(u64 BE) ||
    /// dest_chain_id(u64 BE) || sender(32) || sender_nonce(u64 BE)
    /// || recipient(32) || amount(u128 BE) || src_height(u64 BE)
    /// || src_tx_hash(32)`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1 + 8 + 8 + 32 + 8 + 32 + 16 + 8 + 32);
        put_u8(&mut out, self.kind.tag());
        put_u64(&mut out, self.src_chain_id);
        put_u64(&mut out, self.dest_chain_id);
        put_fixed(&mut out, &self.sender.0);
        put_u64(&mut out, self.sender_nonce);
        put_fixed(&mut out, &self.recipient.0);
        put_u128(&mut out, self.amount.0);
        put_u64(&mut out, self.src_height);
        put_fixed(&mut out, &self.src_tx_hash.0);
        out
    }

    /// Decode one message from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let kind = BridgeMessageKind::from_tag(r.u8()?)?;
        let src_chain_id = r.u64()?;
        let dest_chain_id = r.u64()?;
        let sender = Address(r.fixed()?);
        let sender_nonce = r.u64()?;
        let recipient = Address(r.fixed()?);
        let amount = Amount(r.u128()?);
        let src_height = r.u64()?;
        let src_tx_hash = Hash(r.fixed()?);
        Ok(Self {
            kind,
            src_chain_id,
            dest_chain_id,
            sender,
            sender_nonce,
            recipient,
            amount,
            src_height,
            src_tx_hash,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let msg = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(msg)
    }
}

/// A lock record: native locked on this chain, held by the
/// protocol until a proven wrapped burn releases it. Audit trail
/// only — the accounting lives in the ledger totals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeLockRecord {
    /// Message id (see `BridgeMessage::derive_id`).
    pub id: Hash,
    /// Chain the native is locked on (this chain).
    pub src_chain_id: u64,
    /// Chain the wrapped was minted on.
    pub dest_chain_id: u64,
    /// Who locked the native.
    pub sender: Address,
    /// Who received the wrapped.
    pub recipient: Address,
    /// Amount locked.
    pub amount: Amount,
    /// Epoch the lock was created in.
    pub created_epoch: u64,
}

impl BridgeLockRecord {
    /// Canonical encoding: `id(32) || src_chain_id(u64 BE) ||
    /// dest_chain_id(u64 BE) || sender(32) || recipient(32) ||
    /// amount(u128 BE) || created_epoch(u64 BE)`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + 8 + 8 + 32 + 32 + 16 + 8);
        put_fixed(&mut out, &self.id.0);
        put_u64(&mut out, self.src_chain_id);
        put_u64(&mut out, self.dest_chain_id);
        put_fixed(&mut out, &self.sender.0);
        put_fixed(&mut out, &self.recipient.0);
        put_u128(&mut out, self.amount.0);
        put_u64(&mut out, self.created_epoch);
        out
    }

    /// Decode one record from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            id: Hash(r.fixed()?),
            src_chain_id: r.u64()?,
            dest_chain_id: r.u64()?,
            sender: Address(r.fixed()?),
            recipient: Address(r.fixed()?),
            amount: Amount(r.u128()?),
            created_epoch: r.u64()?,
        })
    }
}

/// A wrapped-burn record: wrapped burned on this chain, awaiting
/// (or having caused) a native release on the paired chain.
/// Audit trail only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeBurnRecord {
    /// Message id (see `BridgeMessage::derive_id`).
    pub id: Hash,
    /// Chain the wrapped was burned on (this chain).
    pub src_chain_id: u64,
    /// Chain the native is released on.
    pub dest_chain_id: u64,
    /// Who burned the wrapped.
    pub sender: Address,
    /// Who receives the released native.
    pub recipient: Address,
    /// Amount burned.
    pub amount: Amount,
    /// Epoch the burn was created in.
    pub created_epoch: u64,
}

impl BridgeBurnRecord {
    /// Canonical encoding: same field order as
    /// [`BridgeLockRecord::encode`].
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + 8 + 8 + 32 + 32 + 16 + 8);
        put_fixed(&mut out, &self.id.0);
        put_u64(&mut out, self.src_chain_id);
        put_u64(&mut out, self.dest_chain_id);
        put_fixed(&mut out, &self.sender.0);
        put_fixed(&mut out, &self.recipient.0);
        put_u128(&mut out, self.amount.0);
        put_u64(&mut out, self.created_epoch);
        out
    }

    /// Decode one record from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            id: Hash(r.fixed()?),
            src_chain_id: r.u64()?,
            dest_chain_id: r.u64()?,
            sender: Address(r.fixed()?),
            recipient: Address(r.fixed()?),
            amount: Amount(r.u128()?),
            created_epoch: r.u64()?,
        })
    }
}

/// The bridge ledger, held in the state and committed to by the
/// state root (PROTOCOL_SPEC.md §2.5). One ledger per chain: a
/// chain is a source for the native it locks and a destination
/// for the wrapped it mints, and the same ledger tracks both
/// sides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgeLedger {
    /// Native currently locked on this chain (source side).
    /// Equals `locked_cumulative - released_total` by invariant.
    pub locked_total: Amount,
    /// Native ever locked on this chain (source side).
    pub locked_cumulative: Amount,
    /// Native ever released back on this chain (source side).
    pub released_total: Amount,
    /// Wrapped currently outstanding on this chain (destination
    /// side). Equals the sum of `wrapped` balances by invariant.
    pub minted_total: Amount,
    /// Total locked on the paired source chain, as proven by the
    /// finalized lock messages processed on this chain
    /// (destination side). Each distinct lock message adds its
    /// amount exactly once (the processed set guarantees it), so
    /// `locked_seen` is the destination's proven view of the
    /// source's locked total.
    pub locked_seen: Amount,
    /// Wrapped balances per address (destination side). Wrapped
    /// is a separate token: it never mixes with native balances
    /// and never enters the native supply accounting.
    pub wrapped: BTreeMap<Address, Amount>,
    /// Bridge message ids already applied on this chain — mint
    /// ids and release ids alike. Replay protection: a message
    /// in this set is rejected, never applied twice.
    pub processed: BTreeSet<Hash>,
    /// Lock records created on this chain (audit trail).
    pub locks: BTreeMap<Hash, BridgeLockRecord>,
    /// Wrapped-burn records created on this chain (audit trail).
    pub burns: BTreeMap<Hash, BridgeBurnRecord>,
    /// Light-client state (Phase 10, ADR-055, Q-20): the
    /// validator sets of paired source chains tracked by this
    /// chain, by source chain id. A mint/release from a source
    /// chain verifies its finality proof against the set tracked
    /// here; `SetUpdate` transactions replace a set, each proven
    /// by a finality proof against the set it replaces. The
    /// initial set for a pairing is a genesis trust anchor
    /// (written at chain setup, not proven by any transaction —
    /// there is no earlier set to prove it against); every later
    /// set arrives through a proven update.
    pub tracked_sets: BTreeMap<u64, TrackedValidatorSet>,
}

impl BridgeLedger {
    /// The supply invariant, enforced by every bridge transition
    /// (not just by tests):
    ///
    /// 1. `minted_total <= locked_seen` — wrapped outstanding
    ///    never exceeds the locked native proven to back it.
    /// 2. `released_total <= locked_cumulative` — native released
    ///    never exceeds native ever locked.
    /// 3. `locked_total == locked_cumulative - released_total` —
    ///    the locked pool is exactly what was locked minus what
    ///    was released.
    /// 4. `sum(wrapped) == minted_total` — the wrapped ledger
    ///    accounts for every outstanding wrapped token.
    pub fn check_invariant(&self) -> Result<(), StateError> {
        if self.minted_total.0 > self.locked_seen.0 {
            return Err(StateError::BridgeInvariantViolated);
        }
        if self.released_total.0 > self.locked_cumulative.0 {
            return Err(StateError::BridgeInvariantViolated);
        }
        match self.locked_cumulative.checked_sub(self.released_total) {
            Some(remaining) if remaining == self.locked_total => {}
            _ => return Err(StateError::BridgeInvariantViolated),
        }
        let mut sum: u128 = 0;
        for balance in self.wrapped.values() {
            sum = match sum.checked_add(balance.0) {
                Some(s) => s,
                None => return Err(StateError::BridgeInvariantViolated),
            };
        }
        if sum != self.minted_total.0 {
            return Err(StateError::BridgeInvariantViolated);
        }
        Ok(())
    }

    /// Wrapped balance of an address; zero for unknown addresses.
    pub fn wrapped_balance(&self, addr: &Address) -> Amount {
        self.wrapped.get(addr).copied().unwrap_or(Amount::ZERO)
    }

    /// Canonical encoding, appended after the Phase 5 fields in
    /// the state encoding (PROTOCOL_SPEC.md §2.5): five totals,
    /// then the wrapped balances, the processed ids, the lock
    /// records, and the burn records, each count-prefixed and in
    /// key order (`BTreeMap`/`BTreeSet` iteration) — then the
    /// Phase 10 tracked validator sets, count-prefixed and in
    /// chain-id order. Appended last so the encoding only grows.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u128(&mut out, self.locked_total.0);
        put_u128(&mut out, self.locked_cumulative.0);
        put_u128(&mut out, self.released_total.0);
        put_u128(&mut out, self.minted_total.0);
        put_u128(&mut out, self.locked_seen.0);
        put_u32(&mut out, self.wrapped.len() as u32);
        for (addr, balance) in &self.wrapped {
            put_fixed(&mut out, &addr.0);
            put_u128(&mut out, balance.0);
        }
        put_u32(&mut out, self.processed.len() as u32);
        for id in &self.processed {
            put_fixed(&mut out, &id.0);
        }
        put_u32(&mut out, self.locks.len() as u32);
        for rec in self.locks.values() {
            out.extend_from_slice(&rec.encode());
        }
        put_u32(&mut out, self.burns.len() as u32);
        for rec in self.burns.values() {
            out.extend_from_slice(&rec.encode());
        }
        put_u32(&mut out, self.tracked_sets.len() as u32);
        for (chain_id, set) in &self.tracked_sets {
            put_u64(&mut out, *chain_id);
            out.extend_from_slice(&set.encode());
        }
        out
    }

    /// Decode one ledger from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let locked_total = Amount(r.u128()?);
        let locked_cumulative = Amount(r.u128()?);
        let released_total = Amount(r.u128()?);
        let minted_total = Amount(r.u128()?);
        let locked_seen = Amount(r.u128()?);
        let wrapped_count = r.u32()? as usize;
        let mut wrapped = BTreeMap::new();
        for _ in 0..wrapped_count {
            let addr = Address(r.fixed()?);
            let balance = Amount(r.u128()?);
            wrapped.insert(addr, balance);
        }
        let processed_count = r.u32()? as usize;
        let mut processed = BTreeSet::new();
        for _ in 0..processed_count {
            processed.insert(Hash(r.fixed()?));
        }
        let locks_count = r.u32()? as usize;
        let mut locks = BTreeMap::new();
        for _ in 0..locks_count {
            let rec = BridgeLockRecord::decode_from(r)?;
            locks.insert(rec.id, rec);
        }
        let burns_count = r.u32()? as usize;
        let mut burns = BTreeMap::new();
        for _ in 0..burns_count {
            let rec = BridgeBurnRecord::decode_from(r)?;
            burns.insert(rec.id, rec);
        }
        let tracked_count = r.u32()? as usize;
        let mut tracked_sets = BTreeMap::new();
        for _ in 0..tracked_count {
            let chain_id = r.u64()?;
            let set = TrackedValidatorSet::decode_from(r)?;
            tracked_sets.insert(chain_id, set);
        }
        Ok(Self {
            locked_total,
            locked_cumulative,
            released_total,
            minted_total,
            locked_seen,
            wrapped,
            processed,
            locks,
            burns,
            tracked_sets,
        })
    }
}

/// A light client of a source chain, tracked in destination
/// state (Phase 10, ADR-055, Q-20).
///
/// The destination chain holds one [`TrackedValidatorSet`] per
/// paired source chain, in its bridge ledger (`tracked_sets`).
/// A mint/release transaction carries a [`FinalityProof`] — the
/// source block's precommits — and the [`LightClient`] verifies
/// it against the tracked set: every precommit must be a real
/// Ed25519 signature, by a member of the set, over a precommit
/// vote for exactly this header (height, round, block hash),
/// and the signers' power must exceed two-thirds of the set's
/// total power. Duplicates never double-count: each voter
/// contributes its power at most once.
///
/// The vote signing payload is reconstructed here, in the core,
/// because the core must never depend on consensus
/// (`sicash-consensus::vote::SignedVote` owns the canonical
/// definition). The reconstruction is byte-identical by
/// construction — domain `b"sicash-vote-v1"`, chain id, then the
/// canonical vote encoding — and the cross-crate test
/// `light_client_agrees_with_consensus_verifier` in
/// `sicash-bridge` pins the agreement: a proof signed by the
/// consensus signer must verify here, and vice versa. If the
/// consensus vote format ever changes, that test fails first.
///
/// What the light client does NOT do: it cannot check that the
/// claimed validator set is the set the source block's state
/// root commits — the destination holds no source state. A set
/// update therefore carries TWO proofs by the previously
/// tracked set (audit fix E-09): the finality proof of the
/// attesting header, and a set-update attestation — quorum
/// signatures over a payload binding the new set's hash to
/// that header's hash. The trust is in that quorum, the same
/// trust a Tendermint light client places in the set it
/// already trusts to attest the next set. A
/// `next_validators_hash` header field (ADR-104) would let the
/// header hash itself commit to the set and retire the
/// separate attestation; it needs a header-format change and
/// remains follow-up work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedValidator {
    /// Validator address (derived from `public_key`).
    pub address: Address,
    /// Ed25519 public key, needed to verify precommit signatures.
    pub public_key: [u8; 32],
    /// Voting power (= bonded stake on the source chain).
    pub power: u128,
}

impl TrackedValidator {
    /// Canonical encoding: `address(32) || public_key(32) ||
    /// power(u128 BE)`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + 32 + 16);
        put_fixed(&mut out, &self.address.0);
        put_fixed(&mut out, &self.public_key);
        put_u128(&mut out, self.power);
        out
    }

    /// Decode one validator from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            address: Address(r.fixed()?),
            public_key: r.fixed()?,
            power: r.u128()?,
        })
    }
}

/// A source chain's validator set as tracked by a destination
/// chain's light client. Validators are in address order; the
/// set is current as of `as_of_height` on the source chain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackedValidatorSet {
    /// Chain this set belongs to.
    pub chain_id: u64,
    /// Validators in address order.
    pub validators: Vec<TrackedValidator>,
    /// Source height the set is current as of: the height of the
    /// finalized header that attested this set.
    pub as_of_height: u64,
}

impl TrackedValidatorSet {
    /// Build a set, sorting validators into address order.
    /// Rejects an empty set, a zero-power validator, a public
    /// key that does not derive to its address, and a duplicate
    /// address — a malformed set must never enter state, because
    /// verification looks voters up by address.
    pub fn new(
        chain_id: u64,
        as_of_height: u64,
        mut validators: Vec<TrackedValidator>,
    ) -> Result<Self, &'static str> {
        if validators.is_empty() {
            return Err("tracked validator set must not be empty");
        }
        validators.sort_by_key(|v| v.address);
        for (i, v) in validators.iter().enumerate() {
            if v.power == 0 {
                return Err("tracked validator has zero power");
            }
            if Address::from_pubkey(&v.public_key) != v.address {
                return Err("tracked validator public key does not derive to its address");
            }
            if i > 0 && validators[i - 1].address == v.address {
                return Err("tracked validator set has a duplicate address");
            }
        }
        Ok(Self {
            chain_id,
            validators,
            as_of_height,
        })
    }

    /// Check a decoded set the way `new` checks a built one.
    /// Decoding alone cannot be trusted to have gone through
    /// `new`, so the state machine calls this on every set an
    /// update transaction carries.
    pub fn check_well_formed(&self) -> Result<(), &'static str> {
        if self.validators.is_empty() {
            return Err("tracked validator set must not be empty");
        }
        for (i, v) in self.validators.iter().enumerate() {
            if v.power == 0 {
                return Err("tracked validator has zero power");
            }
            if Address::from_pubkey(&v.public_key) != v.address {
                return Err("tracked validator public key does not derive to its address");
            }
            if i > 0 {
                if self.validators[i - 1].address >= v.address {
                    return Err("tracked validator set is not in strict address order");
                }
            }
        }
        Ok(())
    }

    /// Total voting power of the set.
    pub fn total_power(&self) -> u128 {
        self.validators.iter().map(|v| v.power).sum()
    }

    /// The precommit quorum: strictly more than two-thirds of
    /// the total power. Same formula as
    /// `sicash-consensus::quorum_threshold`
    /// (`total * 2 / 3 + 1`); agreement is pinned by the
    /// cross-crate test in `sicash-bridge`.
    pub fn quorum_threshold(&self) -> u128 {
        self.total_power().saturating_mul(2) / 3 + 1
    }

    /// Canonical hash of this validator set (Phase D, W6): the
    /// commitment a `next_validators_hash` header field will
    /// carry, so a light client can check that a claimed new set
    /// is the set the attesting header's state root commits —
    /// without the destination holding any source state (ADR-055
    /// follow-up). `SHA-256(domain || count(u32 BE) || per
    /// validator, in address order: address(32) || public_key(32)
    /// || power(u128 BE))`. The chain id and `as_of_height` are
    /// deliberately NOT hashed: the hash commits to the SET, and
    /// the height the set is current as of is checked separately
    /// (`new_set.as_of_height == header.height + 1` in the
    /// future SetUpdate check). The set is stored in address
    /// order, so the same set always hashes the same way
    /// regardless of the order it was built in.
    pub fn hash(&self) -> Hash {
        let mut parts: Vec<&[u8]> = vec![VALIDATOR_SET_HASH_DOMAIN];
        let mut buf = Vec::with_capacity(4 + self.validators.len() * (32 + 32 + 16));
        put_u32(&mut buf, self.validators.len() as u32);
        for v in &self.validators {
            buf.extend_from_slice(&v.encode());
        }
        parts.push(&buf);
        Hash(sha256_multi(&parts))
    }

    /// Voting power of one address; zero when not a member.
    /// First match only: a duplicate address in a malformed set
    /// can never inflate one voter's power.
    pub fn power_of(&self, addr: &Address) -> u128 {
        self.validators
            .iter()
            .find(|v| &v.address == addr)
            .map(|v| v.power)
            .unwrap_or(0)
    }

    /// True when the address is a member of the set.
    pub fn contains(&self, addr: &Address) -> bool {
        self.validators.iter().any(|v| &v.address == addr)
    }

    /// Canonical encoding: `chain_id(u64 BE) ||
    /// as_of_height(u64 BE) || count(u32 BE) || per-validator
    /// encoding in address order`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u64(&mut out, self.chain_id);
        put_u64(&mut out, self.as_of_height);
        put_u32(&mut out, self.validators.len() as u32);
        for v in &self.validators {
            out.extend_from_slice(&v.encode());
        }
        out
    }

    /// Decode one set from the reader's current position. The
    /// declared validator count is bounded by the remaining
    /// input before any allocation (audit fix E-02).
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let chain_id = r.u64()?;
        let as_of_height = r.u64()?;
        let count = r.u32()? as usize;
        if count > r.remaining() / TRACKED_VALIDATOR_LEN {
            return Err(DecodeError::LengthTooLarge {
                declared: count,
                remaining: r.remaining(),
            });
        }
        let mut validators = Vec::with_capacity(count);
        for _ in 0..count {
            validators.push(TrackedValidator::decode_from(r)?);
        }
        Ok(Self {
            chain_id,
            validators,
            as_of_height,
        })
    }
}

/// One precommit in a finality proof: the voter's address and
/// public key plus the signature over the precommit vote for
/// the header the proof is about. The vote itself (height,
/// round, precommit type, block hash) is reconstructed from the
/// header and the proof's round at verification time, so it is
/// not carried twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightPrecommit {
    /// The voter's address.
    pub voter: Address,
    /// The voter's Ed25519 public key (must derive to `voter`).
    pub public_key: [u8; 32],
    /// Signature over the vote signing payload.
    pub signature: [u8; 64],
}

impl LightPrecommit {
    /// Canonical encoding: `voter(32) || public_key(32) ||
    /// signature(64)`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + 32 + 64);
        put_fixed(&mut out, &self.voter.0);
        put_fixed(&mut out, &self.public_key);
        put_fixed(&mut out, &self.signature);
        out
    }

    /// Decode one precommit from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            voter: Address(r.fixed()?),
            public_key: r.fixed()?,
            signature: r.fixed()?,
        })
    }
}

/// A finality proof for one source block header: the round the
/// precommits were cast in, and the precommits themselves.
/// Carried by mint/release transactions (proving the lock/burn
/// block finalized) and by set-update transactions (proving the
/// header that attests the new set finalized under the old set).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalityProof {
    /// Consensus round the precommits were cast in.
    pub round: u32,
    /// The precommits for the header.
    pub precommits: Vec<LightPrecommit>,
}

impl FinalityProof {
    /// Canonical encoding: `round(u32 BE) || count(u32 BE) ||
    /// per-precommit encoding`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, self.round);
        put_u32(&mut out, self.precommits.len() as u32);
        for p in &self.precommits {
            out.extend_from_slice(&p.encode());
        }
        out
    }

    /// Decode one proof from the reader's current position. The
    /// declared precommit count is bounded by the remaining
    /// input before any allocation (audit fix E-02).
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let round = r.u32()?;
        let count = r.u32()? as usize;
        if count > r.remaining() / LIGHT_PRECOMMIT_LEN {
            return Err(DecodeError::LengthTooLarge {
                declared: count,
                remaining: r.remaining(),
            });
        }
        let mut precommits = Vec::with_capacity(count);
        for _ in 0..count {
            precommits.push(LightPrecommit::decode_from(r)?);
        }
        Ok(Self { round, precommits })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let proof = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(proof)
    }
}

/// A set-update attestation (audit fix E-09): precommit-shaped
/// signatures by the CURRENTLY tracked validator set over a
/// payload that binds the claimed new set to the attesting
/// header — `domain || chain_id || voter || header_hash ||
/// new_set_hash` (see [`set_update_attestation_payload`]).
///
/// This is what a `SetUpdate` was missing: the header's
/// finality proof attests the HEADER, but nothing attested
/// that the claimed `new_set` is the set that header's state
/// root commits, so anyone holding one public finalized header
/// could install a validator set of their own choosing. The
/// attestation closes that gap with the types that exist: a
/// quorum of the tracked set must have signed THIS new set's
/// hash for THIS header. (The long-term Tendermint form is a
/// `next_validators_hash` header field — ADR-104 — which needs
/// a header-format change; the attestation is the strongest
/// binding the current header supports, and the two compose:
/// when the header field lands, the attestation payload can
/// drop the explicit set hash because the header hash will
/// commit to it.)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetUpdateAttestation {
    /// One signature per attesting validator of the tracked set.
    pub precommits: Vec<LightPrecommit>,
}

impl SetUpdateAttestation {
    /// Canonical encoding: `count(u32 BE) || per-precommit
    /// encoding`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, self.precommits.len() as u32);
        for p in &self.precommits {
            out.extend_from_slice(&p.encode());
        }
        out
    }

    /// Decode one attestation from the reader's current
    /// position. The declared precommit count is bounded by
    /// the remaining input before any allocation (audit fix
    /// E-02).
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = r.u32()? as usize;
        if count > r.remaining() / LIGHT_PRECOMMIT_LEN {
            return Err(DecodeError::LengthTooLarge {
                declared: count,
                remaining: r.remaining(),
            });
        }
        let mut precommits = Vec::with_capacity(count);
        for _ in 0..count {
            precommits.push(LightPrecommit::decode_from(r)?);
        }
        Ok(Self { precommits })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let attestation = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(attestation)
    }

    /// Build an attestation: every key in `keys` signs the
    /// attestation payload for (`header`, `new_set`) on
    /// `chain_id`. The caller (a source-chain validator set
    /// rotating, or the bridge simulation) supplies the CURRENT
    /// set's keys; verification decides whether they reach
    /// quorum against the tracked set.
    pub fn sign(
        chain_id: u64,
        header: &BlockHeader,
        new_set: &TrackedValidatorSet,
        keys: &[SigningKey],
    ) -> Self {
        let header_hash = header.hash();
        let new_set_hash = new_set.hash();
        let precommits = keys
            .iter()
            .map(|k| {
                let public_key = k.verifying_key().to_bytes();
                let voter = Address::from_pubkey(&public_key);
                let payload =
                    set_update_attestation_payload(chain_id, &voter, &header_hash, &new_set_hash);
                LightPrecommit {
                    voter,
                    public_key,
                    signature: k.sign(&payload).to_bytes(),
                }
            })
            .collect();
        Self { precommits }
    }
}

/// The bytes a set-update attestation signature signs (audit
/// fix E-09): `b"sicash-set-update-v1" || chain_id(u64 BE) ||
/// voter(32) || header_hash(32) || new_set_hash(32)`. The
/// header hash commits to the attesting height (and the state
/// root the new set is claimed to come from); the set hash is
/// [`TrackedValidatorSet::hash`]. A signature over this payload
/// cannot be replayed for a different set, a different header,
/// or a different chain.
pub fn set_update_attestation_payload(
    chain_id: u64,
    voter: &Address,
    header_hash: &Hash,
    new_set_hash: &Hash,
) -> Vec<u8> {
    let mut out = SET_UPDATE_ATTESTATION_DOMAIN.to_vec();
    put_u64(&mut out, chain_id);
    put_fixed(&mut out, &voter.0);
    put_fixed(&mut out, &header_hash.0);
    put_fixed(&mut out, &new_set_hash.0);
    out
}

/// Light-client verification failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LightClientError {
    /// The proof carries no precommits.
    EmptyProof,
    /// A precommit's signature does not verify for the vote.
    BadSignature,
    /// A precommit's public key does not derive to its voter.
    SignerMismatch { expected: Address, got: Address },
    /// A precommit's public key is not a valid Ed25519 point.
    InvalidPublicKey,
    /// A precommit comes from outside the tracked set.
    UnknownVoter,
    /// The precommits do not reach quorum.
    NoQuorum { have: u128, need: u128 },
    /// The tracked set is too old for this header: the header is
    /// more than `max_age` heights newer than the set's
    /// `as_of_height` (or older than the set, which is the same
    /// failure — a set from the future cannot have finalized
    /// this header).
    StaleSet {
        as_of_height: u64,
        header_height: u64,
        max_age: u64,
    },
}

impl std::fmt::Display for LightClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LightClientError::EmptyProof => write!(f, "finality proof is empty"),
            LightClientError::BadSignature => {
                write!(f, "a precommit signature does not verify")
            }
            LightClientError::SignerMismatch { expected, got } => write!(
                f,
                "precommit signer mismatch: voter is {expected}, but the key derives to {got}"
            ),
            LightClientError::InvalidPublicKey => {
                write!(f, "a precommit public key is not a valid Ed25519 point")
            }
            LightClientError::UnknownVoter => {
                write!(f, "a precommit comes from outside the tracked validator set")
            }
            LightClientError::NoQuorum { have, need } => {
                write!(f, "precommit power {have} does not reach quorum {need}")
            }
            LightClientError::StaleSet {
                as_of_height,
                header_height,
                max_age,
            } => write!(
                f,
                "tracked validator set is stale: as of height {as_of_height}, header is at {header_height}, max age is {max_age}"
            ),
        }
    }
}

impl std::error::Error for LightClientError {}

/// The light client: a tracked source validator set plus the
/// verification of finality proofs against it. The client holds
/// the set by reference; it owns no keys and reads no clock —
/// staleness is measured in source heights only.
pub struct LightClient<'a> {
    set: &'a TrackedValidatorSet,
}

impl<'a> LightClient<'a> {
    /// A client over `set`.
    pub fn new(set: &'a TrackedValidatorSet) -> Self {
        Self { set }
    }

    /// The tracked set this client verifies against.
    pub fn set(&self) -> &'a TrackedValidatorSet {
        self.set
    }

    /// Verify a finality proof for `header` against the tracked
    /// set, with no staleness check: the precommits must verify
    /// (signature, membership, vote binding) and reach quorum.
    /// Used by set updates, whose whole point is to refresh a
    /// stale set.
    pub fn verify_finality(
        &self,
        header: &BlockHeader,
        proof: &FinalityProof,
    ) -> Result<(), LightClientError> {
        let block_hash = header.hash();
        self.verify_quorum(&proof.precommits, |voter| {
            vote_signing_payload(self.set.chain_id, voter, header.height, proof.round, &block_hash)
        })
    }

    /// Verify a set-update attestation (audit fix E-09): a
    /// quorum of the tracked set must have signed the payload
    /// binding `new_set`'s hash to `header`'s hash. This is
    /// the check that makes a set update authorized by the set
    /// it replaces rather than by whoever submits it: a public
    /// finalized header and its finality proof are NOT enough
    /// to install an arbitrary set.
    pub fn verify_set_attestation(
        &self,
        header: &BlockHeader,
        new_set: &TrackedValidatorSet,
        attestation: &SetUpdateAttestation,
    ) -> Result<(), LightClientError> {
        let header_hash = header.hash();
        let new_set_hash = new_set.hash();
        self.verify_quorum(&attestation.precommits, |voter| {
            set_update_attestation_payload(self.set.chain_id, voter, &header_hash, &new_set_hash)
        })
    }

    /// Shared quorum tally: every precommit's key must derive
    /// to its voter, the voter must be in the tracked set, and
    /// the signature must verify over `payload_for(voter)`;
    /// distinct voters' power must reach the quorum threshold.
    /// One vote per voter: duplicates do not add power.
    fn verify_quorum(
        &self,
        precommits: &[LightPrecommit],
        payload_for: impl Fn(&Address) -> Vec<u8>,
    ) -> Result<(), LightClientError> {
        if precommits.is_empty() {
            return Err(LightClientError::EmptyProof);
        }
        let mut power: u128 = 0;
        let mut seen = BTreeSet::new();
        for pre in precommits {
            let derived = Address::from_pubkey(&pre.public_key);
            if derived != pre.voter {
                return Err(LightClientError::SignerMismatch {
                    expected: pre.voter,
                    got: derived,
                });
            }
            if !self.set.contains(&pre.voter) {
                return Err(LightClientError::UnknownVoter);
            }
            let payload = payload_for(&pre.voter);
            let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&pre.public_key)
                .map_err(|_| LightClientError::InvalidPublicKey)?;
            let signature = ed25519_dalek::Signature::from_bytes(&pre.signature);
            verifying_key
                .verify(&payload, &signature)
                .map_err(|_| LightClientError::BadSignature)?;
            // One vote per voter: duplicates do not add power.
            if seen.insert(pre.voter) {
                power += self.set.power_of(&pre.voter);
            }
        }
        let need = self.set.quorum_threshold();
        if power >= need {
            Ok(())
        } else {
            Err(LightClientError::NoQuorum { have: power, need })
        }
    }

    /// Verify a finality proof for `header` the way a
    /// mint/release needs it: the tracked set must not be stale
    /// for this header, then the proof must verify. Staleness is
    /// checked first — a stale set refuses even a valid proof,
    /// fail-closed.
    pub fn verify_header(
        &self,
        header: &BlockHeader,
        proof: &FinalityProof,
    ) -> Result<(), LightClientError> {
        if header.height < self.set.as_of_height
            || header.height - self.set.as_of_height > BRIDGE_SET_MAX_AGE_HEIGHTS
        {
            return Err(LightClientError::StaleSet {
                as_of_height: self.set.as_of_height,
                header_height: header.height,
                max_age: BRIDGE_SET_MAX_AGE_HEIGHTS,
            });
        }
        self.verify_finality(header, proof)
    }
}

/// The bytes a precommit vote signs: domain separator, chain
/// id, and the canonical vote encoding
/// (`voter(32) || height(u64 BE) || round(u32 BE) ||
/// vote_type(u8: 1 = precommit) || block_hash_flag(u8: 1) ||
/// block_hash(32)`).
///
/// Byte-identical to
/// `sicash-consensus::vote::SignedVote::signing_payload` by
/// construction; the cross-crate test in `sicash-bridge` pins
/// the agreement. This function is the one place the core
/// reconstructs a consensus signing payload — it exists because
/// the core must never depend on consensus. `pub(crate)` so the
/// state-machine tests can sign real finality proofs.
pub(crate) fn vote_signing_payload(
    chain_id: u64,
    voter: &Address,
    height: u64,
    round: u32,
    block_hash: &Hash,
) -> Vec<u8> {
    let mut out = b"sicash-vote-v1".to_vec();
    put_u64(&mut out, chain_id);
    put_fixed(&mut out, &voter.0);
    put_u64(&mut out, height);
    put_u32(&mut out, round);
    put_u8(&mut out, 1); // Precommit.
    put_u8(&mut out, 1); // block_hash is Some.
    put_fixed(&mut out, &block_hash.0);
    out
}

/// A bridge operation carried by a transaction (`TxBody::Bridge`,
/// tag `0x02`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeOp {
    /// Lock native on this chain for minting wrapped on the
    /// destination chain. `src_chain_id` is this chain's id,
    /// stated by the sender: the lock message it creates names
    /// this chain as the source, and the mint path verifies the
    /// source block header against it.
    Lock {
        src_chain_id: u64,
        dest_chain_id: u64,
        recipient: Address,
        amount: Amount,
    },
    /// Mint wrapped on this chain from a finalized lock on the
    /// source chain. `message` is the lock message;
    /// `source_header` is the finalized source block's header;
    /// `inclusion` proves `source_tx` is in that block;
    /// `source_tx` is the signed lock transaction; `finality`
    /// is the source block's precommit proof, verified
    /// in-state by the light client against the source chain's
    /// tracked validator set (Phase 10, ADR-055). Boxed: the
    /// type would otherwise be infinitely recursive (`BridgeOp`
    /// contains a `SignedTransaction`, which contains a `TxBody`,
    /// which contains a `BridgeOp`).
    Mint {
        message: BridgeMessage,
        source_header: BlockHeader,
        inclusion: MerkleProof,
        source_tx: Box<SignedTransaction>,
        finality: FinalityProof,
    },
    /// Burn wrapped on this chain for releasing locked native on
    /// the destination chain. `src_chain_id` is this chain's id.
    Burn {
        src_chain_id: u64,
        dest_chain_id: u64,
        recipient: Address,
        amount: Amount,
    },
    /// Release locked native on this chain from a finalized
    /// wrapped burn on the source chain. Fields mirror `Mint`
    /// (including the boxed source transaction and the finality
    /// proof, verified in-state the same way).
    Release {
        message: BridgeMessage,
        source_header: BlockHeader,
        inclusion: MerkleProof,
        source_tx: Box<SignedTransaction>,
        finality: FinalityProof,
    },
    /// Update the tracked validator set for a source chain
    /// (Phase 10, ADR-055, Q-20). `new_set` is the source
    /// chain's validator set as of `header` — the finalized
    /// source block whose state root commits it — and
    /// `finality` is that header's precommit proof, verified
    /// in-state against the set currently tracked for
    /// `src_chain_id`. `set_attestation` is the tracked set's
    /// quorum signature over the new set's hash bound to that
    /// header (audit fix E-09): the finality proof alone
    /// attests only the header, and a public header must never
    /// be enough to install an arbitrary set. The update
    /// advances the tracked set (its `as_of_height` must be
    /// newer than the tracked set's), so a stale set can be
    /// refreshed without any set change on the source chain:
    /// the same validators with a newer `as_of_height` is a
    /// valid update (its attestation signs the same set hash
    /// for the newer header). Permissionless: anyone may
    /// submit it; the proofs are what authorize it, not the
    /// sender.
    SetUpdate {
        src_chain_id: u64,
        new_set: TrackedValidatorSet,
        header: BlockHeader,
        finality: FinalityProof,
        set_attestation: SetUpdateAttestation,
    },
}

impl BridgeOp {
    /// Canonical encoding: `op_tag(u8) || fields`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            BridgeOp::Lock {
                src_chain_id,
                dest_chain_id,
                recipient,
                amount,
            } => {
                put_u8(&mut out, 0x00);
                put_u64(&mut out, *src_chain_id);
                put_u64(&mut out, *dest_chain_id);
                put_fixed(&mut out, &recipient.0);
                put_u128(&mut out, amount.0);
            }
            BridgeOp::Mint {
                message,
                source_header,
                inclusion,
                source_tx,
                finality,
            } => {
                put_u8(&mut out, 0x01);
                out.extend_from_slice(&message.encode());
                out.extend_from_slice(&source_header.encode());
                out.extend_from_slice(&inclusion.encode());
                out.extend_from_slice(&source_tx.encode());
                out.extend_from_slice(&finality.encode());
            }
            BridgeOp::Burn {
                src_chain_id,
                dest_chain_id,
                recipient,
                amount,
            } => {
                put_u8(&mut out, 0x02);
                put_u64(&mut out, *src_chain_id);
                put_u64(&mut out, *dest_chain_id);
                put_fixed(&mut out, &recipient.0);
                put_u128(&mut out, amount.0);
            }
            BridgeOp::Release {
                message,
                source_header,
                inclusion,
                source_tx,
                finality,
            } => {
                put_u8(&mut out, 0x03);
                out.extend_from_slice(&message.encode());
                out.extend_from_slice(&source_header.encode());
                out.extend_from_slice(&inclusion.encode());
                out.extend_from_slice(&source_tx.encode());
                out.extend_from_slice(&finality.encode());
            }
            BridgeOp::SetUpdate {
                src_chain_id,
                new_set,
                header,
                finality,
                set_attestation,
            } => {
                put_u8(&mut out, 0x04);
                put_u64(&mut out, *src_chain_id);
                out.extend_from_slice(&new_set.encode());
                out.extend_from_slice(&header.encode());
                out.extend_from_slice(&finality.encode());
                // Appended last (audit fix E-09): the attestation
                // is a wire-format addition to the SetUpdate body.
                out.extend_from_slice(&set_attestation.encode());
            }
        }
        out
    }

    /// Decode from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0x00 => Ok(BridgeOp::Lock {
                src_chain_id: r.u64()?,
                dest_chain_id: r.u64()?,
                recipient: Address(r.fixed()?),
                amount: Amount(r.u128()?),
            }),
            0x01 => Ok(BridgeOp::Mint {
                message: BridgeMessage::decode_from(r)?,
                source_header: BlockHeader::decode_from(r)?,
                inclusion: MerkleProof::decode_from(r)?,
                source_tx: Box::new(SignedTransaction::decode_from(r)?),
                finality: FinalityProof::decode_from(r)?,
            }),
            0x02 => Ok(BridgeOp::Burn {
                src_chain_id: r.u64()?,
                dest_chain_id: r.u64()?,
                recipient: Address(r.fixed()?),
                amount: Amount(r.u128()?),
            }),
            0x03 => Ok(BridgeOp::Release {
                message: BridgeMessage::decode_from(r)?,
                source_header: BlockHeader::decode_from(r)?,
                inclusion: MerkleProof::decode_from(r)?,
                source_tx: Box::new(SignedTransaction::decode_from(r)?),
                finality: FinalityProof::decode_from(r)?,
            }),
            0x04 => Ok(BridgeOp::SetUpdate {
                src_chain_id: r.u64()?,
                new_set: TrackedValidatorSet::decode_from(r)?,
                header: BlockHeader::decode_from(r)?,
                finality: FinalityProof::decode_from(r)?,
                set_attestation: SetUpdateAttestation::decode_from(r)?,
            }),
            _ => Err(DecodeError::InvalidValue("unknown bridge op tag")),
        }
    }
}

/// The TxBody tag for bridge operations (PROTOCOL_SPEC.md §2.2).
pub const BRIDGE_BODY_TAG: u8 = 0x02;

/// Hex of a message id, for logs and reports.
pub fn message_id_hex(id: &Hash) -> String {
    to_hex(&id.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn addr(b: u8) -> Address {
        Address([b; 32])
    }

    fn msg(kind: BridgeMessageKind) -> BridgeMessage {
        BridgeMessage {
            kind,
            src_chain_id: 0x5349_4341_5348_0001,
            dest_chain_id: 0x5349_4341_5348_0002,
            sender: addr(0x01),
            sender_nonce: 3,
            recipient: addr(0x02),
            amount: Amount(250),
            src_height: 7,
            src_tx_hash: Hash([0xAB; 32]),
        }
    }

    #[test]
    fn message_id_is_deterministic_and_domain_separated() {
        let a = msg(BridgeMessageKind::Lock);
        let b = msg(BridgeMessageKind::Lock);
        assert_eq!(a.id(), b.id());
        // The kind is part of the id.
        assert_ne!(a.id(), msg(BridgeMessageKind::Burn).id());
        // The nonce is part of the id: a second lock by the same
        // sender is a different message.
        let mut c = msg(BridgeMessageKind::Lock);
        c.sender_nonce = 4;
        assert_ne!(a.id(), c.id());
        // The chain ids are part of the id: the same lock on
        // another source chain is a different message.
        let mut d = msg(BridgeMessageKind::Lock);
        d.src_chain_id = 0x5349_4341_5348_0003;
        assert_ne!(a.id(), d.id());
        // src_height / src_tx_hash are NOT part of the id (they
        // are unknown at lock time); changing them keeps the id.
        let mut e = msg(BridgeMessageKind::Lock);
        e.src_height = 99;
        e.src_tx_hash = Hash([0x00; 32]);
        assert_eq!(a.id(), e.id());
    }

    #[test]
    fn message_encode_decode_roundtrip() {
        let m = msg(BridgeMessageKind::Burn);
        assert_eq!(BridgeMessage::decode(&m.encode()).unwrap(), m);
        // Bad kind tag.
        let mut bytes = m.encode();
        bytes[0] = 9;
        assert!(BridgeMessage::decode(&bytes).is_err());
        // Trailing bytes.
        let mut bytes = m.encode();
        bytes.push(0);
        assert!(BridgeMessage::decode(&bytes).is_err());
    }

    #[test]
    fn op_encode_decode_roundtrip() {
        let lock = BridgeOp::Lock {
            src_chain_id: 1,
            dest_chain_id: 2,
            recipient: addr(0x02),
            amount: Amount(100),
        };
        assert_eq!(
            BridgeOp::decode_from(&mut Reader::new(&lock.encode())).unwrap(),
            lock
        );
        // Bad op tag.
        let mut bytes = lock.encode();
        bytes[0] = 9;
        assert!(BridgeOp::decode_from(&mut Reader::new(&bytes)).is_err());
    }

    #[test]
    fn mint_op_roundtrip_with_certificate() {
        // A mint op carries a full certificate; it must survive
        // encode/decode byte-for-byte.
        let key = SigningKey::from_bytes(&[0x11; 32]);
        let tx = crate::types::Transaction {
            sender: addr(0x01),
            nonce: 0,
            memo: Vec::new(),
            body: crate::types::TxBody::Transfer {
                recipient: addr(0x02),
                amount: Amount(1),
            },
        };
        let stx = SignedTransaction::sign(1, tx, &key);
        let header = BlockHeader {
            protocol_version: crate::PROTOCOL_VERSION,
            chain_id: 1,
            height: 5,
            prev_hash: Hash([0x01; 32]),
            tx_root: Hash([0x02; 32]),
            state_root: Hash([0x03; 32]),
            timestamp: 1_800_000_000,
            proposer: addr(0x09),
            proposer_pubkey: [0u8; 32],
            nonce: 0,
            target: [0xFF; 32],
        };
        let proof = MerkleProof {
            leaf_index: 0,
            siblings: vec![(Hash([0x04; 32]), false)],
        };
        let op = BridgeOp::Mint {
            message: msg(BridgeMessageKind::Lock),
            source_header: header.clone(),
            inclusion: proof,
            source_tx: Box::new(stx),
            finality: FinalityProof::default(),
        };
        assert_eq!(
            BridgeOp::decode_from(&mut Reader::new(&op.encode())).unwrap(),
            op
        );
        // A set-update op roundtrips too.
        let set_op = BridgeOp::SetUpdate {
            src_chain_id: 1,
            new_set: tracked_set(1, 0),
            header,
            finality: FinalityProof::default(),
            set_attestation: SetUpdateAttestation::default(),
        };
        assert_eq!(
            BridgeOp::decode_from(&mut Reader::new(&set_op.encode())).unwrap(),
            set_op
        );
    }

    #[test]
    fn ledger_invariant_holds_when_empty() {
        assert!(BridgeLedger::default().check_invariant().is_ok());
    }

    #[test]
    fn ledger_invariant_catches_each_violation() {
        // Minted exceeds locked-seen.
        let mut l = BridgeLedger::default();
        l.minted_total = Amount(10);
        l.locked_seen = Amount(5);
        assert_eq!(
            l.check_invariant(),
            Err(StateError::BridgeInvariantViolated)
        );
        // Released exceeds locked-cumulative.
        let mut l = BridgeLedger::default();
        l.released_total = Amount(10);
        assert_eq!(
            l.check_invariant(),
            Err(StateError::BridgeInvariantViolated)
        );
        // Locked total disagrees with cumulative minus released.
        let mut l = BridgeLedger::default();
        l.locked_cumulative = Amount(100);
        l.released_total = Amount(30);
        l.locked_total = Amount(80);
        assert_eq!(
            l.check_invariant(),
            Err(StateError::BridgeInvariantViolated)
        );
        // Wrapped balances do not sum to minted_total.
        let mut l = BridgeLedger::default();
        l.locked_seen = Amount(100);
        l.minted_total = Amount(100);
        l.wrapped.insert(addr(0x02), Amount(60));
        assert_eq!(
            l.check_invariant(),
            Err(StateError::BridgeInvariantViolated)
        );
    }

    #[test]
    fn ledger_encode_decode_roundtrip() {
        let mut l = BridgeLedger::default();
        l.locked_total = Amount(70);
        l.locked_cumulative = Amount(100);
        l.released_total = Amount(30);
        l.minted_total = Amount(40);
        l.locked_seen = Amount(100);
        l.wrapped.insert(addr(0x02), Amount(40));
        let id = Hash([0x55; 32]);
        l.processed.insert(id);
        l.locks.insert(
            id,
            BridgeLockRecord {
                id,
                src_chain_id: 1,
                dest_chain_id: 2,
                sender: addr(0x01),
                recipient: addr(0x02),
                amount: Amount(100),
                created_epoch: 0,
            },
        );
        l.tracked_sets.insert(1, tracked_set(1, 0));
        let bytes = l.encode();
        let decoded = BridgeLedger::decode_from(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(decoded, l);
    }

    /// Four deterministic validators (seeds 0xA0..0xA3), 100
    /// power each: total 400, quorum 267, so three precommits
    /// finalize. The set is for `chain_id`, current as of
    /// `as_of_height`.
    fn tracked_set(chain_id: u64, as_of_height: u64) -> TrackedValidatorSet {
        let validators = (0xA0u8..0xA4)
            .map(|s| {
                let k = SigningKey::from_bytes(&[s; 32]);
                let pk = k.verifying_key().to_bytes();
                TrackedValidator {
                    address: Address::from_pubkey(&pk),
                    public_key: pk,
                    power: 100,
                }
            })
            .collect();
        TrackedValidatorSet::new(chain_id, as_of_height, validators).unwrap()
    }

    fn header(chain_id: u64, height: u64) -> BlockHeader {
        BlockHeader {
            protocol_version: crate::PROTOCOL_VERSION,
            chain_id,
            height,
            prev_hash: Hash([0x01; 32]),
            tx_root: Hash([0x02; 32]),
            state_root: Hash([0x03; 32]),
            timestamp: 1_800_000_000 + height,
            proposer: addr(0x09),
            proposer_pubkey: [0u8; 32],
            nonce: 0,
            target: [0xFF; 32],
        }
    }

    /// A finality proof for `header`: precommits from the first
    /// `n` validators of the tracked set (seeds 0xA0..), signed
    /// with the core's vote signing payload — the same payload
    /// the consensus signer produces (agreement is pinned by
    /// the cross-crate test in `sicash-bridge`).
    fn proof_for(header: &BlockHeader, n: usize) -> FinalityProof {
        use ed25519_dalek::Signer;
        let block_hash = header.hash();
        let precommits = (0xA0u8..0xA4)
            .take(n)
            .map(|s| {
                let k = SigningKey::from_bytes(&[s; 32]);
                let pk = k.verifying_key().to_bytes();
                let payload = vote_signing_payload(
                    header.chain_id,
                    &Address::from_pubkey(&pk),
                    header.height,
                    0,
                    &block_hash,
                );
                LightPrecommit {
                    voter: Address::from_pubkey(&pk),
                    public_key: pk,
                    signature: k.sign(&payload).to_bytes(),
                }
            })
            .collect();
        FinalityProof {
            round: 0,
            precommits,
        }
    }

    #[test]
    fn tracked_set_rejects_malformed_sets() {
        // Empty.
        assert!(TrackedValidatorSet::new(1, 0, vec![]).is_err());
        // Zero power.
        let mut vs = tracked_set(1, 0).validators;
        vs[0].power = 0;
        assert!(TrackedValidatorSet::new(1, 0, vs).is_err());
        // Public key does not derive to the address.
        let mut vs = tracked_set(1, 0).validators;
        vs[0].public_key = [0xEE; 32];
        assert!(TrackedValidatorSet::new(1, 0, vs).is_err());
        // Duplicate address.
        let mut vs = tracked_set(1, 0).validators;
        vs.push(vs[0].clone());
        assert!(TrackedValidatorSet::new(1, 0, vs).is_err());
        // Unsorted input is sorted, not rejected.
        let mut vs = tracked_set(1, 0).validators;
        vs.reverse();
        let set = TrackedValidatorSet::new(1, 0, vs).unwrap();
        assert!(set
            .validators
            .windows(2)
            .all(|w| w[0].address < w[1].address));
    }

    #[test]
    fn validator_set_hash_is_deterministic_and_set_sensitive() {
        // Same set, same hash — including when built from
        // validators in a different input order (the constructor
        // sorts by address, and the hash covers the sorted set).
        let a = tracked_set(1, 0);
        let mut vs = a.validators.clone();
        vs.reverse();
        let b = TrackedValidatorSet::new(1, 0, vs).unwrap();
        assert_eq!(a.hash(), b.hash());
        // Chain id and as_of_height are NOT part of the hash:
        // the hash commits to the SET; the height is checked
        // separately by the future SetUpdate check.
        assert_eq!(a.hash(), tracked_set(2, 99).hash());
        // A different member set hashes differently.
        let mut vs = a.validators.clone();
        vs[0].power = 101;
        let c = TrackedValidatorSet::new(1, 0, vs).unwrap();
        assert_ne!(a.hash(), c.hash());
        // A different member (different key) hashes differently.
        let mut vs = a.validators.clone();
        let k = SigningKey::from_bytes(&[0xC0; 32]);
        let pk = k.verifying_key().to_bytes();
        vs[0] = TrackedValidator {
            address: Address::from_pubkey(&pk),
            public_key: pk,
            power: 100,
        };
        let d = TrackedValidatorSet::new(1, 0, vs).unwrap();
        assert_ne!(a.hash(), d.hash());
        // A subset hashes differently (no prefix collision: the
        // count is hashed first).
        let vs = a.validators[..3].to_vec();
        let e = TrackedValidatorSet::new(1, 0, vs).unwrap();
        assert_ne!(a.hash(), e.hash());
    }

    #[test]
    fn light_client_verifies_quorum_proof() {
        let set = tracked_set(1, 0);
        let client = LightClient::new(&set);
        let h = header(1, 5);
        assert_eq!(set.total_power(), 400);
        assert_eq!(set.quorum_threshold(), 267);
        // Three of four finalize; two do not.
        assert!(client.verify_finality(&h, &proof_for(&h, 3)).is_ok());
        assert_eq!(
            client.verify_finality(&h, &proof_for(&h, 2)),
            Err(LightClientError::NoQuorum {
                have: 200,
                need: 267
            })
        );
        // Empty proof.
        assert_eq!(
            client.verify_finality(&h, &FinalityProof::default()),
            Err(LightClientError::EmptyProof)
        );
    }

    #[test]
    fn light_client_rejects_forged_proofs() {
        let set = tracked_set(1, 0);
        let client = LightClient::new(&set);
        let h = header(1, 5);
        // Precommits for a different header do not verify for
        // this one: the vote binds the block hash.
        let other = header(1, 6);
        assert_eq!(
            client.verify_finality(&h, &proof_for(&other, 3)),
            Err(LightClientError::BadSignature)
        );
        // A tampered signature byte.
        let mut bad = proof_for(&h, 3);
        bad.precommits[0].signature[0] ^= 0xFF;
        assert_eq!(
            client.verify_finality(&h, &bad),
            Err(LightClientError::BadSignature)
        );
        // A precommit from outside the set.
        let mut outsider = proof_for(&h, 3);
        let k = SigningKey::from_bytes(&[0x77; 32]);
        let pk = k.verifying_key().to_bytes();
        outsider.precommits[0] = LightPrecommit {
            voter: Address::from_pubkey(&pk),
            public_key: pk,
            signature: outsider.precommits[0].signature,
        };
        assert_eq!(
            client.verify_finality(&h, &outsider),
            Err(LightClientError::UnknownVoter)
        );
        // A precommit whose key does not derive to its voter.
        let mut mismatch = proof_for(&h, 3);
        mismatch.precommits[0].public_key = [0xEE; 32];
        assert!(matches!(
            client.verify_finality(&h, &mismatch),
            Err(LightClientError::SignerMismatch { .. })
        ));
    }

    #[test]
    fn light_client_does_not_double_count_duplicates() {
        let set = tracked_set(1, 0);
        let client = LightClient::new(&set);
        let h = header(1, 5);
        // The same validator three times: 100 power, not 300.
        let one = proof_for(&h, 1);
        let triple = FinalityProof {
            round: 0,
            precommits: vec![
                one.precommits[0].clone(),
                one.precommits[0].clone(),
                one.precommits[0].clone(),
            ],
        };
        assert_eq!(
            client.verify_finality(&h, &triple),
            Err(LightClientError::NoQuorum {
                have: 100,
                need: 267
            })
        );
    }

    #[test]
    fn light_client_enforces_staleness() {
        let set = tracked_set(1, 0);
        let client = LightClient::new(&set);
        let fresh = header(1, BRIDGE_SET_MAX_AGE_HEIGHTS);
        assert!(client.verify_header(&fresh, &proof_for(&fresh, 3)).is_ok());
        // One height past the bound: refused even with a valid
        // proof — fail-closed.
        let stale = header(1, BRIDGE_SET_MAX_AGE_HEIGHTS + 1);
        assert_eq!(
            client.verify_header(&stale, &proof_for(&stale, 3)),
            Err(LightClientError::StaleSet {
                as_of_height: 0,
                header_height: BRIDGE_SET_MAX_AGE_HEIGHTS + 1,
                max_age: BRIDGE_SET_MAX_AGE_HEIGHTS,
            })
        );
        // A header older than the set is stale too: a set from
        // the future cannot have finalized it.
        let old_set = tracked_set(1, 50);
        let old_client = LightClient::new(&old_set);
        let older = header(1, 49);
        assert!(matches!(
            old_client.verify_header(&older, &proof_for(&older, 3)),
            Err(LightClientError::StaleSet { .. })
        ));
        // But the raw finality check (no staleness) is what a
        // set update uses — it still verifies the stale header.
        assert!(client
            .verify_finality(&stale, &proof_for(&stale, 3))
            .is_ok());
    }

    #[test]
    fn finality_proof_encode_decode_roundtrip() {
        let h = header(1, 5);
        let proof = proof_for(&h, 3);
        assert_eq!(FinalityProof::decode(&proof.encode()).unwrap(), proof);
        // Trailing bytes rejected.
        let mut bytes = proof.encode();
        bytes.push(0);
        assert!(FinalityProof::decode(&bytes).is_err());
    }

    #[test]
    fn tracked_set_encode_decode_roundtrip() {
        let set = tracked_set(1, 7);
        let bytes = set.encode();
        let mut r = Reader::new(&bytes);
        assert_eq!(TrackedValidatorSet::decode_from(&mut r).unwrap(), set);
    }
}
