//! Canonical protocol types.
//!
//! Implements PROTOCOL_SPEC.md §1 and §2. All types have a single
//! canonical encoding; `encode`/`decode` are exact inverses and
//! `decode` rejects trailing bytes. There are no floats and no
//! `HashMap` anywhere in this module.
//!
//! Phase 1: addresses are derived from Ed25519 public keys
//! (ADR-006), blocks carry signed transactions, and the transaction
//! root is a Merkle tree (ADR-007).

use crate::bridge::{BridgeMessageKind, BridgeOp, BRIDGE_BODY_TAG};
use crate::encoding::{
    put_bytes, put_fixed, put_u128, put_u32, put_u64, put_u8, DecodeError, Reader,
};
use crate::hash::{sha256, sha256_multi, to_hex};
use crate::merkle::merkle_root;
use crate::vcr::{TaskSpec, MAX_EVIDENCE_LEN};
use ed25519_dalek::{Signer, Verifier};

/// Maximum memo length in a transaction (bytes).
pub const MAX_MEMO_LEN: usize = 256;

/// Chain identifier for local development only.
///
/// Bytes spell ASCII `SICASH`, followed by `0x00 0x01` (version 1).
/// No mainnet chain id is defined in Phase 0: there is no mainnet.
/// See PROTOCOL_SPEC.md §1.
pub const DEV_CHAIN_ID: u64 = 0x53_49_43_41_53_48_00_01;

/// Chain identifier for the public testnet (Phase 9).
///
/// Same `SICASH` prefix, suffix `0x00 0x02`. Testnet tokens on
/// this chain are worthless by design (PROTOCOL_SPEC.md §15);
/// signatures are chain-bound (ADR-008), so a transaction signed
/// for the local dev chain (suffix `0x01`) never verifies here
/// and vice versa. The chain id is a protocol constant so every
/// node that joins the public testnet agrees on it without
/// trusting a configuration file.
///
/// This was the chain id of the 28/11 public testnet. It is
/// superseded by `PUBLIC_TESTNET_CHAIN_ID_2` for the 2026-11-30
/// fresh launch (the 28/11 chain cannot be upgraded in place);
/// it is kept for that chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID: u64 = 0x53_49_43_41_53_48_00_02;

/// Chain identifier for the second public testnet (Phase 12
/// fresh launch, 2026-11-30).
///
/// Same `SICASH` prefix, suffix `0x00 0x03`. This is the chain
/// id of the fresh public testnet launched on the Phase 12
/// binary (Boss decision, 2026-11-30, decisions (a)–(d)): the
/// 28/11 chain (suffix `0x02`) runs the pre-Phase-10 binary and
/// cannot be upgraded in place (BlockHeader changed 156→196
/// bytes with `nonce` + `target`), so the new chain gets a new
/// id — reusing the old id would open cross-chain replay
/// (signatures are chain-bound, ADR-008). Testnet tokens on
/// this chain are worthless by design (PROTOCOL_SPEC.md §15).
///
/// This was the chain id of the 2026-11-30 public testnet. It
/// is superseded by `PUBLIC_TESTNET_CHAIN_ID_3` for the
/// 2026-12-01 fresh launch (the 2026-11-30 chain cannot be
/// upgraded in place); it is kept for that chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_2: u64 = 0x53_49_43_41_53_48_00_03;

/// Chain identifier for the third public testnet (Phase 13
/// fresh launch, 2026-12-01, Part D).
///
/// Same `SICASH` prefix, suffix `0x00 0x04`. This is the chain
/// id of the fresh public testnet launched on the Phase 13
/// binary (Boss decision, 2026-12-01): the 2026-11-30 chain
/// (suffix `0x03`) runs the Phase 12 binary and cannot be
/// upgraded in place (BlockHeader changed 196→228 bytes with
/// `proposer_pubkey`, ADR-091; the mining-mode state machine
/// is new), so the new chain gets a new id — reusing the old
/// id would open cross-chain replay (signatures are
/// chain-bound, ADR-008). Testnet tokens on this chain are
/// worthless by design (PROTOCOL_SPEC.md §15). Mining is live
/// from genesis on this chain (ADR-089/090–094).
///
/// This was the chain id of the 2026-12-01 public testnet. It
/// is superseded by `PUBLIC_TESTNET_CHAIN_ID_4` for the
/// 2026-12-02 fresh launch (the 2026-12-01 chain stalled at
/// height 732 by a consensus vote-split livelock, ADR-106,
/// and cannot be upgraded in place); it is kept for that
/// chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_3: u64 = 0x53_49_43_41_53_48_00_04;

/// Chain identifier for the fourth public testnet (vote-split
/// fix fresh launch, 2026-12-02, Part E).
///
/// Same `SICASH` prefix, suffix `0x00 0x05`. This is the chain
/// id of the fresh public testnet launched on the ADR-106
/// binary (Boss decision, 2026-12-02): the 2026-12-01 chain
/// (suffix `0x04`) stalled at height 732 by a consensus
/// vote-split livelock and cannot be upgraded in place
/// (liveness needs ALL validators on the fix — ADR-106), so
/// the new chain gets a new id — reusing the old id would
/// open cross-chain replay (signatures are chain-bound,
/// ADR-008). Testnet tokens on this chain are worthless by
/// design (PROTOCOL_SPEC.md §15). Mining is live from
/// genesis on this chain (ADR-089/090–094).
///
/// This was the chain id of the 2026-12-02 public testnet. It
/// is superseded by `PUBLIC_TESTNET_CHAIN_ID_5` for the
/// 2026-12-03 fresh launch (the 2026-12-02 chain wedged at
/// height 190 by a consensus vote-split livelock, ADR-107,
/// and cannot be upgraded in place); it is kept for that
/// chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_4: u64 = 0x53_49_43_41_53_48_00_05;

/// Chain identifier for the fifth public testnet (ADR-107
/// tie-break fresh launch, 2026-12-03, Part F).
///
/// Same `SICASH` prefix, suffix `0x00 0x06`. This is the chain
/// id of the fresh public testnet launched on the ADR-107
/// binary (Boss decision, 2026-12-03): the 2026-12-02 chain
/// (suffix `0x05`) wedged at height 190 by a consensus
/// vote-split livelock and cannot be upgraded in place
/// (liveness needs ALL validators on the fix — ADR-107), so
/// the new chain gets a new id — reusing the old id would
/// open cross-chain replay (signatures are chain-bound,
/// ADR-008). Testnet tokens on this chain are worthless by
/// design (PROTOCOL_SPEC.md §15). Mining is live from
/// genesis on this chain (ADR-089/090–094).
///
/// This was the chain id of the 2026-12-03 public testnet. It
/// is superseded by `PUBLIC_TESTNET_CHAIN_ID_6` for the
/// 2026-12-03 fresh launch (the 2026-12-03 chain wedged at
/// height 380 by a consensus proposal-vs-LOCK split livelock,
/// ADR-108, and cannot be upgraded in place); it is kept for
/// that chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_5: u64 = 0x53_49_43_41_53_48_00_06;

/// Chain identifier for the sixth public testnet (ADR-108
/// locked re-proposal fresh launch, 2026-12-03, Part G).
///
/// Same `SICASH` prefix, suffix `0x00 0x07`. This is the chain
/// id of the fresh public testnet launched on the ADR-108
/// binary (Boss decision, 2026-12-03): the 2026-12-03 chain
/// (suffix `0x06`) wedged at height 380 by a consensus
/// proposal-vs-LOCK split livelock and cannot be upgraded in
/// place (liveness needs ALL validators on the fix — ADR-108),
/// so the new chain gets a new id — reusing the old id would
/// open cross-chain replay (signatures are chain-bound,
/// ADR-008). Testnet tokens on this chain are worthless by
/// design (PROTOCOL_SPEC.md §15). Mining is live from
/// genesis on this chain (ADR-089/090–094).
///
/// This was the chain id of the 2026-12-03 public testnet. It
/// is superseded by `PUBLIC_TESTNET_CHAIN_ID_7` for the
/// 2026-12-04 fresh launch (the 2026-12-03 chain cannot take
/// late joiners: height 917 finalized with an EMPTY finality
/// proof, ADR-109, and cannot be repaired in place); it is
/// kept for that chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_6: u64 = 0x53_49_43_41_53_48_00_07;

/// Chain identifier for the seventh public testnet (ADR-109
/// empty-finality-proof fresh launch, 2026-12-04, Part H).
///
/// Same `SICASH` prefix, suffix `0x00 0x08`. This is the chain
/// id of the fresh public testnet launched on the ADR-109
/// binary (Boss decision, 2026-12-04): the 2026-12-03 chain
/// (suffix `0x07`) finalized height 917 with an empty finality
/// proof (ADR-109) so no late joiner can sync past it, and the
/// proof cannot be restored in place (the votes exist nowhere),
/// so the new chain gets a new id — reusing the old id would
/// open cross-chain replay (signatures are chain-bound,
/// ADR-008). Testnet tokens on this chain are worthless by
/// design (PROTOCOL_SPEC.md §15). Mining is live from
/// genesis on this chain (ADR-089/090–094).
///
/// This was the chain id of the 2026-12-04 public testnet. It
/// is superseded by `PUBLIC_TESTNET_CHAIN_ID_8` for the
/// 2026-12-06 fresh launch (the ADR-110 re-dial fix binary
/// cannot upgrade the live chain in place); it is kept for
/// that chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_7: u64 = 0x53_49_43_41_53_48_00_08;

/// Chain identifier for the eighth public testnet (ADR-110
/// re-dial fresh launch, 2026-12-06, Part I).
///
/// Same `SICASH` prefix, suffix `0x00 0x09`. This is the chain
/// id of the fresh public testnet launched on the ADR-110
/// binary (Boss decision, 2026-12-06): the 2026-12-04 chain
/// (suffix `0x08`) cannot be upgraded in place, so the new
/// chain gets a new id — reusing the old id would open
/// cross-chain replay (signatures are chain-bound, ADR-008).
/// Testnet tokens on this chain are worthless by design
/// (PROTOCOL_SPEC.md §15). Mining is live from genesis on
/// this chain (ADR-089/090–094).
///
/// This chain is superseded by `PUBLIC_TESTNET_CHAIN_ID_9` for
/// the 2026-12-06 fresh launch (the Part J 10x binary —
/// ADR-111–116 — cannot upgrade the live chain in place); it
/// is kept for that chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_8: u64 = 0x53_49_43_41_53_48_00_09;

/// Chain identifier for the ninth public testnet (Part J 10x
/// fresh launch, 2026-12-06, Part J — NOT launched yet).
///
/// Same `SICASH` prefix, suffix `0x00 0x0A`. This is the chain
/// id of the fresh public testnet for the Part J binary
/// (ADR-111 round-resync, ADR-112 vote-driven advance, ADR-113
/// peer mesh, ADR-114 re-dial, ADR-115 exact-division DAA,
/// ADR-116 miner chunk): the 2026-12-06 Part I chain (suffix
/// `0x09`) cannot be upgraded in place — ADR-115 changes the
/// PoW validity rule itself — so the new chain gets a new id;
/// reusing the old id would open cross-chain replay
/// (signatures are chain-bound, ADR-008). Launch needs Boss's
/// explicit decision, like every launch. Testnet tokens on this
/// chain are worthless by design (PROTOCOL_SPEC.md §15).
/// Mining is live from genesis on this chain (ADR-089/090–094).
///
/// This chain (Part J, launched 2026-12-07) is superseded by
/// `PUBLIC_TESTNET_CHAIN_ID_10` for the 2026-12-14 fresh launch
/// (Part K — ADR-122 + ADR-123 cannot upgrade the live chain in
/// place); it is kept for that chain's history.
pub const PUBLIC_TESTNET_CHAIN_ID_9: u64 = 0x53_49_43_41_53_48_00_0A;

/// Chain identifier for the tenth public testnet (Part K fresh
/// launch, 2026-12-14, ships ADR-122 + ADR-123).
///
/// Same `SICASH` prefix, suffix `0x00 0x0B`. This is the chain
/// id of the fresh public testnet launched on the ADR-122 +
/// ADR-123 binary (Boss decision, 2026-12-14): ADR-122 is the
/// external-audit fix batch (13 PoC-confirmed findings incl.
/// E-03 self-transfer mint; adds Unbond txs 0x04/0x05 and
/// protocol-version rejection — wire/consensus changes) and
/// ADR-123 fixes the orphaned-lock liveness wedge found live
/// on Part J at height 9413. The 2026-12-07 Part J chain
/// (suffix `0x0A`) cannot be upgraded in place, so the new
/// chain gets a new id — reusing the old id would open
/// cross-chain replay (signatures are chain-bound, ADR-008).
/// Testnet tokens on this chain are worthless by design
/// (PROTOCOL_SPEC.md §15). Mining is live from genesis on
/// this chain (ADR-089/090–094).
pub const PUBLIC_TESTNET_CHAIN_ID_10: u64 = 0x53_49_43_41_53_48_00_0B;

/// Domain separator for address derivation (ADR-006).
pub const ADDRESS_DOMAIN: &[u8] = b"sicash-address-v1";

/// Domain separator for transaction signing payloads (ADR-008).
pub const TX_SIGN_DOMAIN: &[u8] = b"sicash-tx-v1";

/// A 32-byte hash (SHA-256 output).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    /// The all-zero hash.
    pub fn zero() -> Self {
        Self([0u8; 32])
    }

    /// SHA-256 of `data`.
    pub fn of(data: &[u8]) -> Self {
        Self(sha256(data))
    }

    /// Lowercase hex, no `0x` prefix.
    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }
}

impl std::fmt::Display for Hash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// A 32-byte account address.
///
/// Derived from an Ed25519 public key (ADR-006, decided in Phase 1):
/// `SHA-256(b"sicash-address-v1" || public_key)`. The domain
/// separator keeps an address distinct from a bare hash of the same
/// key (for example the node id, which is `SHA-256(public_key)`),
/// so one byte string can never be mistaken for the other kind of
/// identifier. The full 32 bytes are kept: truncation to 20 bytes
/// was considered and rejected (see ADR-006).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Address(pub [u8; 32]);

impl Address {
    /// Derive an address from an Ed25519 public key.
    /// `SHA-256(b"sicash-address-v1" || public_key)`.
    pub fn from_pubkey(public_key: &[u8; 32]) -> Self {
        Self(sha256_multi(&[ADDRESS_DOMAIN, public_key]))
    }

    /// Lowercase hex, no `0x` prefix.
    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// An amount of SICASH in the smallest unit.
///
/// The protocol defines no fixed maximum supply (see master plan §1).
/// Arithmetic is checked: overflow is an error, never a wrap.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Amount(pub u128);

impl Amount {
    /// Zero amount.
    pub const ZERO: Amount = Amount(0);

    /// Checked addition; `None` on overflow.
    pub fn checked_add(self, other: Amount) -> Option<Amount> {
        self.0.checked_add(other.0).map(Amount)
    }

    /// Checked subtraction; `None` if the result would be negative.
    pub fn checked_sub(self, other: Amount) -> Option<Amount> {
        self.0.checked_sub(other.0).map(Amount)
    }
}

/// What a transaction does. Phase 0–3 had transfers only; Phase 4
/// adds VCR operations (ADR-019); Phase 8 adds bridge operations
/// (ADR-040). The tag byte is part of the canonical encoding:
/// `Transfer` is 0x00, `Vcr` is 0x01, `Bridge` is 0x02, `Bond`
/// is 0x03 (Phase 10, ADR-051), `Unbond` is 0x04 and
/// `CompleteUnbond` is 0x05 (audit fix E-05). New bodies are
/// added as new tags, never by renumbering.
///
/// Every transaction — transfer, VCR, bridge, bond, or unbond —
/// consumes the sender's nonce, so no signed transaction can be
/// replayed (the account nonce moves on), and every transaction
/// is signed under the chain-bound payload (ADR-008).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxBody {
    /// A value transfer.
    Transfer { recipient: Address, amount: Amount },
    /// A VCR operation (task / claim / verify / dispute).
    Vcr(VcrOp),
    /// A bridge operation (lock / mint / burn / release).
    Bridge(BridgeOp),
    /// A stake bond: move `amount` from the sender's spendable
    /// balance into bonded stake (Phase 10, ADR-051). The
    /// `pubkey` must derive to the sender's address (only
    /// self-bonding exists: the bonder is the validator). A
    /// first bond creates the validator record; a later bond
    /// tops it up. Bonded stake counts as voting power.
    Bond { pubkey: [u8; 32], amount: Amount },
    /// Start unbonding `amount` of the sender's bonded stake
    /// (audit fix E-05): the amount leaves voting power at once
    /// and matures at `current_epoch + UNBONDING_DELAY_EPOCHS`
    /// (ADR-079). Only one pending unbond per validator at a
    /// time. The sender is the validator (only self-unbonding
    /// exists, like self-bonding).
    Unbond { amount: Amount },
    /// Complete the sender's matured unbond (audit fix E-05):
    /// the locked amount returns to the sender's spendable
    /// balance. Carries no fields — the amount and maturity are
    /// read from the sender's validator record.
    CompleteUnbond,
}

/// Bond transaction body tag (Phase 10, ADR-051). Tags 0x00
/// (transfer), 0x01 (VCR), and 0x02 (bridge) are taken.
pub const BOND_BODY_TAG: u8 = 0x03;

/// Unbond transaction body tag (audit fix E-05).
pub const UNBOND_BODY_TAG: u8 = 0x04;

/// Complete-unbond transaction body tag (audit fix E-05).
pub const COMPLETE_UNBOND_BODY_TAG: u8 = 0x05;

impl TxBody {
    /// Canonical encoding: `tag(u8) || body`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            TxBody::Transfer { recipient, amount } => {
                put_u8(&mut out, 0x00);
                put_fixed(&mut out, &recipient.0);
                put_u128(&mut out, amount.0);
            }
            TxBody::Vcr(op) => {
                put_u8(&mut out, 0x01);
                out.extend_from_slice(&op.encode());
            }
            TxBody::Bridge(op) => {
                put_u8(&mut out, BRIDGE_BODY_TAG);
                out.extend_from_slice(&op.encode());
            }
            TxBody::Bond { pubkey, amount } => {
                put_u8(&mut out, BOND_BODY_TAG);
                put_fixed(&mut out, pubkey);
                put_u128(&mut out, amount.0);
            }
            TxBody::Unbond { amount } => {
                put_u8(&mut out, UNBOND_BODY_TAG);
                put_u128(&mut out, amount.0);
            }
            TxBody::CompleteUnbond => {
                put_u8(&mut out, COMPLETE_UNBOND_BODY_TAG);
            }
        }
        out
    }

    /// Decode from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0x00 => Ok(TxBody::Transfer {
                recipient: Address(r.fixed()?),
                amount: Amount(r.u128()?),
            }),
            0x01 => Ok(TxBody::Vcr(VcrOp::decode_from(r)?)),
            0x02 => Ok(TxBody::Bridge(BridgeOp::decode_from(r)?)),
            BOND_BODY_TAG => Ok(TxBody::Bond {
                pubkey: r.fixed()?,
                amount: Amount(r.u128()?),
            }),
            UNBOND_BODY_TAG => Ok(TxBody::Unbond {
                amount: Amount(r.u128()?),
            }),
            COMPLETE_UNBOND_BODY_TAG => Ok(TxBody::CompleteUnbond),
            _ => Err(DecodeError::InvalidValue("unknown tx body tag")),
        }
    }
}

/// A VCR operation carried by a transaction (Phase 4, ADR-019).
///
/// - `TaskCreate` registers a task in the registry.
/// - `ClaimSubmit` submits evidence for a task (stored in state so
///   any node can re-run the adapter later).
/// - `ClaimVerify` asks the chain to run the adapter on a submitted
///   claim. The submitter must not be the claimant (no
///   self-approval); the adapter, not any person, decides.
/// - `ClaimDispute` challenges a verified claim. `Reverification`
///   re-runs the adapter (and can revoke the point if it now
///   fails); `CopiedEvidence` alleges the evidence was copied
///   rather than computed — the protocol records the allegation
///   but cannot adjudicate it (ADR-022, the B4 limit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VcrOp {
    TaskCreate {
        spec: TaskSpec,
    },
    ClaimSubmit {
        task_id: Hash,
        evidence: Vec<u8>,
    },
    ClaimVerify {
        claim_id: Hash,
    },
    ClaimDispute {
        claim_id: Hash,
        reason: DisputeReason,
    },
}

impl VcrOp {
    /// Canonical encoding: `op_tag(u8) || fields`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            VcrOp::TaskCreate { spec } => {
                put_u8(&mut out, 0x00);
                out.extend_from_slice(&spec.encode());
            }
            VcrOp::ClaimSubmit { task_id, evidence } => {
                put_u8(&mut out, 0x01);
                put_fixed(&mut out, &task_id.0);
                put_bytes(&mut out, evidence);
            }
            VcrOp::ClaimVerify { claim_id } => {
                put_u8(&mut out, 0x02);
                put_fixed(&mut out, &claim_id.0);
            }
            VcrOp::ClaimDispute { claim_id, reason } => {
                put_u8(&mut out, 0x03);
                put_fixed(&mut out, &claim_id.0);
                put_u8(&mut out, reason.tag());
            }
        }
        out
    }

    /// Decode from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0x00 => Ok(VcrOp::TaskCreate {
                spec: TaskSpec::decode_from(r)?,
            }),
            0x01 => Ok(VcrOp::ClaimSubmit {
                task_id: Hash(r.fixed()?),
                evidence: r.bytes(MAX_EVIDENCE_LEN)?,
            }),
            0x02 => Ok(VcrOp::ClaimVerify {
                claim_id: Hash(r.fixed()?),
            }),
            0x03 => Ok(VcrOp::ClaimDispute {
                claim_id: Hash(r.fixed()?),
                reason: DisputeReason::from_tag(r.u8()?)?,
            }),
            _ => Err(DecodeError::InvalidValue("unknown VCR op tag")),
        }
    }
}

/// The reason for a dispute. `Reverification` is adjudicable
/// on-chain (the adapter is re-run); `CopiedEvidence` is not
/// (see `VcrOp::ClaimDispute` and ADR-022).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisputeReason {
    /// Re-run the adapter on the stored evidence.
    Reverification = 0,
    /// Allege the evidence was copied, not computed. Recorded,
    /// never adjudicated (the protocol cannot tell).
    CopiedEvidence = 1,
}

impl DisputeReason {
    pub fn tag(self) -> u8 {
        self as u8
    }

    pub fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            0 => Ok(DisputeReason::Reverification),
            1 => Ok(DisputeReason::CopiedEvidence),
            _ => Err(DecodeError::InvalidValue("unknown dispute reason tag")),
        }
    }
}

/// A value transfer between two addresses, or a VCR operation.
///
/// Canonical encoding (PROTOCOL_SPEC.md §2, Phase 4):
/// `sender(32) || nonce(u64 BE) || memo_len(u32 BE) || memo ||
/// body_tag(u8) || body`.
///
/// A `Transaction` on its own is unsigned and never appears in a
/// block. What appears in blocks is a [`SignedTransaction`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    pub sender: Address,
    pub nonce: u64,
    /// Free-form memo, at most [`MAX_MEMO_LEN`] bytes.
    pub memo: Vec<u8>,
    /// What the transaction does.
    pub body: TxBody,
}

/// Transaction validation failures (semantic, not encoding).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidationError {
    /// Amount must be greater than zero.
    ZeroAmount,
    /// Memo exceeds [`MAX_MEMO_LEN`] bytes.
    MemoTooLong { len: usize },
    /// Claim evidence is empty.
    EmptyEvidence,
    /// Claim evidence exceeds [`MAX_EVIDENCE_LEN`] bytes.
    EvidenceTooLong { len: usize },
    /// A task specification is malformed.
    InvalidTaskSpec(&'static str),
    /// A bridge operation is malformed.
    InvalidBridgeOp(&'static str),
    /// A bond's public key does not derive to the sender's
    /// address (only self-bonding exists).
    PubkeyAddressMismatch,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValidationError::ZeroAmount => write!(f, "amount must be greater than zero"),
            ValidationError::MemoTooLong { len } => {
                write!(f, "memo length {len} exceeds maximum {MAX_MEMO_LEN}")
            }
            ValidationError::EmptyEvidence => write!(f, "claim evidence is empty"),
            ValidationError::EvidenceTooLong { len } => {
                write!(
                    f,
                    "claim evidence length {len} exceeds maximum {MAX_EVIDENCE_LEN}"
                )
            }
            ValidationError::InvalidTaskSpec(msg) => {
                write!(f, "invalid task spec: {msg}")
            }
            ValidationError::InvalidBridgeOp(msg) => {
                write!(f, "invalid bridge operation: {msg}")
            }
            ValidationError::PubkeyAddressMismatch => {
                write!(f, "bond public key does not derive to the sender's address")
            }
        }
    }
}

impl std::error::Error for ValidationError {}

impl Transaction {
    /// Validate semantic rules (does not check balances or nonces;
    /// that is the state machine's job). The checks are
    /// body-dependent: a transfer needs a positive amount; a VCR
    /// operation needs a well-formed spec or bounded evidence; a
    /// bridge operation needs a positive amount, distinct chains,
    /// and a message kind that matches the operation.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.memo.len() > MAX_MEMO_LEN {
            return Err(ValidationError::MemoTooLong {
                len: self.memo.len(),
            });
        }
        match &self.body {
            TxBody::Transfer { amount, .. } => {
                if amount.0 == 0 {
                    return Err(ValidationError::ZeroAmount);
                }
                Ok(())
            }
            TxBody::Vcr(op) => match op {
                VcrOp::TaskCreate { spec } => {
                    spec.validate().map_err(ValidationError::InvalidTaskSpec)
                }
                VcrOp::ClaimSubmit { evidence, .. } => {
                    if evidence.is_empty() {
                        return Err(ValidationError::EmptyEvidence);
                    }
                    if evidence.len() > MAX_EVIDENCE_LEN {
                        return Err(ValidationError::EvidenceTooLong {
                            len: evidence.len(),
                        });
                    }
                    Ok(())
                }
                VcrOp::ClaimVerify { .. } | VcrOp::ClaimDispute { .. } => Ok(()),
            },
            TxBody::Bridge(op) => match op {
                BridgeOp::Lock { amount, .. } | BridgeOp::Burn { amount, .. } => {
                    if amount.0 == 0 {
                        return Err(ValidationError::ZeroAmount);
                    }
                    Ok(())
                }
                BridgeOp::Mint { message, .. } => {
                    if message.kind != BridgeMessageKind::Lock {
                        return Err(ValidationError::InvalidBridgeOp(
                            "mint message is not a lock",
                        ));
                    }
                    Self::validate_bridge_message(message)
                }
                BridgeOp::Release { message, .. } => {
                    if message.kind != BridgeMessageKind::Burn {
                        return Err(ValidationError::InvalidBridgeOp(
                            "release message is not a burn",
                        ));
                    }
                    Self::validate_bridge_message(message)
                }
                BridgeOp::SetUpdate {
                    src_chain_id,
                    new_set,
                    ..
                } => {
                    // Shape only: the state machine verifies the
                    // proof, the chain binding, and the advance
                    // (ADR-055). A set update for a chain must
                    // name that chain, and the new set must not
                    // be empty.
                    if new_set.chain_id != *src_chain_id {
                        return Err(ValidationError::InvalidBridgeOp(
                            "set update names a different chain than its new set",
                        ));
                    }
                    if new_set.validators.is_empty() {
                        return Err(ValidationError::InvalidBridgeOp(
                            "set update carries an empty validator set",
                        ));
                    }
                    Ok(())
                }
            },
            TxBody::Bond { pubkey, amount } => {
                if amount.0 == 0 {
                    return Err(ValidationError::ZeroAmount);
                }
                // Only self-bonding exists: the bond's key must
                // derive to the sender (ADR-006). `State::bond`
                // enforces this again at apply time; checking
                // here keeps a mismatched bond out of the
                // mempool.
                if Address::from_pubkey(pubkey) != self.sender {
                    return Err(ValidationError::PubkeyAddressMismatch);
                }
                Ok(())
            }
            TxBody::Unbond { amount } => {
                if amount.0 == 0 {
                    return Err(ValidationError::ZeroAmount);
                }
                Ok(())
            }
            TxBody::CompleteUnbond => Ok(()),
        }
    }

    /// Shared shape checks for a mint/release message: a positive
    /// amount, and two distinct chains (a bridge to the same
    /// chain is nonsense). The state machine verifies the rest
    /// (certificate, inclusion, replay, supply).
    fn validate_bridge_message(
        message: &crate::bridge::BridgeMessage,
    ) -> Result<(), ValidationError> {
        if message.amount.0 == 0 {
            return Err(ValidationError::ZeroAmount);
        }
        if message.src_chain_id == message.dest_chain_id {
            return Err(ValidationError::InvalidBridgeOp(
                "source and destination chains must differ",
            ));
        }
        Ok(())
    }

    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + 8 + 4 + self.memo.len() + 1);
        put_fixed(&mut out, &self.sender.0);
        put_u64(&mut out, self.nonce);
        put_bytes(&mut out, &self.memo);
        out.extend_from_slice(&self.body.encode());
        out
    }

    /// Decode one transaction from the reader's current position.
    /// Each transaction is self-delimiting (its memo and evidence
    /// are length-prefixed), so sequential decoding is
    /// unambiguous.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let sender = Address(r.fixed()?);
        let nonce = r.u64()?;
        let memo = r.bytes(MAX_MEMO_LEN)?;
        let body = TxBody::decode_from(r)?;
        Ok(Self {
            sender,
            nonce,
            memo,
            body,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes and
    /// over-long memos.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let tx = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(tx)
    }

    /// Transaction hash: SHA-256 of the canonical encoding.
    pub fn hash(&self) -> Hash {
        Hash::of(&self.encode())
    }
}

/// Signature verification failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignatureError {
    /// The public key does not derive to the transaction's sender
    /// address: someone else's key signed a transaction that claims
    /// a different sender.
    SignerMismatch { expected: Address, got: Address },
    /// The public key bytes are not a valid Ed25519 point.
    InvalidPublicKey,
    /// The signature does not verify for the signing payload.
    BadSignature,
}

impl std::fmt::Display for SignatureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignatureError::SignerMismatch { expected, got } => write!(
                f,
                "signer mismatch: transaction sender is {expected}, but the key derives to {got}"
            ),
            SignatureError::InvalidPublicKey => {
                write!(f, "public key is not a valid Ed25519 point")
            }
            SignatureError::BadSignature => {
                write!(f, "signature does not verify")
            }
        }
    }
}

impl std::error::Error for SignatureError {}

/// A transaction with its Ed25519 signature and the signer's public
/// key. This is what appears in blocks (PROTOCOL_SPEC.md §2.2).
///
/// Canonical encoding: `tx.encode() || signature(64) || public_key(32)`.
///
/// The signed payload is `b"sicash-tx-v1" || chain_id(u64 BE) ||
/// tx.encode()`: the domain separator keeps transaction signatures
/// distinct from any other signed bytes, and the chain id binds the
/// signature to one chain, so a signature cannot be replayed on
/// another chain running the same software.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedTransaction {
    pub tx: Transaction,
    pub signature: [u8; 64],
    pub public_key: [u8; 32],
}

impl SignedTransaction {
    /// The bytes that are signed: domain separator, chain id, and
    /// the canonical transaction encoding.
    pub fn signing_payload(chain_id: u64, tx: &Transaction) -> Vec<u8> {
        let mut out = TX_SIGN_DOMAIN.to_vec();
        put_u64(&mut out, chain_id);
        out.extend_from_slice(&tx.encode());
        out
    }

    /// Sign a transaction with an Ed25519 signing key.
    pub fn sign(chain_id: u64, tx: Transaction, signing_key: &ed25519_dalek::SigningKey) -> Self {
        let payload = Self::signing_payload(chain_id, &tx);
        let signature = signing_key.sign(&payload);
        Self {
            tx,
            signature: signature.to_bytes(),
            public_key: signing_key.verifying_key().to_bytes(),
        }
    }

    /// Verify the signature. Checks, in order:
    /// 1. The public key derives to the transaction's sender
    ///    address (`SignerMismatch` otherwise).
    /// 2. The public key is a valid Ed25519 point
    ///    (`InvalidPublicKey` otherwise).
    /// 3. The signature verifies for the chain-bound signing
    ///    payload (`BadSignature` otherwise).
    pub fn verify(&self, chain_id: u64) -> Result<(), SignatureError> {
        let derived = Address::from_pubkey(&self.public_key);
        if derived != self.tx.sender {
            return Err(SignatureError::SignerMismatch {
                expected: self.tx.sender,
                got: derived,
            });
        }
        let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&self.public_key)
            .map_err(|_| SignatureError::InvalidPublicKey)?;
        let signature = ed25519_dalek::Signature::from_bytes(&self.signature);
        verifying_key
            .verify(&Self::signing_payload(chain_id, &self.tx), &signature)
            .map_err(|_| SignatureError::BadSignature)
    }

    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.tx.encode();
        put_fixed(&mut out, &self.signature);
        put_fixed(&mut out, &self.public_key);
        out
    }

    /// Decode one signed transaction from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tx = Transaction::decode_from(r)?;
        let signature = r.fixed()?;
        let public_key = r.fixed()?;
        Ok(Self {
            tx,
            signature,
            public_key,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let stx = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(stx)
    }

    /// Signed-transaction hash: SHA-256 of the canonical encoding
    /// (transaction, signature, and public key). This is the Merkle
    /// leaf for the transaction root, so the root commits to the
    /// signatures as well as the transaction bodies.
    pub fn hash(&self) -> Hash {
        Hash::of(&self.encode())
    }
}

/// A block header.
///
/// Canonical encoding (PROTOCOL_SPEC.md §2), fixed field order:
/// `protocol_version(u32 BE) || chain_id(u64 BE) || height(u64 BE)
///  || prev_hash(32) || tx_root(32) || state_root(32)
///  || timestamp(u64 BE) || proposer(32) || proposer_pubkey(32)
///  || nonce(u64 BE) || target(32)`. Total: 228 bytes.
///
/// The protocol version is the FIRST field so a client can tell
/// which canonical rule set produced a block by reading its first
/// four bytes (B3, ADR-056). A node rejects a block whose version
/// differs from `PROTOCOL_VERSION`.
///
/// Phase 13 (breaking): `proposer_pubkey` is added after
/// `proposer` (196 → 228 bytes). `State::credit_block_reward`
/// needs the miner's pubkey to create the `ValidatorRecord` on
/// first credit, and the pubkey must be recoverable from the
/// block alone (replay has no network sender). A chain on this
/// binary needs a fresh launch; the live Part C chain is NOT
/// compatible and is NOT touched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockHeader {
    pub protocol_version: u32,
    pub chain_id: u64,
    pub height: u64,
    pub prev_hash: Hash,
    pub tx_root: Hash,
    pub state_root: Hash,
    /// Unix seconds. Consensus does not trust this value; it is
    /// informational in Phase 0 (see OPEN_QUESTIONS.md Q-12).
    pub timestamp: u64,
    pub proposer: Address,
    /// The proposer's Ed25519 public key (Phase 13): must derive
    /// to `proposer` (ADR-006) on any block that credits a PoW
    /// block reward. Included in the PoW input
    /// (`encode_without_nonce`), binding the miner's identity
    /// into the solution. Zero on BFT/PoS blocks, which credit
    /// no reward and do not check it.
    pub proposer_pubkey: [u8; 32],
    /// PoW nonce (Phase 12, ADR-061/083): the miner varies this
    /// to find a RandomX hash below `target`. Zero in BFT mode
    /// (the BFT consensus does not mine).
    pub nonce: u64,
    /// PoW target (Phase 12, ADR-062/083): a RandomX hash is valid
    /// when it is strictly less than this value (big-endian). Set
    /// from the block DAA (`block_daa::target_from_difficulty`).
    /// All-`0xFF` in BFT mode (any hash passes; not checked).
    pub target: [u8; 32],
}

/// The protocol version this binary speaks (B3, ADR-056). One
/// number for the whole protocol: consensus rules, encodings, and
/// wire format. A breaking change bumps it; a compatible change
/// does not. Version rule for now is exact equality.
pub const PROTOCOL_VERSION: u32 = 1;

/// Canonical header size in bytes: 156 (Phase 10, ADR-056) + 8
/// (nonce) + 32 (target) = 196 (Phase 12, ADR-083) + 32
/// (proposer_pubkey) = 228 (Phase 13, breaking).
pub const BLOCK_HEADER_LEN: usize = 4 + 8 + 8 + 32 + 32 + 32 + 8 + 32 + 32 + 8 + 32;

impl BlockHeader {
    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(BLOCK_HEADER_LEN);
        put_u32(&mut out, self.protocol_version);
        put_u64(&mut out, self.chain_id);
        put_u64(&mut out, self.height);
        put_fixed(&mut out, &self.prev_hash.0);
        put_fixed(&mut out, &self.tx_root.0);
        put_fixed(&mut out, &self.state_root.0);
        put_u64(&mut out, self.timestamp);
        put_fixed(&mut out, &self.proposer.0);
        put_fixed(&mut out, &self.proposer_pubkey);
        put_u64(&mut out, self.nonce);
        put_fixed(&mut out, &self.target);
        out
    }

    /// Encoding for the PoW input (Phase 12, ADR-083): the
    /// canonical encoding with the nonce field excluded. The
    /// RandomX input is `encode_without_nonce() || nonce_le`
    /// (see `sicash_pow::pow_input`): the nonce is appended by
    /// the miner/verifier, never hashed twice. The target stays
    /// in the input, binding the miner to the target.
    pub fn encode_without_nonce(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(BLOCK_HEADER_LEN - 8);
        put_u32(&mut out, self.protocol_version);
        put_u64(&mut out, self.chain_id);
        put_u64(&mut out, self.height);
        put_fixed(&mut out, &self.prev_hash.0);
        put_fixed(&mut out, &self.tx_root.0);
        put_fixed(&mut out, &self.state_root.0);
        put_u64(&mut out, self.timestamp);
        put_fixed(&mut out, &self.proposer.0);
        // Phase 13: the proposer pubkey IS in the PoW input —
        // it binds the miner's identity into the solution, so a
        // solution found for one miner cannot be replayed by
        // another.
        put_fixed(&mut out, &self.proposer_pubkey);
        put_fixed(&mut out, &self.target);
        out
    }

    /// Decode one header from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let protocol_version = r.u32()?;
        let chain_id = r.u64()?;
        let height = r.u64()?;
        let prev_hash = Hash(r.fixed()?);
        let tx_root = Hash(r.fixed()?);
        let state_root = Hash(r.fixed()?);
        let timestamp = r.u64()?;
        let proposer = Address(r.fixed()?);
        let proposer_pubkey: [u8; 32] = r.fixed()?;
        let nonce = r.u64()?;
        let target: [u8; 32] = r.fixed()?;
        Ok(Self {
            protocol_version,
            chain_id,
            height,
            prev_hash,
            tx_root,
            state_root,
            timestamp,
            proposer,
            proposer_pubkey,
            nonce,
            target,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let h = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(h)
    }

    /// Block hash: SHA-256 of the canonical header encoding.
    pub fn hash(&self) -> Hash {
        Hash::of(&self.encode())
    }
}

/// Maximum transactions in one block (ADR-032). A consensus
/// bound, enforced by `Block::decode` and `State::apply_block`
/// (audit fixes E-02/E-07): the mempool's drain limit is the
/// same number, re-exported from here so the two can never
/// drift apart.
pub const MAX_BLOCK_TXS: usize = 100;

/// Smallest possible canonical encoding of a signed transaction:
/// `sender(32) || nonce(8) || memo_len(4) || body_tag(1) ||
/// signature(64) || public_key(32)` with an empty memo and the
/// field-less `CompleteUnbond` body. `Block::decode` uses it to
/// reject a declared transaction count that cannot fit in the
/// remaining input BEFORE allocating for it (audit fix E-02).
pub const MIN_SIGNED_TX_LEN: usize = 32 + 8 + 4 + 1 + 64 + 32;

/// A block: header plus its signed transactions.
///
/// Canonical encoding: `header || tx_count(u32 BE) || tx_1 || ...`.
/// Each signed transaction is self-delimiting, so concatenated
/// encodings are unambiguous.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub header: BlockHeader,
    pub transactions: Vec<SignedTransaction>,
}

impl Block {
    /// Transaction root: the Merkle root (ADR-007) over the signed
    /// transaction hashes, in block order. For an empty block it is
    /// SHA-256 of the empty input.
    pub fn compute_tx_root(txs: &[SignedTransaction]) -> Hash {
        let hashes: Vec<Hash> = txs.iter().map(|t| t.hash()).collect();
        merkle_root(&hashes)
    }

    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.header.encode();
        put_u32(&mut out, self.transactions.len() as u32);
        for tx in &self.transactions {
            out.extend_from_slice(&tx.encode());
        }
        out
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    ///
    /// The declared transaction count is checked BEFORE any
    /// allocation (audit fix E-02): a count that cannot fit in
    /// the remaining input at the minimum signed-transaction
    /// size, or that exceeds [`MAX_BLOCK_TXS`], is rejected
    /// instead of sizing a `Vec` from an attacker-chosen count.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let header = BlockHeader::decode_from(&mut r)?;
        let count = r.u32()? as usize;
        if count > r.remaining() / MIN_SIGNED_TX_LEN {
            return Err(DecodeError::LengthTooLarge {
                declared: count,
                remaining: r.remaining(),
            });
        }
        if count > MAX_BLOCK_TXS {
            return Err(DecodeError::InvalidValue(
                "block transaction count exceeds the maximum",
            ));
        }
        let mut transactions = Vec::with_capacity(count);
        for _ in 0..count {
            transactions.push(SignedTransaction::decode_from(&mut r)?);
        }
        r.finish()?;
        Ok(Self {
            header,
            transactions,
        })
    }

    /// Block hash is the header hash.
    pub fn hash(&self) -> Hash {
        self.header.hash()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn addr(b: u8) -> Address {
        Address([b; 32])
    }

    fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn sample_tx() -> Transaction {
        Transaction {
            sender: addr(0x01),
            nonce: 7,
            memo: b"hello".to_vec(),
            body: TxBody::Transfer {
                recipient: addr(0x02),
                amount: Amount(1_000),
            },
        }
    }

    fn sample_signed_tx() -> SignedTransaction {
        let key = signing_key(0x11);
        let mut tx = sample_tx();
        tx.sender = Address::from_pubkey(&key.verifying_key().to_bytes());
        SignedTransaction::sign(DEV_CHAIN_ID, tx, &key)
    }

    #[test]
    fn dev_chain_id_spells_sicash() {
        assert_eq!(&DEV_CHAIN_ID.to_be_bytes()[..6], b"SICASH");
        assert_ne!(DEV_CHAIN_ID, 0);
    }

    #[test]
    fn public_testnet_chain_id_is_distinct_from_dev() {
        // Phase 9: same `SICASH` prefix, suffix 0x02. A
        // transaction signed for one chain never verifies on the
        // other (ADR-008 chain binding), so the two testnets
        // cannot be confused.
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID, 0x53_49_43_41_53_48_00_02u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID, 0);
    }

    #[test]
    fn public_testnet_chain_id_3_is_the_fresh_launch_id() {
        // Phase 13 fresh launch (2026-12-01, Boss decision,
        // Part D): same `SICASH` prefix, suffix 0x04, decimal
        // 6001401926297059332. The 2026-11-30 chain (suffix
        // 0x03) cannot be upgraded in place (BlockHeader
        // 196→228 bytes with `proposer_pubkey`, ADR-091; the
        // mining-mode state machine is new), so the new chain
        // gets a new id — reusing the old id would open
        // cross-chain replay (ADR-008 chain binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_3.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_3, 0x53_49_43_41_53_48_00_04u64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_3, 6_001_401_926_297_059_332u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_3, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_3, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_3, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_3, 0);
    }

    #[test]
    fn public_testnet_chain_id_4_is_the_fresh_launch_id() {
        // Vote-split fix fresh launch (2026-12-02, Boss decision,
        // Part E): same `SICASH` prefix, suffix 0x05, decimal
        // 6001401926297059333. The 2026-12-01 chain (suffix
        // 0x04) stalled at height 732 by a consensus vote-split
        // livelock (ADR-106) and cannot be upgraded in place
        // (liveness needs ALL validators on the fix), so the new
        // chain gets a new id — reusing the old id would open
        // cross-chain replay (ADR-008 chain binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_4.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_4, 0x53_49_43_41_53_48_00_05u64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_4, 6_001_401_926_297_059_333u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_4, PUBLIC_TESTNET_CHAIN_ID_3);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_4, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_4, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_4, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_4, 0);
    }

    #[test]
    fn public_testnet_chain_id_5_is_the_fresh_launch_id() {
        // ADR-107 tie-break fresh launch (2026-12-03, Boss decision,
        // Part F): same `SICASH` prefix, suffix 0x06, decimal
        // 6001401926297059334. The 2026-12-02 chain (suffix
        // 0x05) wedged at height 190 by a consensus vote-split
        // livelock (ADR-107) and cannot be upgraded in place
        // (liveness needs ALL validators on the fix), so the new
        // chain gets a new id — reusing the old id would open
        // cross-chain replay (ADR-008 chain binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_5.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_5, 0x53_49_43_41_53_48_00_06u64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_5, 6_001_401_926_297_059_334u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_5, PUBLIC_TESTNET_CHAIN_ID_4);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_5, PUBLIC_TESTNET_CHAIN_ID_3);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_5, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_5, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_5, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_5, 0);
    }

    #[test]
    fn public_testnet_chain_id_6_is_the_fresh_launch_id() {
        // ADR-108 locked re-proposal fresh launch (2026-12-03,
        // Boss decision, Part G): same `SICASH` prefix, suffix
        // 0x07, decimal 6001401926297059335. The 2026-12-03
        // chain (suffix 0x06) wedged at height 380 by a
        // consensus proposal-vs-LOCK split livelock (ADR-108)
        // and cannot be upgraded in place (liveness needs ALL
        // validators on the fix), so the new chain gets a new
        // id — reusing the old id would open cross-chain
        // replay (ADR-008 chain binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_6.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_6, 0x53_49_43_41_53_48_00_07u64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_6, 6_001_401_926_297_059_335u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_6, PUBLIC_TESTNET_CHAIN_ID_5);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_6, PUBLIC_TESTNET_CHAIN_ID_4);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_6, PUBLIC_TESTNET_CHAIN_ID_3);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_6, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_6, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_6, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_6, 0);
    }

    #[test]
    fn public_testnet_chain_id_7_is_the_fresh_launch_id() {
        // ADR-109 empty-finality-proof fresh launch (2026-12-04,
        // Boss decision, Part H): same `SICASH` prefix, suffix
        // 0x08, decimal 6001401926297059336. The 2026-12-03
        // chain (suffix 0x07) finalized height 917 with an
        // EMPTY finality proof (ADR-109) so no late joiner can
        // sync past it, and the proof cannot be restored in
        // place, so the new chain gets a new id — reusing the
        // old id would open cross-chain replay (ADR-008 chain
        // binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_7.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_7, 0x53_49_43_41_53_48_00_08u64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_7, 6_001_401_926_297_059_336u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, PUBLIC_TESTNET_CHAIN_ID_6);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, PUBLIC_TESTNET_CHAIN_ID_5);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, PUBLIC_TESTNET_CHAIN_ID_4);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, PUBLIC_TESTNET_CHAIN_ID_3);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_7, 0);
    }

    #[test]
    fn public_testnet_chain_id_9_is_the_fresh_launch_id() {
        // Part J 10x fresh launch (2026-12-06, NOT launched
        // yet — Boss decision still needed): same `SICASH`
        // prefix, suffix 0x0A, decimal 6001401926297059338.
        // The 2026-12-06 Part I chain (suffix 0x09) cannot be
        // upgraded in place — ADR-115 changes the PoW validity
        // rule itself — so the new chain gets a new id;
        // reusing the old id would open cross-chain replay
        // (ADR-008 chain binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_9.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_9, 0x53_49_43_41_53_48_00_0Au64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_9, 6_001_401_926_297_059_338u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID_8);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID_7);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID_6);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID_5);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID_4);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID_3);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_9, 0);
    }

    #[test]
    fn public_testnet_chain_id_10_is_the_fresh_launch_id() {
        // Part K fresh launch (2026-12-14, Boss decision):
        // same `SICASH` prefix, suffix 0x0B, decimal
        // 6001401926297059339. The 2026-12-07 Part J chain
        // (suffix 0x0A) cannot be upgraded in place — ADR-122
        // changes wire/state semantics (Unbond txs 0x04/0x05,
        // protocol-version rejection) and ADR-123 changes
        // consensus internals — so the new chain gets a new
        // id; reusing the old id would open cross-chain replay
        // (ADR-008 chain binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_10.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_10, 0x53_49_43_41_53_48_00_0Bu64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_10, 6_001_401_926_297_059_339u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_9);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_8);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_7);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_6);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_5);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_4);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_3);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_10, 0);
    }

    #[test]
    fn public_testnet_chain_id_8_is_the_fresh_launch_id() {
        // ADR-110 re-dial fresh launch (2026-12-06,
        // Boss decision, Part I): same `SICASH` prefix, suffix
        // 0x09, decimal 6001401926297059337. The 2026-12-04
        // chain (suffix 0x08) cannot be upgraded in place, so
        // the new chain gets a new id — reusing the old id
        // would open cross-chain replay (ADR-008 chain
        // binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_8.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_8, 0x53_49_43_41_53_48_00_09u64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_8, 6_001_401_926_297_059_337u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, PUBLIC_TESTNET_CHAIN_ID_7);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, PUBLIC_TESTNET_CHAIN_ID_6);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, PUBLIC_TESTNET_CHAIN_ID_5);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, PUBLIC_TESTNET_CHAIN_ID_4);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, PUBLIC_TESTNET_CHAIN_ID_3);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, PUBLIC_TESTNET_CHAIN_ID_2);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_8, 0);
    }

    #[test]
    fn public_testnet_chain_id_2_is_the_fresh_launch_id() {
        // Phase 12 fresh launch (2026-11-30, Boss decisions
        // (a)–(d)): same `SICASH` prefix, suffix 0x03, decimal
        // 6001401926297059331. The 28/11 chain (suffix 0x02)
        // cannot be upgraded in place, so the new chain gets a
        // new id — reusing the old id would open cross-chain
        // replay (ADR-008 chain binding).
        assert_eq!(&PUBLIC_TESTNET_CHAIN_ID_2.to_be_bytes()[..6], b"SICASH");
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_2, 0x53_49_43_41_53_48_00_03u64);
        assert_eq!(PUBLIC_TESTNET_CHAIN_ID_2, 6_001_401_926_297_059_331u64);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_2, PUBLIC_TESTNET_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_2, DEV_CHAIN_ID);
        assert_ne!(PUBLIC_TESTNET_CHAIN_ID_2, 0);
    }

    #[test]
    fn address_derivation_known_vector() {
        // ADR-006: SHA-256(b"sicash-address-v1" || pubkey).
        // Vector computed independently (Python hashlib).
        let addr = Address::from_pubkey(&[0x01; 32]);
        assert_eq!(
            addr.to_hex(),
            "a58080c1799e523e3e12e4c8367c423db723d37aab06046e49c2f6b9e1c6484e"
        );
        let addr2 = Address::from_pubkey(&[0x02; 32]);
        assert_eq!(
            addr2.to_hex(),
            "a1bde6dd0e2663c8ada51cd544e62a2f54906ca66fb0e4fc039cf824cf9ef67e"
        );
        // Derivation is deterministic and collision-free in practice.
        assert_ne!(addr, addr2);
        assert_eq!(addr, Address::from_pubkey(&[0x01; 32]));
        // An address is NOT the bare hash of the key (domain
        // separation): it differs from the node-id convention.
        assert_ne!(addr.0, sha256(&[0x01; 32]));
    }

    #[test]
    fn tx_encode_decode_roundtrip() {
        let tx = sample_tx();
        let bytes = tx.encode();
        assert_eq!(Transaction::decode(&bytes).unwrap(), tx);
        // Determinism: same transaction, same bytes.
        assert_eq!(tx.encode(), bytes);
    }

    #[test]
    fn tx_hash_changes_with_nonce() {
        let mut a = sample_tx();
        let mut b = sample_tx();
        b.nonce = 8;
        assert_ne!(a.hash(), b.hash());
        a.memo = b"world".to_vec();
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn tx_decode_rejects_trailing_bytes() {
        let mut bytes = sample_tx().encode();
        bytes.push(0x00);
        assert_eq!(Transaction::decode(&bytes), Err(DecodeError::TrailingBytes));
    }

    #[test]
    fn tx_decode_rejects_oversized_memo() {
        let mut tx = sample_tx();
        tx.memo = vec![0u8; MAX_MEMO_LEN + 1];
        assert_eq!(
            tx.validate(),
            Err(ValidationError::MemoTooLong {
                len: MAX_MEMO_LEN + 1
            })
        );
        // The decoder enforces the same bound.
        assert!(matches!(
            Transaction::decode(&tx.encode()),
            Err(DecodeError::LengthTooLarge { .. })
        ));
    }

    #[test]
    fn tx_validate_rejects_zero_amount() {
        let mut tx = sample_tx();
        if let TxBody::Transfer { amount, .. } = &mut tx.body {
            *amount = Amount::ZERO;
        }
        assert_eq!(tx.validate(), Err(ValidationError::ZeroAmount));
    }

    #[test]
    fn vcr_tx_encode_decode_roundtrip_all_ops() {
        use crate::vcr::{TaskParams, TaskSpec};
        let spec = TaskSpec {
            params: TaskParams::KnownAnswer {
                function: 2,
                input: vec![10],
                expected_output_hash: Hash::of(b"fib(10)=55"),
            },
        };
        let ops = vec![
            VcrOp::TaskCreate { spec: spec.clone() },
            VcrOp::ClaimSubmit {
                task_id: Hash([0xAA; 32]),
                evidence: b"fib(10)=55".to_vec(),
            },
            VcrOp::ClaimVerify {
                claim_id: Hash([0xBB; 32]),
            },
            VcrOp::ClaimDispute {
                claim_id: Hash([0xCC; 32]),
                reason: DisputeReason::Reverification,
            },
            VcrOp::ClaimDispute {
                claim_id: Hash([0xCC; 32]),
                reason: DisputeReason::CopiedEvidence,
            },
        ];
        for op in ops {
            let tx = Transaction {
                sender: addr(0x01),
                nonce: 3,
                memo: Vec::new(),
                body: TxBody::Vcr(op),
            };
            assert!(tx.validate().is_ok());
            let bytes = tx.encode();
            assert_eq!(Transaction::decode(&bytes).unwrap(), tx);
            let mut bad = bytes.clone();
            bad.push(0);
            assert_eq!(Transaction::decode(&bad), Err(DecodeError::TrailingBytes));
        }
    }

    #[test]
    fn vcr_tx_validation_rejects_bad_evidence_and_spec() {
        use crate::vcr::{TaskParams, TaskSpec};
        let base = |body| Transaction {
            sender: addr(0x01),
            nonce: 0,
            memo: Vec::new(),
            body,
        };
        // Empty evidence.
        let tx = base(TxBody::Vcr(VcrOp::ClaimSubmit {
            task_id: Hash([0xAA; 32]),
            evidence: Vec::new(),
        }));
        assert_eq!(tx.validate(), Err(ValidationError::EmptyEvidence));
        // Oversize evidence (validation, not just decoding).
        let tx = base(TxBody::Vcr(VcrOp::ClaimSubmit {
            task_id: Hash([0xAA; 32]),
            evidence: vec![0u8; crate::vcr::MAX_EVIDENCE_LEN + 1],
        }));
        assert_eq!(
            tx.validate(),
            Err(ValidationError::EvidenceTooLong {
                len: crate::vcr::MAX_EVIDENCE_LEN + 1
            })
        );
        // Unsolvable puzzle spec.
        let tx = base(TxBody::Vcr(VcrOp::TaskCreate {
            spec: TaskSpec {
                params: TaskParams::HashPuzzle {
                    target: Hash::zero(),
                },
            },
        }));
        assert!(matches!(
            tx.validate(),
            Err(ValidationError::InvalidTaskSpec(_))
        ));
    }

    #[test]
    fn tx_decode_rejects_unknown_body_and_op_tags() {
        // Unknown body tag 0x7F.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&addr(0x01).0);
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.push(0x7F);
        assert!(matches!(
            Transaction::decode(&bytes),
            Err(DecodeError::InvalidValue(_))
        ));
        // Body tag 0x01 (VCR) with unknown op tag 0x7F.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&addr(0x01).0);
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.push(0x01);
        bytes.push(0x7F);
        assert!(matches!(
            Transaction::decode(&bytes),
            Err(DecodeError::InvalidValue(_))
        ));
    }

    #[test]
    fn transfer_and_vcr_tx_hashes_differ() {
        use crate::vcr::{TaskParams, TaskSpec};
        let transfer = sample_tx();
        let vcr = Transaction {
            sender: addr(0x01),
            nonce: 7,
            memo: b"hello".to_vec(),
            body: TxBody::Vcr(VcrOp::TaskCreate {
                spec: TaskSpec {
                    params: TaskParams::Relay,
                },
            }),
        };
        assert_ne!(transfer.hash(), vcr.hash());
    }

    #[test]
    fn signed_tx_verify_valid() {
        let stx = sample_signed_tx();
        assert!(stx.verify(DEV_CHAIN_ID).is_ok());
    }

    #[test]
    fn signed_tx_encode_decode_roundtrip() {
        let stx = sample_signed_tx();
        let bytes = stx.encode();
        assert_eq!(SignedTransaction::decode(&bytes).unwrap(), stx);
        assert_eq!(stx.hash(), Hash::of(&bytes));
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(
            SignedTransaction::decode(&bad),
            Err(DecodeError::TrailingBytes)
        );
    }

    #[test]
    fn signed_tx_rejects_tampered_body() {
        let mut stx = sample_signed_tx();
        if let TxBody::Transfer { amount, .. } = &mut stx.tx.body {
            *amount = Amount(999_999);
        }
        assert_eq!(stx.verify(DEV_CHAIN_ID), Err(SignatureError::BadSignature));
        // Tampering the memo or the nonce is the same failure.
        let mut stx = sample_signed_tx();
        stx.tx.nonce += 1;
        assert_eq!(stx.verify(DEV_CHAIN_ID), Err(SignatureError::BadSignature));
    }

    #[test]
    fn signed_tx_rejects_wrong_key() {
        let mut stx = sample_signed_tx();
        // Re-sign the same body with a different key, but keep the
        // original sender: the key no longer derives to the sender.
        let other = signing_key(0x22);
        let sig = other.sign(&SignedTransaction::signing_payload(DEV_CHAIN_ID, &stx.tx));
        stx.signature = sig.to_bytes();
        stx.public_key = other.verifying_key().to_bytes();
        assert!(matches!(
            stx.verify(DEV_CHAIN_ID),
            Err(SignatureError::SignerMismatch { .. })
        ));
    }

    #[test]
    fn signed_tx_rejects_wrong_chain() {
        let stx = sample_signed_tx();
        // A signature is bound to one chain id; it must not verify
        // on a different chain.
        assert_eq!(
            stx.verify(DEV_CHAIN_ID + 1),
            Err(SignatureError::BadSignature)
        );
    }

    #[test]
    fn signed_tx_rejects_garbage_public_key() {
        // A 32-byte string that is not a valid Ed25519 point
        // ([0x02; 32] was verified to fail decompression in this
        // dalek version; [0xFF; 32] does NOT fail — it reduces to a
        // valid point), whose derived address happens to be the
        // sender. Construct it by signing with a real key, then
        // replacing the public key bytes with garbage and the sender
        // with the garbage key's derived address.
        let garbage = [0x02u8; 32];
        let mut tx = sample_tx();
        tx.sender = Address::from_pubkey(&garbage);
        let mut stx = sample_signed_tx();
        stx.tx = tx;
        stx.public_key = garbage;
        assert_eq!(
            stx.verify(DEV_CHAIN_ID),
            Err(SignatureError::InvalidPublicKey)
        );
    }

    #[test]
    fn header_encode_decode_roundtrip() {
        let h = BlockHeader {
            protocol_version: PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height: 42,
            prev_hash: Hash([0x11; 32]),
            tx_root: Hash([0x22; 32]),
            state_root: Hash([0x33; 32]),
            timestamp: 1_800_000_000,
            proposer: addr(0x09),
            proposer_pubkey: [0xAB; 32],
            nonce: 0,
            target: [0xFF; 32],
        };
        let bytes = h.encode();
        assert_eq!(bytes.len(), BLOCK_HEADER_LEN);
        assert_eq!(BLOCK_HEADER_LEN, 228);
        assert_eq!(BlockHeader::decode(&bytes).unwrap(), h);
        assert_eq!(h.hash(), Hash::of(&bytes));
        // The proposer pubkey is in the PoW input: changing it
        // changes `encode_without_nonce` (and its length is the
        // header length minus the 8-byte nonce).
        let mut other = h.clone();
        other.proposer_pubkey = [0xCD; 32];
        assert_ne!(other.encode_without_nonce(), h.encode_without_nonce());
        assert_eq!(h.encode_without_nonce().len(), BLOCK_HEADER_LEN - 8);
    }

    #[test]
    fn block_encode_decode_roundtrip() {
        let txs = vec![sample_signed_tx(), {
            let key = signing_key(0x11);
            let mut tx = sample_tx();
            tx.sender = Address::from_pubkey(&key.verifying_key().to_bytes());
            tx.nonce = 8;
            SignedTransaction::sign(DEV_CHAIN_ID, tx, &key)
        }];
        let block = Block {
            header: BlockHeader {
                protocol_version: PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 1,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&txs),
                state_root: Hash([0x55; 32]),
                timestamp: 1_800_000_001,
                proposer: addr(0x09),
                proposer_pubkey: [0xAB; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: txs,
        };
        let bytes = block.encode();
        let decoded = Block::decode(&bytes).unwrap();
        assert_eq!(decoded, block);
        assert_eq!(decoded.hash(), block.hash());
        // Trailing byte is rejected.
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(Block::decode(&bad), Err(DecodeError::TrailingBytes));
    }

    #[test]
    fn tx_root_empty_block_is_empty_hash() {
        assert_eq!(Block::compute_tx_root(&[]), Hash::of(b""));
    }

    #[test]
    fn tx_root_depends_on_all_transactions() {
        let a = sample_signed_tx();
        let mut b = sample_signed_tx();
        b.tx.nonce = 99;
        // Re-sign after changing the body so b stays a valid signed tx.
        let key = signing_key(0x11);
        b = SignedTransaction::sign(DEV_CHAIN_ID, b.tx, &key);
        assert_ne!(
            Block::compute_tx_root(&[a.clone(), b.clone()]),
            Block::compute_tx_root(&[a.clone()])
        );
        assert_ne!(
            Block::compute_tx_root(&[a, b.clone()]),
            Block::compute_tx_root(&[b])
        );
    }

    #[test]
    fn tx_root_is_order_sensitive() {
        let a = sample_signed_tx();
        let key = signing_key(0x11);
        let mut tx = sample_tx();
        tx.sender = Address::from_pubkey(&key.verifying_key().to_bytes());
        tx.nonce = 8;
        let b = SignedTransaction::sign(DEV_CHAIN_ID, tx, &key);
        assert_ne!(
            Block::compute_tx_root(&[a.clone(), b.clone()]),
            Block::compute_tx_root(&[b, a])
        );
    }

    #[test]
    fn bridge_tx_encode_decode_roundtrip() {
        let mut tx = sample_tx();
        tx.body = TxBody::Bridge(crate::bridge::BridgeOp::Lock {
            src_chain_id: DEV_CHAIN_ID,
            dest_chain_id: DEV_CHAIN_ID + 1,
            recipient: addr(0x02),
            amount: Amount(100),
        });
        assert!(tx.validate().is_ok());
        assert_eq!(Transaction::decode(&tx.encode()).unwrap(), tx);
        let signed = SignedTransaction::sign(DEV_CHAIN_ID, tx, &signing_key(0x11));
        assert_eq!(SignedTransaction::decode(&signed.encode()).unwrap(), signed);
    }

    #[test]
    fn bridge_tx_validate_rejects_bad_shapes() {
        // Zero lock amount.
        let mut tx = sample_tx();
        tx.body = TxBody::Bridge(crate::bridge::BridgeOp::Lock {
            src_chain_id: DEV_CHAIN_ID,
            dest_chain_id: DEV_CHAIN_ID + 1,
            recipient: addr(0x02),
            amount: Amount(0),
        });
        assert_eq!(tx.validate(), Err(ValidationError::ZeroAmount));
        // Lock to the same chain.
        let mut tx = sample_tx();
        tx.body = TxBody::Bridge(crate::bridge::BridgeOp::Lock {
            src_chain_id: DEV_CHAIN_ID,
            dest_chain_id: DEV_CHAIN_ID,
            recipient: addr(0x02),
            amount: Amount(10),
        });
        // The lock op itself carries no same-chain check at the
        // validate layer for Lock/Burn (the state machine rejects
        // it); a mint with identical chains is rejected here.
        assert!(tx.validate().is_ok());
        let mut tx = sample_tx();
        tx.body = TxBody::Bridge(crate::bridge::BridgeOp::Mint {
            message: crate::bridge::BridgeMessage {
                kind: crate::bridge::BridgeMessageKind::Lock,
                src_chain_id: DEV_CHAIN_ID,
                dest_chain_id: DEV_CHAIN_ID,
                sender: addr(0x01),
                sender_nonce: 0,
                recipient: addr(0x02),
                amount: Amount(10),
                src_height: 1,
                src_tx_hash: Hash([0u8; 32]),
            },
            source_header: BlockHeader {
                protocol_version: PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 1,
                prev_hash: Hash([0u8; 32]),
                tx_root: Hash([0u8; 32]),
                state_root: Hash([0u8; 32]),
                timestamp: 0,
                proposer: addr(0x09),
                proposer_pubkey: [0u8; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            inclusion: crate::merkle::MerkleProof {
                leaf_index: 0,
                siblings: Vec::new(),
            },
            source_tx: Box::new(sample_signed_tx()),
            finality: crate::bridge::FinalityProof::default(),
        });
        assert_eq!(
            tx.validate(),
            Err(ValidationError::InvalidBridgeOp(
                "source and destination chains must differ"
            ))
        );
    }
}
