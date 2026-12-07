//! Staking data structures: validator records and epoch records.
//!
//! Implements PROTOCOL_SPEC.md §5.3 (ADR-009). Voting power is bonded
//! stake only (master plan §1.1); these records are the data the
//! consensus engine (Phase 2) will read. Nothing here creates voting
//! power from agent count, node count, or contribution rewards —
//! rewards must be separately staked before they count.
//!
//! Design notes (see ADR-009 for the alternatives):
//! - A validator's status is DERIVED from its bonded/unbonding
//!   amounts, never stored separately, so the record cannot hold a
//!   status that contradicts its amounts.
//! - One pending unbond per validator at a time. A second `unbond`
//!   while one is pending is rejected; the pending unbond must be
//!   completed (after its maturity epoch) or the validator must
//!   re-bond first.
//! - Unbonded funds return to the spendable balance only through an
//!   explicit `complete_unbond` call, after the maturity epoch.
//!   No balance ever moves implicitly.

use crate::encoding::{put_fixed, put_u128, put_u32, put_u64, DecodeError, Reader};
use crate::types::{Address, Amount, Hash};

/// Epochs an unbond stays locked after `unbond` is called.
///
/// Phase 1 placeholder. The production unbonding period is a
/// Phase 2 / B5 decision; 2 epochs is long enough to exercise the
/// lock-and-release mechanics and short enough to test.
pub const UNBONDING_DELAY_EPOCHS: u64 = 2;

/// Status of a validator, derived from its amounts.
/// See [`ValidatorRecord::status`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidatorStatus {
    /// Holds bonded stake (may also have a pending unbond).
    Bonded,
    /// Holds no bonded stake; funds are locked until the maturity epoch.
    Unbonding,
    /// Holds neither bonded nor unbonding stake.
    Unbonded,
}

/// One validator's staking state.
///
/// Canonical encoding (PROTOCOL_SPEC.md §2.5):
/// `address(32) || pubkey(32) || bonded_stake(u128 BE)
///  || unbonding_stake(u128 BE) || unbonding_complete_epoch(u64 BE)
///  || bonded_epoch(u64 BE)`.
/// `unbonding_complete_epoch` is 0 when nothing is unbonding; it is
/// meaningful only while `unbonding_stake > 0`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatorRecord {
    /// The validator's address. Must equal
    /// `Address::from_pubkey(pubkey)` (ADR-006); enforced by
    /// `State::bond`.
    pub address: Address,
    /// The validator's Ed25519 public key (32 bytes).
    pub pubkey: [u8; 32],
    /// Stake currently bonded: counts as voting power.
    pub bonded_stake: Amount,
    /// Stake in unbonding: locked, does NOT count as voting power.
    pub unbonding_stake: Amount,
    /// Epoch at which the pending unbond matures; `None` when
    /// `unbonding_stake` is zero.
    pub unbonding_complete_epoch: Option<u64>,
    /// Epoch of the first bond (when this address first became a
    /// validator). Kept for history; re-bonding does not reset it.
    pub bonded_epoch: u64,
}

impl ValidatorRecord {
    /// A fresh record: no stake bonded yet.
    pub fn new(address: Address, pubkey: [u8; 32], bonded_epoch: u64) -> Self {
        Self {
            address,
            pubkey,
            bonded_stake: Amount::ZERO,
            unbonding_stake: Amount::ZERO,
            unbonding_complete_epoch: None,
            bonded_epoch,
        }
    }

    /// Status derived from the amounts. A validator with bonded stake
    /// is `Bonded` even while an unbond is pending; a validator with
    /// only unbonding stake is `Unbonding`; one with neither is
    /// `Unbonded`.
    pub fn status(&self) -> ValidatorStatus {
        if self.bonded_stake.0 > 0 {
            ValidatorStatus::Bonded
        } else if self.unbonding_stake.0 > 0 {
            ValidatorStatus::Unbonding
        } else {
            ValidatorStatus::Unbonded
        }
    }

    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + 32 + 16 + 16 + 8 + 8);
        put_fixed(&mut out, &self.address.0);
        put_fixed(&mut out, &self.pubkey);
        put_u128(&mut out, self.bonded_stake.0);
        put_u128(&mut out, self.unbonding_stake.0);
        put_u64(&mut out, self.unbonding_complete_epoch.unwrap_or(0));
        put_u64(&mut out, self.bonded_epoch);
        out
    }

    /// Decode one record from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let address = Address(r.fixed()?);
        let pubkey = r.fixed()?;
        let bonded_stake = Amount(r.u128()?);
        let unbonding_stake = Amount(r.u128()?);
        let complete_raw = r.u64()?;
        let bonded_epoch = r.u64()?;
        // Invariant: a maturity epoch exists exactly when stake is
        // unbonding. A record violating it is malformed. (Epoch 0
        // can never be a real maturity epoch: unbonding always adds
        // UNBONDING_DELAY_EPOCHS >= 1, so 0 is a safe sentinel.)
        let unbonding_complete_epoch = if unbonding_stake.0 > 0 {
            if complete_raw == 0 {
                return Err(DecodeError::InvalidValue(
                    "unbonding stake without a maturity epoch",
                ));
            }
            Some(complete_raw)
        } else {
            None
        };
        Ok(Self {
            address,
            pubkey,
            bonded_stake,
            unbonding_stake,
            unbonding_complete_epoch,
            bonded_epoch,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let rec = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(rec)
    }
}

/// A snapshot of one epoch's validator set, for history and for
/// deterministic validator-set transitions (Phase 2).
///
/// Canonical encoding:
/// `epoch(u64 BE) || start_height(u64 BE) || total_bonded(u128 BE)
///  || validator_count(u32 BE)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpochRecord {
    /// The epoch number.
    pub epoch: u64,
    /// Height of the first block of this epoch.
    pub start_height: u64,
    /// Total bonded stake across all validators at snapshot time.
    pub total_bonded: Amount,
    /// Number of validator records at snapshot time (all statuses).
    pub validator_count: u32,
}

impl EpochRecord {
    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 8 + 16 + 4);
        put_u64(&mut out, self.epoch);
        put_u64(&mut out, self.start_height);
        put_u128(&mut out, self.total_bonded.0);
        put_u32(&mut out, self.validator_count);
        out
    }

    /// Decode one record from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            epoch: r.u64()?,
            start_height: r.u64()?,
            total_bonded: Amount(r.u128()?),
            validator_count: r.u32()?,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let rec = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(rec)
    }

    /// Snapshot hash: SHA-256 of the canonical encoding.
    pub fn hash(&self) -> Hash {
        Hash::of(&self.encode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(b: u8) -> Address {
        Address([b; 32])
    }

    fn sample_record() -> ValidatorRecord {
        let mut rec = ValidatorRecord::new(addr(0x01), [0xAA; 32], 3);
        rec.bonded_stake = Amount(1_000);
        rec
    }

    #[test]
    fn record_encode_decode_roundtrip() {
        let rec = sample_record();
        let bytes = rec.encode();
        assert_eq!(ValidatorRecord::decode(&bytes).unwrap(), rec);
        // Trailing byte rejected.
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(
            ValidatorRecord::decode(&bad),
            Err(DecodeError::TrailingBytes)
        );
    }

    #[test]
    fn record_decode_rejects_unbonding_without_maturity() {
        let mut rec = sample_record();
        rec.unbonding_stake = Amount(100);
        rec.unbonding_complete_epoch = None;
        assert!(matches!(
            ValidatorRecord::decode(&rec.encode()),
            Err(DecodeError::InvalidValue(_))
        ));
    }

    #[test]
    fn status_is_derived_from_amounts() {
        let mut rec = ValidatorRecord::new(addr(0x01), [0xAA; 32], 0);
        assert_eq!(rec.status(), ValidatorStatus::Unbonded);
        rec.bonded_stake = Amount(10);
        assert_eq!(rec.status(), ValidatorStatus::Bonded);
        // Still Bonded while an unbond is pending.
        rec.unbonding_stake = Amount(4);
        rec.unbonding_complete_epoch = Some(2);
        assert_eq!(rec.status(), ValidatorStatus::Bonded);
        // No bonded stake left: Unbonding.
        rec.bonded_stake = Amount::ZERO;
        assert_eq!(rec.status(), ValidatorStatus::Unbonding);
        // Nothing left: Unbonded.
        rec.unbonding_stake = Amount::ZERO;
        rec.unbonding_complete_epoch = None;
        assert_eq!(rec.status(), ValidatorStatus::Unbonded);
    }

    #[test]
    fn epoch_record_encode_decode_roundtrip() {
        let rec = EpochRecord {
            epoch: 5,
            start_height: 10_000,
            total_bonded: Amount(123_456),
            validator_count: 7,
        };
        let bytes = rec.encode();
        assert_eq!(EpochRecord::decode(&bytes).unwrap(), rec);
        assert_eq!(rec.hash(), Hash::of(&bytes));
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(EpochRecord::decode(&bad), Err(DecodeError::TrailingBytes));
    }
}
