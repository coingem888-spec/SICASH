//! The active validator set and stake-weighted proposer selection.
//!
//! Implements PROTOCOL_SPEC.md §7 and ADR-011. The set is built from
//! the ledger state at the start of each height: only records whose
//! status is `Bonded` are admitted, so a validator whose stake is
//! fully unbonding is out of the set, and a validator with a pending
//! partial unbond keeps only its *remaining* bonded stake as voting
//! power. Set changes (bond / unbond / slash) therefore take effect
//! at the next height, never mid-height.
//!
//! Proposer selection is a deterministic stake-weighted roulette:
//! the seed is `SHA-256(b"sicash-proposer-v1" || chain_id || height
//! || round)`, the target is the first 16 bytes of the seed taken
//! as a big-endian u128 modulo the total power, and the proposer is
//! the first validator (in address order) whose cumulative stake
//! exceeds the target. Given the same set, height, and round, every
//! node selects the same proposer; over many heights each validator
//! proposes in proportion to its stake.

use std::collections::{BTreeMap, BTreeSet};

use sicash_core::{sha256_multi, Address, Hash, State, ValidatorRecord, ValidatorStatus};

use crate::Validator;

/// Domain separator for proposer selection (ADR-011).
pub const PROPOSER_DOMAIN: &[u8] = b"sicash-proposer-v1";

/// Evidence window for unbonding validators (Phase 5, ADR-027,
/// B5 parameter): double-sign evidence against a validator who
/// has left the bonded set stays actionable while
/// `current_epoch <= unbonding_complete_epoch +
/// EVIDENCE_UNBONDING_WINDOW_EPOCHS`, provided the stake is still
/// locked (the record still holds unbonding stake). Once the
/// stake has been returned via `complete_unbond` there is nothing
/// left to slash and the evidence is no longer actionable. A B5
/// simulation value, not a mainnet value.
pub const EVIDENCE_UNBONDING_WINDOW_EPOCHS: u64 = 2;

/// The active validator set for one height: sorted by address,
/// bonded stake only. Empty sets are representable and can never
/// finalize (the quorum threshold for zero power is 1, which no
/// one can meet — see `quorum_threshold`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatorSet {
    /// Validators in address order. Never contains a record with
    /// zero bonded stake.
    pub validators: Vec<Validator>,
    /// Current epoch the set was built at (from the state).
    /// Needed for the unbonding-evidence window (ADR-027).
    pub epoch: u64,
    /// Validators holding locked unbonding stake, by address, to
    /// the epoch at which their unbond matures
    /// (`unbonding_complete_epoch`). These are NOT in the bonded
    /// set and hold no voting power — this map exists only so
    /// double-sign evidence against them stays actionable while
    /// the stake is still locked (ADR-027, Q-16(a)).
    pub unbonding: BTreeMap<Address, u64>,
    /// Every address holding bonded stake, including validators
    /// the initial-set cap (ADR-080) evicted from `validators`.
    /// Evidence admissibility is based on stake still locked
    /// (bonded + unbonding), never on membership in the capped
    /// voting set: a cap-evicted validator's bonded stake is
    /// still slashable, so double-sign evidence against them
    /// must stay actionable (C5). For an uncapped set this is
    /// exactly the addresses in `validators`.
    pub bonded_locked: BTreeSet<Address>,
}

impl ValidatorSet {
    /// Build the set from ledger state: admit only `Bonded`
    /// records, in address order. A `Bonded` record with a pending
    /// partial unbond contributes its remaining bonded stake.
    /// Records holding unbonding stake are recorded in the
    /// `unbonding` map (maturity epoch) for the evidence window.
    pub fn from_state(state: &State) -> Self {
        let validators = state
            .validators
            .values()
            .filter(|r| r.status() == ValidatorStatus::Bonded)
            .map(Validator::from)
            .collect();
        let unbonding = state
            .validators
            .values()
            .filter(|r| r.unbonding_stake.0 > 0)
            .map(|r| {
                (
                    r.address,
                    r.unbonding_complete_epoch
                        .expect("a record with unbonding stake always has a maturity epoch"),
                )
            })
            .collect();
        let bonded_locked = state
            .validators
            .values()
            .filter(|r| r.status() == ValidatorStatus::Bonded)
            .map(|r| r.address)
            .collect();
        Self {
            validators,
            epoch: state.current_epoch,
            unbonding,
            bonded_locked,
        }
    }

    /// Build the set from records directly (used by tests and by
    /// callers that already hold the records). Same admission rule:
    /// only `Bonded` records. The epoch is 0 — callers testing the
    /// evidence window should use `from_records_at` with a real
    /// epoch instead.
    pub fn from_records(records: &[ValidatorRecord]) -> Self {
        Self::from_records_at(records, 0)
    }

    /// Build the set from records at a given epoch (used by tests
    /// of the evidence window, ADR-027).
    pub fn from_records_at(records: &[ValidatorRecord], epoch: u64) -> Self {
        let mut validators: Vec<Validator> = records
            .iter()
            .filter(|r| r.status() == ValidatorStatus::Bonded)
            .map(Validator::from)
            .collect();
        validators.sort_by_key(|v| v.address);
        let unbonding = records
            .iter()
            .filter(|r| r.unbonding_stake.0 > 0)
            .map(|r| {
                (
                    r.address,
                    r.unbonding_complete_epoch
                        .expect("a record with unbonding stake always has a maturity epoch"),
                )
            })
            .collect();
        let bonded_locked = records
            .iter()
            .filter(|r| r.status() == ValidatorStatus::Bonded)
            .map(|r| r.address)
            .collect();
        Self {
            validators,
            epoch,
            unbonding,
            bonded_locked,
        }
    }

    /// Total voting power (sum of bonded stakes). Saturating
    /// (C8): a corrupt or adversarial stake total saturates at
    /// `u128::MAX` instead of panicking in debug builds or
    /// wrapping to a small total (which would corrupt the
    /// quorum threshold) in release builds.
    pub fn total_power(&self) -> u128 {
        self.validators
            .iter()
            .fold(0u128, |acc, v| acc.saturating_add(v.bonded_stake.0))
    }

    /// Voting power of one validator; zero when not in the set.
    pub fn power_of(&self, address: &Address) -> u128 {
        self.validators
            .iter()
            .find(|v| &v.address == address)
            .map(|v| v.bonded_stake.0)
            .unwrap_or(0)
    }

    /// True when the address is in the set.
    pub fn contains(&self, address: &Address) -> bool {
        self.validators.iter().any(|v| &v.address == address)
    }

    /// True when double-sign evidence against `address` is
    /// actionable at this set's epoch (Phase 5, ADR-027):
    /// - the address holds bonded stake (slash bonded stake) —
    ///   based on stake still locked, NOT on membership in the
    ///   (possibly capped) voting set, so a validator the
    ///   initial-set cap evicted stays slashable while its stake
    ///   is bonded (C5), or
    /// - the address holds locked unbonding stake whose maturity
    ///   epoch is within the evidence window
    ///   (`epoch <= complete_epoch +
    ///   EVIDENCE_UNBONDING_WINDOW_EPOCHS`) — the slash then hits
    ///   the locked unbonding stake, and
    /// - otherwise false: fully unbonded (stake returned, nothing
    ///   left to slash) or window expired.
    ///
    /// This is a locked-stake/window check only. It does not
    /// verify the evidence itself — callers use it for evidence
    /// already verified when observed.
    pub fn evidence_admissible(&self, address: &Address) -> bool {
        if self.bonded_locked.contains(address) || self.contains(address) {
            return true;
        }
        match self.unbonding.get(address) {
            Some(complete_epoch) => {
                self.epoch <= complete_epoch.saturating_add(EVIDENCE_UNBONDING_WINDOW_EPOCHS)
            }
            None => false,
        }
    }

    /// The proposer for (`height`, `round`): deterministic,
    /// proportional to bonded stake (ADR-011). `None` for an empty
    /// set.
    pub fn proposer_for(&self, chain_id: u64, height: u64, round: u32) -> Option<Address> {
        let total = self.total_power();
        if total == 0 || self.validators.is_empty() {
            return None;
        }
        let seed = proposer_seed(chain_id, height, round);
        // First 16 bytes of the seed as a big-endian u128.
        let mut buf = [0u8; 16];
        buf.copy_from_slice(&seed.0[..16]);
        let target = u128::from_be_bytes(buf) % total;
        let mut cumulative: u128 = 0;
        for v in &self.validators {
            // Saturating (C8), matching `total_power`: the
            // cumulative sum saturates instead of wrapping.
            cumulative = cumulative.saturating_add(v.bonded_stake.0);
            if target < cumulative {
                return Some(v.address);
            }
        }
        // Unreachable: target < total == final cumulative sum. Kept
        // as a fallback so a logic error degrades to the last
        // validator instead of panicking.
        self.validators.last().map(|v| v.address)
    }
}

/// The proposer-selection seed: SHA-256 over the domain separator,
/// chain id, height, and round, all big-endian.
pub fn proposer_seed(chain_id: u64, height: u64, round: u32) -> Hash {
    Hash(sha256_multi(&[
        PROPOSER_DOMAIN,
        &chain_id.to_be_bytes(),
        &height.to_be_bytes(),
        &round.to_be_bytes(),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{Amount, ValidatorRecord};

    fn validator(addr_byte: u8, stake: u128) -> Validator {
        Validator {
            address: Address([addr_byte; 32]),
            bonded_stake: Amount(stake),
        }
    }

    fn set_of(stakes: &[(u8, u128)]) -> ValidatorSet {
        ValidatorSet {
            validators: stakes.iter().map(|&(a, s)| validator(a, s)).collect(),
            epoch: 0,
            unbonding: BTreeMap::new(),
            bonded_locked: stakes.iter().map(|&(a, _)| Address([a; 32])).collect(),
        }
    }

    #[test]
    fn proposer_selection_is_deterministic() {
        let set = set_of(&[(0x01, 100), (0x02, 200), (0x03, 300)]);
        let a = set.proposer_for(1, 7, 0);
        let b = set.proposer_for(1, 7, 0);
        assert_eq!(a, b);
        // A different height, round, or chain gives (almost surely)
        // a different seed; the selection is a pure function of its
        // inputs, so re-deriving it twice agrees.
        let c = set.proposer_for(1, 7, 1);
        assert_eq!(c, set.proposer_for(1, 7, 1));
        assert_ne!(set.proposer_for(2, 7, 0), set.proposer_for(1, 7, 0));
    }

    #[test]
    fn proposer_selection_is_proportional_to_stake() {
        // Stakes 1 : 2 : 3 over 600 (height, round) pairs. Each
        // validator must be selected within a wide tolerance band
        // around its expected share (1/6, 1/3, 1/2): the roulette
        // is seeded by a hash, so the counts are fixed for this
        // seed but must stay near-proportional.
        let set = set_of(&[(0x01, 100), (0x02, 200), (0x03, 300)]);
        let mut counts = [0u32; 3];
        for height in 0..600u64 {
            match set.proposer_for(1, height, 0) {
                Some(a) if a == Address([0x01; 32]) => counts[0] += 1,
                Some(a) if a == Address([0x02; 32]) => counts[1] += 1,
                Some(a) if a == Address([0x03; 32]) => counts[2] += 1,
                _ => panic!("proposer must be one of the three validators"),
            }
        }
        assert_eq!(counts.iter().sum::<u32>(), 600);
        // Expected 100 / 200 / 300; allow ±60 (10 points).
        assert!((40..=160).contains(&counts[0]), "counts: {counts:?}");
        assert!((140..=260).contains(&counts[1]), "counts: {counts:?}");
        assert!((240..=360).contains(&counts[2]), "counts: {counts:?}");
    }

    #[test]
    fn proposer_selection_single_validator_always_wins() {
        let set = set_of(&[(0x09, 50)]);
        for height in 0..20u64 {
            assert_eq!(set.proposer_for(1, height, 0), Some(Address([0x09; 32])));
        }
    }

    #[test]
    fn proposer_selection_empty_set_has_no_proposer() {
        let set = ValidatorSet {
            validators: vec![],
            epoch: 0,
            unbonding: BTreeMap::new(),
            bonded_locked: BTreeSet::new(),
        };
        assert_eq!(set.proposer_for(1, 0, 0), None);
        assert_eq!(set.total_power(), 0);
    }

    #[test]
    fn set_admits_only_bonded_records() {
        // A Bonded record (bonded > 0, even with a pending unbond)
        // is admitted with its remaining bonded stake; an Unbonding
        // record (bonded == 0) is not; an Unbonded record is not.
        let mut bonded = ValidatorRecord::new(Address([0x01; 32]), [0xAA; 32], 0);
        bonded.bonded_stake = Amount(400);
        bonded.unbonding_stake = Amount(100);
        bonded.unbonding_complete_epoch = Some(2);
        let mut unbonding = ValidatorRecord::new(Address([0x02; 32]), [0xBB; 32], 0);
        unbonding.unbonding_stake = Amount(300);
        unbonding.unbonding_complete_epoch = Some(2);
        let unbonded = ValidatorRecord::new(Address([0x03; 32]), [0xCC; 32], 0);
        let set = ValidatorSet::from_records(&[unbonded, unbonding, bonded]);
        assert_eq!(set.validators.len(), 1);
        assert_eq!(set.validators[0].address, Address([0x01; 32]));
        assert_eq!(set.validators[0].bonded_stake, Amount(400));
        assert_eq!(set.total_power(), 400);
        assert!(set.contains(&Address([0x01; 32])));
        assert!(!set.contains(&Address([0x02; 32])));
        assert_eq!(set.power_of(&Address([0x02; 32])), 0);
    }

    #[test]
    fn unbonding_evidence_window_admission() {
        // A Bonded record is always admissible; an Unbonding
        // record is admissible while the epoch is within
        // complete_epoch + window; after that, or once the stake
        // is returned (no unbonding entry), it is not.
        let mut bonded = ValidatorRecord::new(Address([0x01; 32]), [0xAA; 32], 0);
        bonded.bonded_stake = Amount(400);
        let mut unbonding = ValidatorRecord::new(Address([0x02; 32]), [0xBB; 32], 0);
        unbonding.unbonding_stake = Amount(300);
        unbonding.unbonding_complete_epoch = Some(2);
        let unbonded = ValidatorRecord::new(Address([0x03; 32]), [0xCC; 32], 0);
        // Epoch 2 (maturity): within the window (2 + 2).
        let set = ValidatorSet::from_records_at(
            &[unbonded.clone(), unbonding.clone(), bonded.clone()],
            2,
        );
        assert!(set.evidence_admissible(&Address([0x01; 32])));
        assert!(set.evidence_admissible(&Address([0x02; 32])));
        assert!(!set.evidence_admissible(&Address([0x03; 32])));
        // Epoch 4 (maturity + window): still admissible.
        let set = ValidatorSet::from_records_at(
            &[unbonded.clone(), unbonding.clone(), bonded.clone()],
            4,
        );
        assert!(set.evidence_admissible(&Address([0x02; 32])));
        // Epoch 5: the window has closed.
        let set = ValidatorSet::from_records_at(&[unbonded, unbonding, bonded], 5);
        assert!(!set.evidence_admissible(&Address([0x02; 32])));
        assert!(set.evidence_admissible(&Address([0x01; 32])));
    }

    #[test]
    fn set_from_state_records_unbonding_map() {
        use ed25519_dalek::SigningKey;
        use sicash_core::{Genesis, DEV_CHAIN_ID};
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let mut keys = Vec::new();
        for seed in [0x11u8, 0x22, 0x33] {
            let k = SigningKey::from_bytes(&[seed; 32]);
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            genesis.initial_balances.insert(addr, Amount(1_000));
            keys.push((addr, pk));
        }
        let mut state = genesis.into_state();
        // Bond the first two; the third never bonds.
        state.bond(&keys[0].0, &keys[0].1, Amount(500)).unwrap();
        state.bond(&keys[1].0, &keys[1].1, Amount(300)).unwrap();
        // Fully unbond the second: it leaves the set.
        state.unbond(&keys[1].0, Amount(300)).unwrap();
        let set = ValidatorSet::from_state(&state);
        assert_eq!(set.validators.len(), 1);
        assert_eq!(set.validators[0].address, keys[0].0);
        assert_eq!(set.total_power(), 500);
        // The unbonded validator is in the unbonding map (matures
        // at epoch 2) and its evidence is admissible at epoch 0.
        assert_eq!(set.epoch, 0);
        assert_eq!(set.unbonding.len(), 1);
        assert_eq!(set.unbonding[&keys[1].0], 2);
        assert!(set.evidence_admissible(&keys[1].0));
        // After the stake is returned, the map is empty and the
        // evidence is no longer actionable.
        state.advance_epoch(1, 100).unwrap();
        state.advance_epoch(2, 200).unwrap();
        state.complete_unbond(&keys[1].0).unwrap();
        let set = ValidatorSet::from_state(&state);
        assert!(set.unbonding.is_empty());
        assert!(!set.evidence_admissible(&keys[1].0));
    }

    #[test]
    fn total_power_saturates_instead_of_wrapping() {
        // C8: two stakes whose sum exceeds u128::MAX saturate
        // the total (and proposer selection still returns a
        // validator) instead of panicking (debug) or wrapping
        // to a small total that would corrupt the quorum
        // threshold (release).
        let big = u128::MAX / 2 + 1;
        let set = set_of(&[(0x01, big), (0x02, big)]);
        assert_eq!(set.total_power(), u128::MAX);
        assert!(set.proposer_for(1, 0, 0).is_some());
    }
}
