//! SICASH Stake-Weighted BFT.
//!
//! Phase 2: the consensus engine (proposal / prevote / precommit /
//! finality, proposer selection, double-sign evidence, slashing)
//! plus a deterministic in-process simulation harness. See
//! PROTOCOL_SPEC.md §7 and ADR-010–ADR-014.
//!
//! Rules recorded here:
//! - Voting power comes from bonded SICASH stake only. Never from
//!   agent count, node count, API calls, model tokens, or unverified
//!   hardware claims.
//! - Finality requires strictly more than two-thirds of the active
//!   voting power, counting only votes from validators with no
//!   observed double-sign evidence (ADR-013).
//! - Slashing requires objectively verifiable protocol violations;
//!   ordinary downtime alone is not slashable (ADR-012).

pub mod codec;
pub mod engine;
pub mod participation;
pub mod sim;
pub mod slash;
pub mod time;
pub mod transition;
pub mod validator_set;
pub mod vote;

pub use engine::{
    Engine, FinalityProofError, FinalizedBlock, LockedValue, ProposalError, ProposalOutcome,
    VoteOutcome, VoteRejectReason, MAX_PAST_ROUND_EVIDENCE,
};
pub use sicash_core::{Address, Amount, Block, Hash, ValidatorRecord};
pub use participation::{tally_participation, Participation};
pub use slash::{
    slash_amount, slash_for_evidence, EvidenceSlashOutcome, SLASH_RATE_DEN, SLASH_RATE_NUM,
};
pub use time::{
    is_too_far_in_future, median_time_past, validate_timestamp, TimestampError,
    MAX_FUTURE_DRIFT_SECS, MTP_WINDOW,
};
pub use validator_set::{
    proposer_seed, ValidatorSet, EVIDENCE_UNBONDING_WINDOW_EPOCHS, PROPOSER_DOMAIN,
};
pub use transition::{
    evaluate_transition, evaluate_transition_from, initial_validator_set,
    select_initial_validators, total_bonded_stake, trigger_reason, validator_set_for_height,
    TransitionState, TransitionTrigger, INITIAL_VALIDATOR_CAP, TRANSITION_HEIGHT,
    TRANSITION_STAKE_THRESHOLD,
};
pub use vote::{
    verify_double_sign_evidence, EvidenceError, SignedVote, VoteSignatureError, VOTE_SIGN_DOMAIN,
};

/// A validator: an address plus its bonded stake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Validator {
    pub address: Address,
    /// Bonded (locked) SICASH. Voting power equals this value.
    pub bonded_stake: Amount,
}

impl From<&ValidatorRecord> for Validator {
    /// Mechanical projection of a staking record onto the consensus
    /// validator shape. Only the bonded stake is carried: unbonding
    /// stake is not voting power. The engine (Phase 2) must only
    /// admit records whose status is `Bonded`; this conversion does
    /// not filter, by design — filtering belongs to the engine, not
    /// to a type conversion.
    fn from(record: &ValidatorRecord) -> Self {
        Self {
            address: record.address,
            bonded_stake: record.bonded_stake,
        }
    }
}

/// The two vote types in a BFT round.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VoteType {
    /// Vote for a block to be considered (first phase).
    Prevote,
    /// Vote to commit a block (second phase).
    Precommit,
}

/// A single consensus vote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vote {
    pub voter: Address,
    pub height: u64,
    pub round: u32,
    pub vote_type: VoteType,
    /// The block being voted for, or `None` for a nil vote.
    pub block_hash: Option<Hash>,
}

/// A block proposal for one height and round.
///
/// The `proposer` is the designated proposer for the round
/// (ADR-011). The block itself may have been built by an earlier
/// round's proposer: a round's proposer may re-propose the valid
/// value (ADR-014), so the block header's proposer is not required
/// to match the proposal's proposer.
///
/// `evidence` is the double-sign evidence the proposer asks the
/// chain to act on (ADR-015). It rides with the proposal, not in
/// the block: the block hash does not cover it, and it is agreed
/// by finalizing this block — every node that applies the
/// finalized block applies the same slashes from the same
/// evidence, so the validator set stays identical across honest
/// nodes. A proposer includes only evidence it observed itself
/// and that has not been applied yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub height: u64,
    pub round: u32,
    pub proposer: Address,
    pub block: Block,
    pub evidence: Vec<DoubleSignEvidence>,
}

/// Evidence that one validator signed two conflicting votes:
/// same voter, height, round, and vote type, but different block
/// hashes. Both votes are *signed*, so the evidence is objectively
/// verifiable by anyone holding it, with no trust in the reporter
/// (ADR-012). The unsigned conflict check is [`votes_conflict`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoubleSignEvidence {
    pub first: SignedVote,
    pub second: SignedVote,
}

impl DoubleSignEvidence {
    /// The dedup key: (voter, height, round, vote type). Two
    /// evidences with the same key are the same violation, and a
    /// slash for a key must be applied at most once (ADR-015).
    pub fn key(&self) -> (Address, u64, u32, VoteType) {
        (
            self.first.vote.voter,
            self.first.vote.height,
            self.first.vote.round,
            self.first.vote.vote_type,
        )
    }
}

/// True when two votes conflict in the slashable sense.
pub fn votes_conflict(a: &Vote, b: &Vote) -> bool {
    a.voter == b.voter
        && a.height == b.height
        && a.round == b.round
        && a.vote_type == b.vote_type
        && a.block_hash != b.block_hash
}

/// Quorum threshold: the smallest voting power strictly greater than
/// two-thirds of `total_power`.
///
/// `q = floor(2T/3) + 1`. Examples: T=3 -> 3, T=4 -> 3, T=100 -> 67.
/// With zero total power the threshold is 1, which no one can meet —
/// an empty validator set can never finalize, by design.
pub fn quorum_threshold(total_power: u128) -> u128 {
    total_power.saturating_mul(2) / 3 + 1
}

/// Finality status of a block height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalityStatus {
    /// Not yet finalized.
    NotFinal,
    /// Finalized at this height with this block hash.
    Final { height: u64, block_hash: Hash },
}

/// The consensus engine interface. The [`Engine`] struct implements
/// it; these provided methods are the shared voting-power
/// arithmetic.
pub trait ConsensusEngine {
    /// Voting power of one validator: its bonded stake.
    fn voting_power(&self, validator: &Validator) -> u128 {
        validator.bonded_stake.0
    }

    /// Total voting power of a validator set. Saturating (C8),
    /// matching `ValidatorSet::total_power`.
    fn total_voting_power(&self, validators: &[Validator]) -> u128 {
        validators
            .iter()
            .fold(0u128, |acc, v| acc.saturating_add(self.voting_power(v)))
    }

    /// True when `votes_power` meets the quorum threshold for
    /// `total_power`.
    fn is_quorum(&self, votes_power: u128, total_power: u128) -> bool {
        votes_power >= quorum_threshold(total_power)
    }
}

impl ConsensusEngine for Engine {}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::Address;

    fn vote(voter: u8, height: u64, round: u32, hash: Option<Hash>) -> Vote {
        Vote {
            voter: Address([voter; 32]),
            height,
            round,
            vote_type: VoteType::Precommit,
            block_hash: hash,
        }
    }

    #[test]
    fn quorum_threshold_values() {
        assert_eq!(quorum_threshold(0), 1);
        assert_eq!(quorum_threshold(1), 1);
        assert_eq!(quorum_threshold(2), 2);
        assert_eq!(quorum_threshold(3), 3);
        assert_eq!(quorum_threshold(4), 3);
        assert_eq!(quorum_threshold(100), 67);
        assert_eq!(quorum_threshold(1_000), 667);
        // Strictly greater than two-thirds: 67 of 100 is > 66.67.
        assert!(67 * 3 > 100 * 2);
        assert!(66 * 3 <= 100 * 2);
    }

    #[test]
    fn double_sign_detection() {
        let h1 = Some(Hash([0x11; 32]));
        let h2 = Some(Hash([0x22; 32]));
        let a = vote(1, 10, 0, h1);
        let b = vote(1, 10, 0, h2);
        assert!(votes_conflict(&a, &b));
        // Same vote twice is not a conflict.
        assert!(!votes_conflict(&a, &a));
        // Different voter is not a conflict.
        let c = vote(2, 10, 0, h2);
        assert!(!votes_conflict(&a, &c));
        // Different round is not a conflict.
        let d = vote(1, 10, 1, h2);
        assert!(!votes_conflict(&a, &d));
        // Nil votes with the same (None) hash are not a conflict.
        let e = vote(1, 10, 0, None);
        let f = vote(1, 10, 0, None);
        assert!(!votes_conflict(&e, &f));
    }

    #[test]
    fn validator_record_projection() {
        // A staking record projects onto the consensus validator
        // shape carrying only its bonded stake (unbonding stake is
        // not voting power).
        let mut record = ValidatorRecord::new(Address([7; 32]), [0xAA; 32], 0);
        record.bonded_stake = Amount(42_000);
        record.unbonding_stake = Amount(8_000);
        let v = Validator::from(&record);
        assert_eq!(v.address, Address([7; 32]));
        assert_eq!(v.bonded_stake, Amount(42_000));
    }

    #[test]
    fn validator_voting_power_is_stake() {
        // The default trait implementation: power == bonded stake.
        struct Noop;
        impl ConsensusEngine for Noop {}
        let engine = Noop;
        let v = Validator {
            address: Address([7; 32]),
            bonded_stake: Amount(42_000),
        };
        assert_eq!(engine.voting_power(&v), 42_000);
        assert_eq!(engine.total_voting_power(&[v, v]), 84_000);
        assert!(engine.is_quorum(67, 100));
        assert!(!engine.is_quorum(66, 100));
    }
}
