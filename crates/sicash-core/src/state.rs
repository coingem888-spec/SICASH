//! Deterministic state machine.
//!
//! Implements PROTOCOL_SPEC.md §5. State is an ordered map of
//! accounts (`BTreeMap`, so iteration order is deterministic), an
//! ordered map of validator records, the current epoch, and three
//! separate burn ledgers. All transitions are pure functions of
//! (state, input): same input on the same state always yields the
//! same output state and the same state root.
//!
//! Phase 1 scope: transfers (signed and unsigned paths), burns per
//! category, staking (bond / unbond / complete-unbond), epoch
//! advance, and whole-block validation before application. Staking,
//! unbonding, and separate burn ledgers (mining / fee / bridge)
//! are new in Phase 1; issuance of any kind is still absent — there
//! is no mint function. Fees are Phase 5; slashing is Phase 2.
//!
//! Phase 4 adds the VCR registry and the points ledger to the
//! state: registered tasks, submitted claims, and points per
//! address (1 verified claim = 1 point, ADR-021). Points are
//! recorded only — they are not voting power, not spendable
//! balance, and not convertible to tokens in Phase 4 (conversion
//! is Phase 5 economics). VCR operations arrive as transactions
//! (`TxBody::Vcr`) and are validated before application like any
//! other transaction (ADR-008/ADR-019).
//!
//! Phase 5 adds mining economics to the state: the difficulty
//! target (adjusted at epoch boundaries from the observed
//! solution rate, ADR-025), the difficulty floor enforced at
//! task creation (ADR-026), per-epoch point buckets for the
//! reward formula (ADR-030), and the dispute window (ADR-028).
//! Points are still recorded only — conversion to tokens is
//! simulation-only in Phase 5 (ADR-031); there is no mint
//! function and no issuance in this module.
//!
//! Atomicity: on any failure the state is unchanged (no partial
//! application). Block application validates the whole block on a
//! scratch copy of the state and commits only when every check
//! passes.

use std::collections::BTreeMap;

use crate::bridge::{
    BridgeBurnRecord, BridgeLedger, BridgeLockRecord, BridgeMessageKind, BridgeOp,
};
use crate::difficulty::{adjust_target, floor_target, TARGET_SOLUTIONS_PER_EPOCH};
use crate::encoding::{put_fixed, put_u128, put_u32, put_u64};
use crate::hash::{sha256_multi, to_hex};
use crate::merkle::verify_merkle_proof;
use crate::stake::{EpochRecord, ValidatorRecord, UNBONDING_DELAY_EPOCHS};
use crate::types::{
    Address, Amount, Block, DisputeReason, Hash, SignatureError, SignedTransaction, Transaction,
    TxBody, ValidationError, VcrOp, MAX_BLOCK_TXS, PROTOCOL_VERSION,
};
use crate::vcr::{
    verify_claim, ClaimRecord, ClaimRejectReason, ClaimStatus, TaskKind, TaskRecord, TaskStatus,
    VerifyError, DISPUTE_WINDOW_EPOCHS, POINTS_PER_VERIFIED_CLAIM,
};

/// One account: a balance and a transaction nonce.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    /// Spendable balance in the smallest unit.
    pub balance: Amount,
    /// Next expected transaction nonce for this account.
    pub nonce: u64,
}

/// One burn category. Ledgers are kept separate by rule: bridge burn
/// is never mining burn (master plan §2.5, §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BurnCategory {
    /// Burn required for mining eligibility.
    Mining,
    /// Transaction-fee burn, if a fee-burn rule is adopted (Phase 5).
    /// The ledger exists now; the fee mechanism does not.
    Fee,
    /// Bridge-related burn (Phase 8). Never mining burn.
    Bridge,
}

impl BurnCategory {
    /// The byte identifying this category in receipt hashes.
    pub fn code(self) -> u8 {
        match self {
            BurnCategory::Mining => 0,
            BurnCategory::Fee => 1,
            BurnCategory::Bridge => 2,
        }
    }

    /// Human-readable name.
    pub fn name(self) -> &'static str {
        match self {
            BurnCategory::Mining => "mining",
            BurnCategory::Fee => "fee",
            BurnCategory::Bridge => "bridge",
        }
    }
}

/// The three burn ledgers, kept separate by construction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BurnLedgers {
    pub mining: Amount,
    pub fee: Amount,
    pub bridge: Amount,
}

impl BurnLedgers {
    /// Total burned across all categories.
    pub fn total(&self) -> Amount {
        Amount(
            self.mining
                .0
                .saturating_add(self.fee.0)
                .saturating_add(self.bridge.0),
        )
    }

    /// The ledger for one category.
    pub fn get(&self, category: BurnCategory) -> Amount {
        match category {
            BurnCategory::Mining => self.mining,
            BurnCategory::Fee => self.fee,
            BurnCategory::Bridge => self.bridge,
        }
    }

}

/// The full ledger state (Phase 1).
///
/// Phase 5 adds mining economics to the state: the difficulty
/// target (adjusted at epoch boundaries from the observed
/// solution rate, ADR-025), the per-epoch solution count that
/// feeds the adjustment, and per-epoch point buckets (ADR-030)
/// so the reward formula can be computed deterministically from
/// state. All three are committed to by the state root.
///
/// Phase 8 adds the bridge ledger (ADR-040): locked native,
/// minted wrapped, the processed-message set, and the lock/burn
/// audit records. Also committed to by the state root.
#[derive(Clone, Debug)]
pub struct State {
    /// The chain this state belongs to (audit fix E-10). A
    /// genesis parameter: set at chain creation from the
    /// genesis chain id and never changed afterwards. Bridge
    /// transitions check against it (a mint/release must name
    /// this chain as its destination; a lock/burn must name
    /// it as its source), and signed transactions must be
    /// signed under it.
    ///
    /// Deliberately NOT part of `State::encode` (so not
    /// committed to by the state root): the chain id is
    /// already bound by every block header and every signature
    /// payload, and the fork-snapshot tooling (ADR-095) relies
    /// on the same state bytes rebuilding to the same root
    /// under a fork's new chain id. `State::default` carries
    /// `DEV_CHAIN_ID`; every production state sets it from
    /// genesis (`Genesis::into_state`, and the fork-genesis
    /// restore path in the node).
    pub chain_id: u64,
    /// Accounts, ordered by address. `BTreeMap` ordering is what makes
    /// the state root independent of insertion order.
    pub accounts: BTreeMap<Address, Account>,
    /// Validator records, ordered by address. Included in the state
    /// root, so the validator set is committed to by every block.
    pub validators: BTreeMap<Address, ValidatorRecord>,
    /// The current epoch. Advances only through `advance_epoch`.
    pub current_epoch: u64,
    /// Burn totals, one ledger per category.
    pub burns: BurnLedgers,
    /// Registered VCR tasks, ordered by task id (Phase 4).
    pub tasks: BTreeMap<Hash, TaskRecord>,
    /// Submitted VCR claims, ordered by claim id (Phase 4).
    pub claims: BTreeMap<Hash, ClaimRecord>,
    /// Points per address (Phase 4): 1 verified claim = 1 point
    /// (ADR-021). Points are recorded only — not voting power, not
    /// spendable balance, not convertible to tokens in Phase 4.
    pub points: BTreeMap<Address, u64>,
    /// Current mining difficulty target (Phase 5, ADR-025): the
    /// maximum hash a hash-puzzle solution may have. Starts at
    /// the difficulty floor and only tightens as solutions arrive
    /// faster than the target rate; never loosens past the floor.
    pub difficulty_target: [u8; 32],
    /// Verified hash-puzzle solutions in the current epoch (Phase
    /// 5): the observed solution rate that `advance_epoch` feeds
    /// into the difficulty adjustment. Only `HashPuzzle` claims
    /// count (ADR-025): the difficulty controls puzzle hardness,
    /// so its sensor must measure puzzle solutions. Reset at each
    /// epoch boundary.
    pub solutions_in_epoch: u64,
    /// Per-epoch point buckets (Phase 5, ADR-030): points earned
    /// by each address in each epoch, keyed by (epoch, address).
    /// This is the materialized input to the reward formula
    /// `Reward_i = EpochRewardPool * points_i / total_points_epoch`
    /// (simulation-only in Phase 5; no issuance). Buckets are
    /// decremented when an upheld dispute revokes a point, so a
    /// bucket always holds the points that are actually standing.
    pub epoch_points: BTreeMap<(u64, Address), u64>,
    /// Bridge ledger (Phase 8, ADR-040): locked native, minted
    /// wrapped, processed message ids, and the lock/burn audit
    /// records. Committed to by the state root.
    pub bridge: BridgeLedger,
    /// Cumulative total ever slashed (Phase 12, ADR-060):
    /// every slash — bonded (`slash_validator`) or unbonding
    /// (`slash_unbonding`) — adds exactly the slashed amount
    /// here. It never decreases, is credited to no account and
    /// no burn ledger (a slash is not a burn), and is committed
    /// to by the state root. It closes the supply equation:
    /// `genesis_total = balances + bonded + unbonding + burns +
    /// bridge_locked + slashed_total`. Starts at zero at genesis.
    pub slashed_total: Amount,
    /// Cumulative total ever issued (Phase D, W6): every unit
    /// of new native supply the state machine creates — the
    /// settled point rewards (`settle_epoch_rewards`) and the
    /// PoW block rewards (`credit_block_reward`) — adds exactly
    /// the credited amount here. It never decreases and is
    /// committed to by the state root. It closes the supply
    /// equation: `genesis_total + issued_total = balances +
    /// bonded + unbonding + burns + bridge_locked +
    /// slashed_total`. Starts at zero at genesis. An epoch
    /// whose pool is never paid (no points, or a zero pool)
    /// issues nothing; the ledger counts what was actually
    /// credited, never the scheduled pool.
    pub issued_total: Amount,
    /// Halving interval in epochs (Phase 12, ADR-070): the
    /// reward pool halves once per this many epochs. A
    /// genesis parameter, set at chain creation from the
    /// genesis params and never changed afterwards — it is
    /// part of the committed state so every node settles the
    /// same pool. Default is the decided value (730 = 2
    /// years). A test genesis may set a shorter interval so
    /// the halving is reachable in a local testnet; that is a
    /// test-only chain, never the decided value.
    pub halving_interval_epochs: u64,
    /// Initial reward pool per epoch (Phase 12, ADR-071):
    /// the pool in the first era, before any halving. A
    /// genesis parameter like `halving_interval_epochs` above;
    /// default is the decided value (14,384/day).
    pub initial_pool_per_epoch: u64,
    /// Blocks per epoch (Phase 12, ADR-067/068): the epoch
    /// length that drives `advance_to_height` — the state
    /// advances to the epoch of a block's height when the block
    /// is built or applied, so the proposer and every validator
    /// compute the same state root (a mismatch here is a
    /// consensus split: found by the Phase 12 testnet at height
    /// 20, the first epoch boundary, ADR-088). A genesis
    /// parameter like the two above; default is the decided
    /// value (1,440 = 1 day at 60 s/block).
    pub epoch_length_blocks: u64,
    /// First PoS height (Phase 13, ADR-063/080): `None` while
    /// the chain is still in PoW mining mode, `Some(h)` once
    /// the hybrid transition has fired at height `h`. All
    /// heights `>= h` are PoS; the latch is one-way, never
    /// cleared even if bonded stake later falls below S
    /// (unbonding). Committed to by the state root (encoded as
    /// `u64`, `u64::MAX` = None, appended at the end of
    /// `State::encode`). NOT the H threshold — that is
    /// `transition_height_threshold` below.
    pub transition_height: Option<u64>,
    /// Bonded-stake threshold S of the hybrid transition
    /// trigger (Phase 13, ADR-063/080): 100,000 by default. A
    /// genesis parameter, plumbed from `GenesisParams` via the
    /// core `Genesis` (same pattern as `epoch_length_blocks`).
    pub transition_stake_threshold: u64,
    /// Height threshold H of the hybrid transition trigger
    /// (Phase 13, ADR-063/080): 43,200 blocks (30 days) by
    /// default. A genesis parameter, same plumbing as S above.
    /// Named `transition_height` in `GenesisParams` (the file
    /// format) — do not confuse it with `State::
    /// transition_height`, the FIRED height.
    pub transition_height_threshold: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            // The dev chain (audit fix E-10): a default state
            // is a test/dev state; production states set the
            // chain id from genesis in `Genesis::into_state`.
            chain_id: crate::types::DEV_CHAIN_ID,
            accounts: BTreeMap::new(),
            validators: BTreeMap::new(),
            current_epoch: 0,
            burns: BurnLedgers::default(),
            tasks: BTreeMap::new(),
            claims: BTreeMap::new(),
            points: BTreeMap::new(),
            // Genesis difficulty is the floor: the loosest legal
            // target. It tightens from here as solutions arrive.
            difficulty_target: floor_target(),
            solutions_in_epoch: 0,
            epoch_points: BTreeMap::new(),
            bridge: BridgeLedger::default(),
            slashed_total: Amount::ZERO,
            // Phase D (W6): no issuance yet at genesis.
            issued_total: Amount::ZERO,
            // Phase 12 (ADR-070/071): the decided emission
            // parameters. A genesis built from params overrides
            // them (see `Genesis::into_state`).
            halving_interval_epochs: crate::epoch::HALVING_INTERVAL_EPOCHS,
            initial_pool_per_epoch: crate::epoch::INITIAL_POOL_PER_DAY,
            // Phase 12 (ADR-067/068): the decided epoch length.
            epoch_length_blocks: crate::epoch::EPOCH_LENGTH_BLOCKS,
            // Phase 13 (ADR-063/080): not transitioned yet; the
            // decided trigger thresholds S = 100,000, H = 43,200.
            transition_height: None,
            transition_stake_threshold: crate::payout::TRANSITION_STAKE_THRESHOLD as u64,
            transition_height_threshold: crate::payout::TRANSITION_HEIGHT,
        }
    }
}

/// A receipt for a successful transition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// Hash of the transaction (or burn/stake record) that was applied.
    pub tx_hash: Hash,
    /// State root after the transition.
    pub state_root: Hash,
}

/// State-machine failures. No partial application ever happens: on
/// error the state is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    /// The sender account does not exist in state.
    UnknownSender,
    /// The transaction nonce does not match the account nonce.
    NonceMismatch { expected: u64, got: u64 },
    /// The account balance is too low.
    InsufficientBalance { balance: u128, needed: u128 },
    /// The transaction failed semantic validation.
    InvalidTransaction(ValidationError),
    /// Checked arithmetic overflowed (recipient balance or burn total).
    AmountOverflow,
    /// The sender's nonce is `u64::MAX` and cannot be consumed
    /// (audit fixes E-06/E-14): the transaction is rejected
    /// instead of wrapping the nonce to zero and replaying the
    /// account's history.
    NonceOverflow,
    /// The transaction was signed under a different chain id
    /// than this state's chain (audit fix E-10): a signature
    /// for another chain never applies here, whatever chain id
    /// the caller claims to have verified it under.
    WrongChainId { expected: u64, got: u64 },
    /// A verified claim's mining burn cannot be paid in full
    /// (audit fix E-04): the claimant's spendable balance is
    /// below the per-solution burn, so the verification is
    /// rejected and no point is awarded. The burn is the
    /// anti-spam cost of a solution (ADR-072); it is never
    /// capped down to what the claimant happens to hold.
    ClaimantCannotPayBurn { balance: u128, needed: u128 },
    /// The transaction's signature did not verify.
    InvalidSignature(SignatureError),
    /// No validator record exists for this address.
    UnknownValidator,
    /// The validator's bonded stake is too low for the requested unbond.
    InsufficientBondedStake { bonded: u128, needed: u128 },
    /// The validator's unbonding stake is too low for the
    /// requested slash.
    InsufficientUnbondingStake { unbonding: u128, needed: u128 },
    /// The validator already has a pending unbond.
    UnbondAlreadyPending,
    /// The validator has no pending unbond to complete.
    NoPendingUnbond,
    /// The pending unbond has not matured yet.
    UnbondNotMature {
        complete_epoch: u64,
        current_epoch: u64,
    },
    /// An epoch advance did not move exactly one epoch forward.
    InvalidEpoch { expected: u64, got: u64 },
    /// The public key does not derive to the claimed address.
    PubkeyAddressMismatch,
    /// No task exists with this id.
    UnknownTask,
    /// A task with this id already exists.
    TaskAlreadyExists,
    /// The task is closed (a claim was already verified for it).
    TaskClosed,
    /// No claim exists with this id.
    UnknownClaim,
    /// A claim with this id already exists (same task, claimant,
    /// and evidence — replay).
    ClaimAlreadyExists,
    /// The claim is not in `Submitted` status (only submitted
    /// claims can be verified).
    ClaimNotSubmitted,
    /// The claim is not in `Verified` status (only verified
    /// claims can be disputed).
    ClaimNotVerified,
    /// The verifier is the claimant: a contributor cannot approve
    /// its own work.
    SelfVerification,
    /// The disputer is the claimant: a contributor cannot dispute
    /// its own claim.
    SelfDispute,
    /// A hash-puzzle task was created with a target looser than
    /// the current difficulty target (Phase 5, ADR-026): the
    /// puzzle is below the difficulty floor and cannot earn
    /// points at (near-)zero cost.
    PuzzleTargetTooEasy,
    /// A dispute was filed after the dispute window closed
    /// (Phase 5, ADR-028): the claim is final and its point has
    /// settled.
    DisputeWindowClosed {
        verified_epoch: u64,
        current_epoch: u64,
    },
    /// A bridge message was already applied on this chain
    /// (Phase 8, ADR-040): replaying it is rejected, never
    /// applied twice.
    BridgeMessageAlreadyProcessed { id: Hash },
    /// A mint would leave more wrapped outstanding than the
    /// locked native proven to back it (Phase 8, ADR-041).
    BridgeMintExceedsLocked {
        minted_total: u128,
        locked_seen: u128,
        amount: u128,
    },
    /// A release would return more native than was ever locked
    /// on this chain (Phase 8, ADR-041).
    BridgeReleaseExceedsLocked {
        released_total: u128,
        locked_cumulative: u128,
        amount: u128,
    },
    /// The Merkle inclusion proof in a mint/release certificate
    /// does not prove the source transaction is in the source
    /// block (Phase 8, ADR-040).
    BridgeInclusionProofInvalid,
    /// A mint/release certificate does not hang together: the
    /// header, the source transaction, and the message disagree
    /// (Phase 8, ADR-040). The detail names the failed check.
    BridgeCertificateMismatch(&'static str),
    /// The burner holds less wrapped than the burn asks for.
    BridgeInsufficientWrapped { balance: u128, needed: u128 },
    /// The bridge ledger's supply invariant failed
    /// (Phase 8, ADR-041). This must never happen from a valid
    /// prior state through a valid transition; it is the
    /// defense-in-depth check that catches ledger corruption.
    BridgeInvariantViolated,
    /// A mint/release/set-update finality proof did not verify
    /// against the tracked validator set (Phase 10, ADR-055):
    /// bad signature, unknown voter, or no quorum. The detail
    /// names the failed check. An unfinalized source block
    /// fails here — its precommits cannot reach quorum.
    BridgeFinalityProofInvalid(&'static str),
    /// A mint/release names a source chain this chain tracks no
    /// validator set for (Phase 10, ADR-055). The pairing was
    /// never bootstrapped: no mint from that chain is possible
    /// until a genesis set exists for it.
    BridgeNoTrackedValidatorSet { chain_id: u64 },
    /// A mint/release from a source block newer than the
    /// tracked validator set's staleness bound (Phase 10,
    /// ADR-055). The destination must learn the source chain's
    /// current set through a `SetUpdate` first.
    BridgeStaleValidatorSet {
        chain_id: u64,
        as_of_height: u64,
        header_height: u64,
        max_age: u64,
    },
    /// A set-update transaction does not hang together
    /// (Phase 10, ADR-055): wrong chain, a set that is not
    /// newer than the tracked one, a malformed new set, or a
    /// header that does not match the set it claims to attest.
    /// The detail names the failed check.
    BridgeSetUpdateInvalid(&'static str),
    /// A set update's attestation did not verify against the
    /// tracked validator set (audit fix E-09): the tracked
    /// set's quorum did not sign this new set's hash for this
    /// header. The detail names the failed check. A finalized
    /// header with a valid finality proof but no attestation
    /// for the claimed set fails here — that is the takeover
    /// this error exists to refuse.
    BridgeSetAttestationInvalid(&'static str),
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::UnknownSender => write!(f, "sender account does not exist"),
            StateError::NonceMismatch { expected, got } => {
                write!(f, "nonce mismatch: expected {expected}, got {got}")
            }
            StateError::InsufficientBalance { balance, needed } => {
                write!(f, "insufficient balance: have {balance}, need {needed}")
            }
            StateError::InvalidTransaction(e) => write!(f, "invalid transaction: {e}"),
            StateError::AmountOverflow => write!(f, "amount overflow"),
            StateError::NonceOverflow => write!(f, "nonce overflow: account nonce is u64::MAX"),
            StateError::WrongChainId { expected, got } => {
                write!(f, "wrong chain id: expected {expected}, got {got}")
            }
            StateError::ClaimantCannotPayBurn { balance, needed } => {
                write!(
                    f,
                    "claimant cannot pay the mining burn: have {balance}, need {needed}"
                )
            }
            StateError::InvalidSignature(e) => write!(f, "invalid signature: {e}"),
            StateError::UnknownValidator => write!(f, "validator does not exist"),
            StateError::InsufficientBondedStake { bonded, needed } => {
                write!(f, "insufficient bonded stake: have {bonded}, need {needed}")
            }
            StateError::InsufficientUnbondingStake { unbonding, needed } => {
                write!(
                    f,
                    "insufficient unbonding stake: have {unbonding}, need {needed}"
                )
            }
            StateError::UnbondAlreadyPending => {
                write!(f, "validator already has a pending unbond")
            }
            StateError::NoPendingUnbond => write!(f, "validator has no pending unbond"),
            StateError::UnbondNotMature {
                complete_epoch,
                current_epoch,
            } => write!(
                f,
                "unbond matures at epoch {complete_epoch}, current epoch is {current_epoch}"
            ),
            StateError::InvalidEpoch { expected, got } => {
                write!(f, "invalid epoch advance: expected {expected}, got {got}")
            }
            StateError::PubkeyAddressMismatch => {
                write!(f, "public key does not derive to the claimed address")
            }
            StateError::UnknownTask => write!(f, "task does not exist"),
            StateError::TaskAlreadyExists => write!(f, "task already exists"),
            StateError::TaskClosed => write!(f, "task is closed"),
            StateError::UnknownClaim => write!(f, "claim does not exist"),
            StateError::ClaimAlreadyExists => {
                write!(f, "claim already exists (replay)")
            }
            StateError::ClaimNotSubmitted => {
                write!(f, "claim is not awaiting verification")
            }
            StateError::ClaimNotVerified => {
                write!(f, "claim is not verified")
            }
            StateError::SelfVerification => {
                write!(f, "a contributor cannot verify its own claim")
            }
            StateError::SelfDispute => {
                write!(f, "a contributor cannot dispute its own claim")
            }
            StateError::PuzzleTargetTooEasy => {
                write!(f, "hash-puzzle target is looser than the difficulty floor")
            }
            StateError::DisputeWindowClosed {
                verified_epoch,
                current_epoch,
            } => {
                write!(
                    f,
                    "dispute window closed: claim verified in epoch {verified_epoch}, current epoch is {current_epoch}"
                )
            }
            StateError::BridgeMessageAlreadyProcessed { id } => {
                write!(f, "bridge message {id} was already processed")
            }
            StateError::BridgeMintExceedsLocked {
                minted_total,
                locked_seen,
                amount,
            } => {
                write!(
                    f,
                    "mint of {amount} would exceed locked native: {minted_total} minted against {locked_seen} locked"
                )
            }
            StateError::BridgeReleaseExceedsLocked {
                released_total,
                locked_cumulative,
                amount,
            } => {
                write!(
                    f,
                    "release of {amount} would exceed locked native: {released_total} released of {locked_cumulative} ever locked"
                )
            }
            StateError::BridgeInclusionProofInvalid => {
                write!(
                    f,
                    "bridge inclusion proof does not place the source transaction in the source block"
                )
            }
            StateError::BridgeCertificateMismatch(detail) => {
                write!(f, "bridge certificate mismatch: {detail}")
            }
            StateError::BridgeInsufficientWrapped { balance, needed } => {
                write!(
                    f,
                    "insufficient wrapped balance: have {balance}, need {needed}"
                )
            }
            StateError::BridgeInvariantViolated => {
                write!(f, "bridge supply invariant violated")
            }
            StateError::BridgeFinalityProofInvalid(detail) => {
                write!(f, "bridge finality proof invalid: {detail}")
            }
            StateError::BridgeNoTrackedValidatorSet { chain_id } => {
                write!(f, "no validator set tracked for source chain {chain_id}")
            }
            StateError::BridgeStaleValidatorSet {
                chain_id,
                as_of_height,
                header_height,
                max_age,
            } => {
                write!(
                    f,
                    "validator set for source chain {chain_id} is stale: as of height {as_of_height}, header is at {header_height}, max age is {max_age}"
                )
            }
            StateError::BridgeSetUpdateInvalid(detail) => {
                write!(f, "bridge set update invalid: {detail}")
            }
            StateError::BridgeSetAttestationInvalid(detail) => {
                write!(f, "bridge set attestation invalid: {detail}")
            }
        }
    }
}

impl std::error::Error for StateError {}

/// Context a block is validated against: the chain it must belong
/// to, and the block it must follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockContext {
    /// Chain id the block must carry.
    pub chain_id: u64,
    /// Height of the previous block, or `None` if `block` must be
    /// the genesis block (height 0, zero prev-hash).
    pub prev_height: Option<u64>,
    /// Hash of the previous block (ignored for the genesis block).
    pub prev_hash: Hash,
}

/// A receipt for a successfully applied block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockReceipt {
    /// Hash of the applied block (its header hash).
    pub block_hash: Hash,
    /// State root after applying the block.
    pub state_root: Hash,
    /// Number of transactions in the block.
    pub tx_count: usize,
}

/// Whole-block validation failures. An invalid block is rejected as
/// a unit: the state is never partially updated (see `apply_block`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockError {
    /// The header's chain id does not match the expected chain.
    WrongChainId { expected: u64, got: u64 },
    /// The header's protocol version is not this binary's
    /// `PROTOCOL_VERSION` (audit fix E-07): exact equality, the
    /// same rule consensus applies at proposal validation,
    /// enforced again here so no adoption path can apply a
    /// foreign-version block.
    WrongProtocolVersion { expected: u32, got: u32 },
    /// The block carries more transactions than
    /// `MAX_BLOCK_TXS` (audit fix E-07): rejected before any
    /// transaction is applied, so an oversized block cannot
    /// amplify validation work.
    TooManyTransactions { count: usize, max: usize },
    /// The header's height does not follow the previous block.
    WrongHeight { expected: u64, got: u64 },
    /// The header's prev-hash does not match the previous block.
    WrongPrevHash { expected: Hash, got: Hash },
    /// The header's transaction root does not match the recomputed
    /// Merkle root of the block's transactions.
    WrongTxRoot { expected: Hash, got: Hash },
    /// The header's state root does not match the state root after
    /// applying the block's transactions.
    WrongStateRoot { expected: Hash, got: Hash },
    /// Advancing the epoch to the block's epoch failed (a
    /// settlement amount overflow — unreachable for real states,
    /// see `advance_to_height`). The block is rejected; the
    /// state is untouched (the advance happens on a scratch).
    EpochAdvance(StateError),
    /// Transaction `index` failed to apply (bad signature, bad
    /// nonce, insufficient balance, ...). The whole block is
    /// rejected; no earlier transaction in it was committed.
    InvalidTransaction { index: usize, error: StateError },
    /// Crediting the PoW block reward failed (Phase 13): the
    /// header's `proposer_pubkey` does not derive to its
    /// `proposer`, or the bonded addition overflowed. The whole
    /// block is rejected; the state is untouched.
    BlockReward(StateError),
}

impl std::fmt::Display for BlockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BlockError::WrongChainId { expected, got } => {
                write!(f, "wrong chain id: expected {expected}, got {got}")
            }
            BlockError::WrongProtocolVersion { expected, got } => {
                write!(f, "wrong protocol version: expected {expected}, got {got}")
            }
            BlockError::TooManyTransactions { count, max } => {
                write!(f, "block has {count} transactions, over the maximum {max}")
            }
            BlockError::WrongHeight { expected, got } => {
                write!(f, "wrong height: expected {expected}, got {got}")
            }
            BlockError::WrongPrevHash { expected, got } => {
                write!(f, "wrong prev-hash: expected {expected}, got {got}")
            }
            BlockError::WrongTxRoot { expected, got } => {
                write!(f, "wrong tx root: expected {expected}, got {got}")
            }
            BlockError::WrongStateRoot { expected, got } => {
                write!(f, "wrong state root: expected {expected}, got {got}")
            }
            BlockError::EpochAdvance(error) => {
                write!(f, "epoch advance failed: {error}")
            }
            BlockError::InvalidTransaction { index, error } => {
                write!(f, "transaction {index} is invalid: {error}")
            }
            BlockError::BlockReward(error) => {
                write!(f, "block reward credit failed: {error}")
            }
        }
    }
}

impl std::error::Error for BlockError {}

impl State {
    /// Canonical state encoding (PROTOCOL_SPEC.md §2.5):
    /// `count(u32 BE) || per-account (address(32) || balance(u128 BE)
    ///  || nonce(u64 BE)) in address order
    ///  || validator_count(u32 BE) || per-validator record in address
    ///  order || current_epoch(u64 BE)
    ///  || burn_mining(u128 BE) || burn_fee(u128 BE)
    ///  || burn_bridge(u128 BE)
    ///  || task_count(u32 BE) || per-task record in task-id order
    ///  || claim_count(u32 BE) || per-claim record in claim-id order
    ///  || points_count(u32 BE) || per-address (address(32) ||
    ///  points(u64 BE)) in address order
    ///  || difficulty_target(32) || solutions_in_epoch(u64 BE)
    ///  || epoch_points_count(u32 BE) || per-bucket (epoch(u64 BE)
    ///  || address(32) || points(u64 BE)) in key order
    ///  || bridge ledger (see `BridgeLedger::encode`)
    ///  || slashed_total(u128 BE)
    ///  || halving_interval_epochs(u64 BE)
    ///  || initial_pool_per_epoch(u64 BE)
    ///  || epoch_length_blocks(u64 BE)
    ///  || transition_height(u64 BE, u64::MAX = None)
    ///  || transition_stake_threshold(u64 BE)
    ///  || transition_height_threshold(u64 BE)
    ///  || issued_total(u128 BE)`.
    ///
    /// The chain id is NOT encoded (see the `chain_id` field
    /// doc): the fork-snapshot equality check across a fork
    /// boundary depends on it.
    ///
    /// New fields are always APPENDED at the end, so the encoding
    /// only grows: the Phase 12 `slashed_total` (ADR-060) is NOT
    /// the last field any more — the Phase 12 genesis parameters,
    /// the Phase 13 transition fields, and the Phase D
    /// `issued_total` were appended after it (see ADR-086 for
    /// the position history). This is a state-encoding /
    /// state-root change: every state root computed after this
    /// lands differs from the old layout's root for the same
    /// logical state, so existing chains cannot adopt it in
    /// place — it lands with the next genesis (fresh launch, new
    /// chain id), never by upgrade.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, self.accounts.len() as u32);
        for (addr, acc) in &self.accounts {
            put_fixed(&mut out, &addr.0);
            put_u128(&mut out, acc.balance.0);
            put_u64(&mut out, acc.nonce);
        }
        put_u32(&mut out, self.validators.len() as u32);
        for rec in self.validators.values() {
            out.extend_from_slice(&rec.encode());
        }
        put_u64(&mut out, self.current_epoch);
        put_u128(&mut out, self.burns.mining.0);
        put_u128(&mut out, self.burns.fee.0);
        put_u128(&mut out, self.burns.bridge.0);
        put_u32(&mut out, self.tasks.len() as u32);
        for rec in self.tasks.values() {
            out.extend_from_slice(&rec.encode());
        }
        put_u32(&mut out, self.claims.len() as u32);
        for rec in self.claims.values() {
            out.extend_from_slice(&rec.encode());
        }
        put_u32(&mut out, self.points.len() as u32);
        for (addr, points) in &self.points {
            put_fixed(&mut out, &addr.0);
            put_u64(&mut out, *points);
        }
        // Phase 5: difficulty target, per-epoch solution count,
        // and per-epoch point buckets (ADR-025/ADR-030). Appended
        // after the Phase 4 fields so the encoding only grows.
        put_fixed(&mut out, &self.difficulty_target);
        put_u64(&mut out, self.solutions_in_epoch);
        put_u32(&mut out, self.epoch_points.len() as u32);
        for ((epoch, addr), points) in &self.epoch_points {
            put_u64(&mut out, *epoch);
            put_fixed(&mut out, &addr.0);
            put_u64(&mut out, *points);
        }
        // Phase 8: bridge ledger (ADR-040). Appended after the
        // Phase 5 fields so the encoding only grows.
        out.extend_from_slice(&self.bridge.encode());
        // Phase 12: cumulative slashed total (ADR-060). Appended
        // after the bridge ledger, so the encoding only grows;
        // old-layout bytes are an exact prefix of the new
        // layout. No `State::decode` exists to update — state is
        // rebuilt by replaying blocks, never by loading serialized
        // state (see `TaskRecord` in vcr.rs) — so the new field is
        // only produced by `encode` and read back by tests/
        // tooling from its documented position (16 bytes before
        // the trailing 64: the three Phase 12 genesis parameters,
        // the three Phase 13 transition fields, and the Phase D
        // `issued_total`, 8 + 8 + 8 + 8 + 8 + 8 + 16 bytes after
        // it — see the round-trip test for the position).
        put_u128(&mut out, self.slashed_total.0);
        // Phase 12: emission parameters (ADR-070/071). Appended
        // after `slashed_total`, same append-only rule; they are
        // genesis parameters, fixed for the life of the chain.
        put_u64(&mut out, self.halving_interval_epochs);
        put_u64(&mut out, self.initial_pool_per_epoch);
        // Phase 12: epoch length (ADR-067/068). Appended after
        // the emission parameters, same rule; it is the third
        // genesis parameter (see `advance_to_height`).
        put_u64(&mut out, self.epoch_length_blocks);
        // Phase 13: transition state (ADR-063/080/089).
        // Appended after `epoch_length_blocks`, same
        // append-only rule; committed to by the state root.
        // `transition_height` is `u64::MAX` when None.
        put_u64(&mut out, self.transition_height.unwrap_or(u64::MAX));
        put_u64(&mut out, self.transition_stake_threshold);
        put_u64(&mut out, self.transition_height_threshold);
        // Phase D (W6): cumulative issuance ledger. Appended
        // last, after the transition fields, same append-only
        // rule; committed to by the state root. The field is
        // only produced by `encode` and read back by tests /
        // tooling from its documented position: the trailing
        // 16 bytes (see `slashed_total_encode_roundtrip_and_
        // state_root` for the position-tracking pattern).
        put_u128(&mut out, self.issued_total.0);
        out
    }

    /// State root: SHA-256 of the canonical state encoding.
    pub fn state_root(&self) -> Hash {
        Hash::of(&self.encode())
    }

    /// Balance of an account; zero for unknown accounts.
    pub fn balance(&self, addr: &Address) -> Amount {
        self.accounts
            .get(addr)
            .map(|a| a.balance)
            .unwrap_or(Amount::ZERO)
    }

    /// Nonce of an account; zero for unknown accounts.
    pub fn nonce(&self, addr: &Address) -> u64 {
        self.accounts.get(addr).map(|a| a.nonce).unwrap_or(0)
    }

    /// Total burned across all categories.
    pub fn total_burned(&self) -> Amount {
        self.burns.total()
    }

    /// Apply a transaction: a transfer, a VCR operation, a
    /// bridge operation, a bond (Phase 10, ADR-051), or an
    /// unbond / complete-unbond (audit fix E-05).
    /// Rules, in order:
    /// 1. The transaction must be semantically valid.
    /// 2. The sender account must exist — except for
    ///    unbond/complete-unbond, where a validator record
    ///    suffices (a miner-only validator may hold no account
    ///    yet; its first unbond transaction creates one).
    /// 3. The transaction nonce must equal the sender's nonce
    ///    (0 for a not-yet-created account).
    /// 4. Body-specific rules (transfer: balance covers the
    ///    amount; bond: balance covers the amount and the key
    ///    derives to the sender; unbond: bonded stake covers
    ///    the amount and no unbond is pending; complete-unbond:
    ///    a pending unbond has matured; VCR: see
    ///    `apply_vcr_op`).
    /// 5. On success the sender's nonce is consumed (exactly once)
    ///    and the body is applied; the recipient is credited
    ///    (created if it does not exist) for transfers.
    /// On any failure the state is unchanged.
    ///
    /// This is the unsigned inner transition, used by tests and by
    /// `apply_signed_transaction`. Blocks always use the signed path.
    pub fn apply_transaction(&mut self, tx: &Transaction) -> Result<Receipt, StateError> {
        tx.validate().map_err(StateError::InvalidTransaction)?;
        // The sender's nonce is the stored account nonce, or 0
        // when no account exists yet. A missing account is an
        // error for every body EXCEPT unbond/complete-unbond
        // (audit fix E-05): a miner whose PoW rewards auto-bonded
        // holds a validator record but may hold no account, and
        // its unbond transactions are how the account comes to
        // exist (nonce 0, consumed to 1 on first use — replay
        // protection is the nonce equality below, account or
        // not).
        let account_exists = self.accounts.contains_key(&tx.sender);
        let sender_nonce = self.nonce(&tx.sender);
        if tx.nonce != sender_nonce {
            return Err(StateError::NonceMismatch {
                expected: sender_nonce,
                got: tx.nonce,
            });
        }
        // The consumed nonce, computed before any mutation
        // (audit fixes E-06/E-14): a nonce of u64::MAX rejects
        // the transaction instead of wrapping.
        let new_nonce = sender_nonce
            .checked_add(1)
            .ok_or(StateError::NonceOverflow)?;
        match &tx.body {
            TxBody::Transfer { recipient, amount } => {
                if !account_exists {
                    return Err(StateError::UnknownSender);
                }
                let sender_balance = self.balance(&tx.sender);
                if sender_balance.0 < amount.0 {
                    return Err(StateError::InsufficientBalance {
                        balance: sender_balance.0,
                        needed: amount.0,
                    });
                }
                // Debit first, then credit from the POST-debit
                // balance (audit fix E-03): computing the
                // recipient's new balance before the debit made
                // a self-transfer mint `amount` out of thin air
                // (the credit overwrote the debit). Crediting
                // the post-debit balance makes a self-transfer
                // net zero — debit and credit cancel, only the
                // nonce moves. Both balances are computed before
                // any mutation (audit fix E-06).
                let new_sender_balance = sender_balance
                    .checked_sub(*amount)
                    .ok_or(StateError::AmountOverflow)?;
                let new_recipient_balance = if recipient == &tx.sender {
                    new_sender_balance
                        .checked_add(*amount)
                        .ok_or(StateError::AmountOverflow)?
                } else {
                    self.balance(recipient)
                        .checked_add(*amount)
                        .ok_or(StateError::AmountOverflow)?
                };

                // All checks passed; mutate.
                let sender_acc = self.accounts.get_mut(&tx.sender).unwrap();
                sender_acc.balance = new_sender_balance;
                sender_acc.nonce = new_nonce;
                self.accounts.entry(*recipient).or_default().balance = new_recipient_balance;

                Ok(Receipt {
                    tx_hash: tx.hash(),
                    state_root: self.state_root(),
                })
            }
            TxBody::Vcr(op) => self.apply_vcr_op(&tx.sender, tx.nonce, op),
            TxBody::Bridge(op) => self.apply_bridge_op(&tx.sender, tx.nonce, op),
            TxBody::Bond { pubkey, amount } => {
                // Phase 10 (ADR-051): the bond transaction.
                // `State::bond` moves the amount from the
                // spendable balance into bonded stake and
                // creates the validator record on a first bond;
                // it does NOT consume the nonce (it is also
                // used by genesis), so this arm consumes it
                // exactly once on success, like every
                // transaction. The receipt carries the
                // transaction hash (the mempool's identifier),
                // not `bond`'s synthetic record hash.
                self.bond(&tx.sender, pubkey, *amount)?;
                let sender_acc = self.accounts.get_mut(&tx.sender).unwrap();
                sender_acc.nonce = new_nonce;
                Ok(Receipt {
                    tx_hash: tx.hash(),
                    state_root: self.state_root(),
                })
            }
            TxBody::Unbond { amount } => {
                // Audit fix E-05: the unbond transaction.
                // `State::unbond` moves the amount from bonded
                // to unbonding stake; it does NOT consume the
                // nonce, so this arm consumes it exactly once
                // on success (creating the account for a
                // miner-only validator — see the account note
                // at the top of this function). A sender with
                // neither an account nor a validator record has
                // no identity to unbond from.
                if !account_exists && !self.validators.contains_key(&tx.sender) {
                    return Err(StateError::UnknownSender);
                }
                self.unbond(&tx.sender, *amount)?;
                self.accounts.entry(tx.sender).or_default().nonce = new_nonce;
                Ok(Receipt {
                    tx_hash: tx.hash(),
                    state_root: self.state_root(),
                })
            }
            TxBody::CompleteUnbond => {
                // Audit fix E-05: the complete-unbond
                // transaction. `State::complete_unbond` returns
                // the matured amount to the spendable balance
                // (creating the account if the validator never
                // had one); this arm consumes the nonce exactly
                // once on success.
                if !account_exists && !self.validators.contains_key(&tx.sender) {
                    return Err(StateError::UnknownSender);
                }
                self.complete_unbond(&tx.sender)?;
                self.accounts.entry(tx.sender).or_default().nonce = new_nonce;
                Ok(Receipt {
                    tx_hash: tx.hash(),
                    state_root: self.state_root(),
                })
            }
        }
    }

    /// Apply a VCR operation (Phase 4, ADR-019/ADR-021/ADR-022).
    ///
    /// The sender's nonce is consumed on success, like every
    /// transaction. On any failure the state is unchanged.
    ///
    /// - `TaskCreate`: registers the task (id derived from creator,
    ///   nonce, and spec hash). Any account may create a task.
    /// - `ClaimSubmit`: records the claim as `Submitted` with its
    ///   evidence stored in state, so any node can re-run the
    ///   adapter later. The task must exist and be open; the claim
    ///   id (task, claimant, evidence hash) must be unused —
    ///   resubmitting the same claim is a deterministic duplicate.
    /// - `ClaimVerify`: runs the adapter on the stored evidence.
    ///   The verifier must not be the claimant (no self-approval).
    ///   On success the claim becomes `Verified`, the claimant is
    ///   awarded 1 point, the task closes, and every other
    ///   submitted claim for the task is rejected (one task = one
    ///   point). On adapter failure the claim becomes `Rejected`
    ///   and the task stays open.
    /// - `ClaimDispute`: challenges a verified claim. The disputer
    ///   must not be the claimant. `Reverification` re-runs the
    ///   adapter: if it now fails, the claim is rejected and the
    ///   point revoked; if it still passes, the dispute is
    ///   rejected and the claim stays verified. `CopiedEvidence`
    ///   is recorded (dispute count) but never adjudicated — the
    ///   protocol cannot tell copied output from computed output.
    pub fn apply_vcr_op(
        &mut self,
        sender: &Address,
        sender_nonce: u64,
        op: &VcrOp,
    ) -> Result<Receipt, StateError> {
        use crate::vcr::MAX_EVIDENCE_LEN;
        // The sender must exist: the nonce is consumed below, and
        // this function must not panic on a direct call.
        if !self.accounts.contains_key(sender) {
            return Err(StateError::UnknownSender);
        }
        // The consumed nonce, computed before any mutation
        // (audit fixes E-06/E-14).
        let new_nonce = self
            .nonce(sender)
            .checked_add(1)
            .ok_or(StateError::NonceOverflow)?;
        let record_hash = match op {
            VcrOp::TaskCreate { spec } => {
                spec.validate().map_err(|msg| {
                    StateError::InvalidTransaction(ValidationError::InvalidTaskSpec(msg))
                })?;
                // Phase 5 difficulty floor (ADR-026): a hash
                // puzzle whose target is looser than the current
                // difficulty target would earn a point at
                // (near-)zero cost. Such tasks are rejected at
                // creation. Other kinds carry their own difficulty
                // in the committed expected output.
                if let crate::vcr::TaskParams::HashPuzzle { target } = &spec.params {
                    if target.0.as_slice() > self.difficulty_target.as_slice() {
                        return Err(StateError::PuzzleTargetTooEasy);
                    }
                }
                let task_id = TaskRecord::derive_id(sender, sender_nonce, spec);
                if self.tasks.contains_key(&task_id) {
                    return Err(StateError::TaskAlreadyExists);
                }
                let record = TaskRecord {
                    id: task_id,
                    spec: spec.clone(),
                    creator: *sender,
                    status: TaskStatus::Open,
                    created_epoch: self.current_epoch,
                };
                self.tasks.insert(task_id, record);
                task_id
            }
            VcrOp::ClaimSubmit { task_id, evidence } => {
                let task = self.tasks.get(task_id).ok_or(StateError::UnknownTask)?;
                if task.status != TaskStatus::Open {
                    return Err(StateError::TaskClosed);
                }
                if evidence.is_empty() {
                    return Err(StateError::InvalidTransaction(
                        ValidationError::EmptyEvidence,
                    ));
                }
                if evidence.len() > MAX_EVIDENCE_LEN {
                    return Err(StateError::InvalidTransaction(
                        ValidationError::EvidenceTooLong {
                            len: evidence.len(),
                        },
                    ));
                }
                let claim_id = ClaimRecord::derive_id(task_id, sender, evidence);
                if self.claims.contains_key(&claim_id) {
                    return Err(StateError::ClaimAlreadyExists);
                }
                let record = ClaimRecord {
                    id: claim_id,
                    task_id: *task_id,
                    claimant: *sender,
                    evidence: evidence.clone(),
                    status: ClaimStatus::Submitted,
                    reject_reason: None,
                    points_awarded: 0,
                    verified_by: None,
                    dispute_count: 0,
                    created_epoch: self.current_epoch,
                    verified_epoch: None,
                };
                self.claims.insert(claim_id, record);
                claim_id
            }
            VcrOp::ClaimVerify { claim_id } => {
                let (task_id, claimant, evidence) = {
                    let claim = self.claims.get(claim_id).ok_or(StateError::UnknownClaim)?;
                    if claim.status != ClaimStatus::Submitted {
                        return Err(StateError::ClaimNotSubmitted);
                    }
                    if claim.claimant == *sender {
                        return Err(StateError::SelfVerification);
                    }
                    (claim.task_id, claim.claimant, claim.evidence.clone())
                };
                let task = self.tasks.get(&task_id).ok_or(StateError::UnknownTask)?;
                if task.status != TaskStatus::Open {
                    return Err(StateError::TaskClosed);
                }
                let task_clone = task.clone();
                match verify_claim(&task_clone, &evidence) {
                    Ok(()) => {
                        let epoch = self.current_epoch;
                        // Phase 12 (ADR-072/073) mining burn,
                        // audit fix E-04: a flat 500 per solution,
                        // suspended for the first 4 epochs
                        // (ADR-066: N = dispute window 2 + 2) and
                        // effective from epoch 4. The burn is the
                        // anti-spam COST of a solution, so it must
                        // be payable in full before any point is
                        // awarded: a claimant whose spendable
                        // balance is below the due amount cannot
                        // verify a claim at all. (The old rule
                        // capped the charge at the balance, so a
                        // zero-balance claimant earned points for
                        // free and the anti-spam was void.) The
                        // claim stays `Submitted` on this error —
                        // fund the claimant and verify again.
                        let burn_charge: u128 = if crate::epoch::is_burn_effective(epoch) {
                            let due = crate::payout::BURN_PER_SOLUTION as u128;
                            let balance = self.balance(&claimant).0;
                            if balance < due {
                                return Err(StateError::ClaimantCannotPayBurn {
                                    balance,
                                    needed: due,
                                });
                            }
                            due
                        } else {
                            0
                        };
                        // Every checked value is computed BEFORE
                        // any mutation (audit fix E-06): points,
                        // bucket, claimant balance, burn total.
                        // From the first assignment below, nothing
                        // can fail.
                        let new_points = self
                            .points(&claimant)
                            .checked_add(POINTS_PER_VERIFIED_CLAIM)
                            .ok_or(StateError::AmountOverflow)?;
                        let new_bucket = self
                            .points_in_epoch(epoch, &claimant)
                            .checked_add(POINTS_PER_VERIFIED_CLAIM)
                            .ok_or(StateError::AmountOverflow)?;
                        let new_claimant_balance = self
                            .balance(&claimant)
                            .checked_sub(Amount(burn_charge))
                            .ok_or(StateError::AmountOverflow)?;
                        let new_mining_burn = self
                            .burns
                            .mining
                            .checked_add(Amount(burn_charge))
                            .ok_or(StateError::AmountOverflow)?;
                        // All checks passed; mutate.
                        let claim = self.claims.get_mut(claim_id).unwrap();
                        claim.status = ClaimStatus::Verified;
                        claim.verified_by = Some(*sender);
                        claim.verified_epoch = Some(epoch);
                        claim.points_awarded = POINTS_PER_VERIFIED_CLAIM;
                        self.points.insert(claimant, new_points);
                        // Phase 5 (ADR-025/ADR-030): a verified
                        // claim is one point in the claimant's
                        // bucket for this epoch. It counts toward
                        // the observed solution rate for the
                        // difficulty adjustment ONLY when it is a
                        // protocol hash puzzle: the difficulty
                        // controls puzzle hardness, so its sensor
                        // must measure puzzle solutions —
                        // demand-driven claims would let exogenous
                        // demand peg the difficulty at the cap.
                        self.solutions_in_epoch = if task_clone.spec.kind() == TaskKind::HashPuzzle
                        {
                            self.solutions_in_epoch.saturating_add(1)
                        } else {
                            self.solutions_in_epoch
                        };
                        self.epoch_points.insert((epoch, claimant), new_bucket);
                        if burn_charge > 0 {
                            // The claimant's account exists: the
                            // balance check above required at
                            // least `burn_charge` spendable.
                            let acc = self.accounts.get_mut(&claimant).unwrap();
                            acc.balance = new_claimant_balance;
                            self.burns.mining = new_mining_burn;
                        }
                        let task = self.tasks.get_mut(&task_id).unwrap();
                        task.status = TaskStatus::Closed;
                        // One task = one point: every other
                        // submitted claim for this task is now
                        // unresolvable; reject them with the
                        // reason recorded, so no claim dangles
                        // in `Submitted` forever.
                        for (other_id, other) in self.claims.iter_mut() {
                            if other.task_id == task_id
                                && *other_id != *claim_id
                                && other.status == ClaimStatus::Submitted
                            {
                                other.status = ClaimStatus::Rejected;
                                other.reject_reason = Some(ClaimRejectReason::TaskClosed);
                            }
                        }
                    }
                    Err(VerifyError::UnsupportedKind) => {
                        let claim = self.claims.get_mut(claim_id).unwrap();
                        claim.status = ClaimStatus::Rejected;
                        claim.reject_reason = Some(ClaimRejectReason::UnsupportedKind);
                    }
                    Err(_) => {
                        let claim = self.claims.get_mut(claim_id).unwrap();
                        claim.status = ClaimStatus::Rejected;
                        claim.reject_reason = Some(ClaimRejectReason::VerifyFailed);
                    }
                }
                *claim_id
            }
            VcrOp::ClaimDispute { claim_id, reason } => {
                let (task_id, claimant, evidence, verified_epoch) = {
                    let claim = self.claims.get(claim_id).ok_or(StateError::UnknownClaim)?;
                    if claim.status != ClaimStatus::Verified {
                        return Err(StateError::ClaimNotVerified);
                    }
                    if claim.claimant == *sender {
                        return Err(StateError::SelfDispute);
                    }
                    // Phase 5 dispute window (ADR-028): after
                    // `verified_epoch + DISPUTE_WINDOW_EPOCHS`
                    // the claim is final and cannot be disputed.
                    // A claim verified before Phase 5 has no
                    // recorded verification epoch; fall back to
                    // its creation epoch (never later than the
                    // verification epoch, so the fallback can only
                    // close the window early, never extend it).
                    let verified_epoch = claim.verified_epoch.unwrap_or(claim.created_epoch);
                    // Saturating: an epoch near u64::MAX (only
                    // from a crafted snapshot) must not panic
                    // the comparison (audit fix E-14).
                    if self.current_epoch
                        > verified_epoch.saturating_add(DISPUTE_WINDOW_EPOCHS)
                    {
                        return Err(StateError::DisputeWindowClosed {
                            verified_epoch,
                            current_epoch: self.current_epoch,
                        });
                    }
                    (
                        claim.task_id,
                        claim.claimant,
                        claim.evidence.clone(),
                        verified_epoch,
                    )
                };
                let task = self.tasks.get(&task_id).ok_or(StateError::UnknownTask)?;
                let task_clone = task.clone();
                let claim = self.claims.get_mut(claim_id).unwrap();
                claim.dispute_count = claim
                    .dispute_count
                    .checked_add(1)
                    .ok_or(StateError::AmountOverflow)?;
                match reason {
                    DisputeReason::Reverification => {
                        if verify_claim(&task_clone, &evidence).is_err() {
                            // Upheld: reject the claim and revoke
                            // the point. (With deterministic
                            // verification this can only happen if
                            // the stored evidence does not verify
                            // — e.g. a state-machine bug or a spec
                            // change — so the path is tested
                            // white-box; see the dispute tests.)
                            claim.status = ClaimStatus::Rejected;
                            claim.reject_reason = Some(ClaimRejectReason::VerifyFailed);
                            claim.points_awarded = 0;
                            let entry = self.points.entry(claimant).or_insert(0);
                            *entry = entry.saturating_sub(POINTS_PER_VERIFIED_CLAIM);
                            // Phase 5 (ADR-028/ADR-030): the
                            // revoked point leaves the epoch
                            // bucket it was counted in, so the
                            // reward formula never pays it; and if
                            // the verification was a hash puzzle in
                            // the current epoch, the observed puzzle
                            // solution count for the difficulty
                            // adjustment drops by one too.
                            let bucket = self
                                .epoch_points
                                .entry((verified_epoch, claimant))
                                .or_insert(0);
                            *bucket = bucket.saturating_sub(POINTS_PER_VERIFIED_CLAIM);
                            if verified_epoch == self.current_epoch
                                && task_clone.spec.kind() == TaskKind::HashPuzzle
                            {
                                self.solutions_in_epoch = self.solutions_in_epoch.saturating_sub(1);
                            }
                        }
                        // If verification still passes, the dispute
                        // is rejected: the claim stays Verified
                        // (dispute count recorded above).
                    }
                    DisputeReason::CopiedEvidence => {
                        // Not adjudicable on-chain (ADR-022): the
                        // allegation is recorded by the count
                        // above; the claim stays Verified.
                    }
                }
                *claim_id
            }
        };
        // Consume the sender's nonce exactly once, on success
        // (the checked value computed at entry).
        let sender_acc = self.accounts.get_mut(sender).unwrap();
        sender_acc.nonce = new_nonce;
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Apply a bridge operation (Phase 8, ADR-040/ADR-041).
    ///
    /// The sender's nonce is consumed on success, like every
    /// transaction. On any failure the state is unchanged.
    ///
    /// - `Lock`: debits the sender's native balance into the
    ///   locked pool (`locked_total` and `locked_cumulative`
    ///   both grow) and records the lock. The message id is
    ///   derived from the lock-time fields (sender, nonce,
    ///   chains, recipient, amount), so the receipt hash IS the
    ///   message id the relayer will carry.
    /// - `Mint`: credits wrapped to the message's recipient.
    ///   The certificate is verified in-state: the source
    ///   transaction must be signed under the source chain, its
    ///   fields must match the message exactly, its hash must
    ///   match `src_tx_hash`, the header's chain id and height
    ///   must match the message, and the Merkle proof must place
    ///   the transaction in that header's transaction root.
    ///   The message id must be unprocessed (replay rejected),
    ///   and the mint must keep `minted_total <= locked_seen`
    ///   after this message's amount joins `locked_seen`.
    ///   Finality of the source block IS checked here (Phase 10,
    ///   ADR-055, Q-20): the mint's finality proof must verify
    ///   against the source chain's validator set as tracked in
    ///   this chain's bridge ledger, and the tracked set must not
    ///   be stale for the source header. The orchestrator runs the
    ///   same check before submitting; neither layer trusts the
    ///   other.
    /// - `Burn`: debits the sender's wrapped balance
    ///   (`minted_total` shrinks with it) and records the burn.
    ///   Burning wrapped never touches the native burn ledgers:
    ///   bridge burn is never mining burn.
    /// - `Release`: the mirror of `Mint` for a burn message.
    ///   Credits native to the recipient from the locked pool
    ///   (`locked_total` shrinks, `released_total` grows) and
    ///   requires `released_total + amount <=
    ///   locked_cumulative`. Its finality proof is verified
    ///   in-state the same way as a mint's.
    /// - `SetUpdate`: replaces the tracked validator set for a
    ///   source chain with a newer one, proven by a finality
    ///   proof AND a set attestation against the set it
    ///   replaces (Phase 10, ADR-055; audit fix E-09). The
    ///   first set for a chain is a genesis trust anchor, never
    ///   a transaction.
    ///
    /// Chain binding (audit fix E-10): a lock/burn must name
    /// THIS chain as its source, and a mint/release message
    /// must name this chain as its destination — checked
    /// against `self.chain_id` in the transition, so the same
    /// lock cannot mint on two destinations and a burn cannot
    /// release against another chain's pool.
    ///
    /// Every op proves the supply invariant on its computed
    /// post-transition totals BEFORE mutating (audit fix E-06),
    /// then ends with `check_invariant` as a belt-and-braces
    /// re-check: the invariant is enforced in the transition,
    /// not just in tests, and a failing op leaves the state
    /// exactly as it was.
    pub fn apply_bridge_op(
        &mut self,
        sender: &Address,
        sender_nonce: u64,
        op: &BridgeOp,
    ) -> Result<Receipt, StateError> {
        // The sender must exist: the nonce is consumed below, and
        // this function must not panic on a direct call.
        if !self.accounts.contains_key(sender) {
            return Err(StateError::UnknownSender);
        }
        // The consumed nonce, computed before any mutation
        // (audit fixes E-06/E-14).
        let new_nonce = self
            .nonce(sender)
            .checked_add(1)
            .ok_or(StateError::NonceOverflow)?;
        let record_hash = match op {
            BridgeOp::Lock {
                src_chain_id,
                dest_chain_id,
                recipient,
                amount,
            } => {
                if amount.0 == 0 {
                    return Err(StateError::InvalidTransaction(ValidationError::ZeroAmount));
                }
                if src_chain_id == dest_chain_id {
                    return Err(StateError::InvalidTransaction(
                        ValidationError::InvalidBridgeOp(
                            "source and destination chains must differ",
                        ),
                    ));
                }
                // Chain binding (audit fix E-10): the native is
                // locked HERE, so this chain must be the source
                // the message names. A lock claiming another
                // source chain would record value against a
                // chain that never held it.
                if *src_chain_id != self.chain_id {
                    return Err(StateError::InvalidTransaction(
                        ValidationError::InvalidBridgeOp(
                            "lock source chain is not this chain",
                        ),
                    ));
                }
                let balance = self.balance(sender);
                if balance.0 < amount.0 {
                    return Err(StateError::InsufficientBalance {
                        balance: balance.0,
                        needed: amount.0,
                    });
                }
                let id = crate::bridge::BridgeMessage::derive_id(
                    BridgeMessageKind::Lock,
                    *src_chain_id,
                    *dest_chain_id,
                    sender,
                    sender_nonce,
                    recipient,
                    *amount,
                );
                if self.bridge.locks.contains_key(&id) {
                    // Unreachable through valid transactions (the
                    // nonce is consumed), kept as defense in depth:
                    // the same lock can never be recorded twice.
                    return Err(StateError::BridgeMessageAlreadyProcessed { id });
                }
                // Every checked value and the post-transition
                // invariant, computed before any mutation
                // (audit fix E-06).
                let new_sender_balance = balance
                    .checked_sub(*amount)
                    .ok_or(StateError::AmountOverflow)?;
                let new_locked_total = self
                    .bridge
                    .locked_total
                    .checked_add(*amount)
                    .ok_or(StateError::AmountOverflow)?;
                let new_locked_cumulative = self
                    .bridge
                    .locked_cumulative
                    .checked_add(*amount)
                    .ok_or(StateError::AmountOverflow)?;
                if !Self::bridge_invariant_holds(
                    new_locked_total,
                    new_locked_cumulative,
                    self.bridge.released_total,
                    self.bridge.minted_total,
                    self.bridge.locked_seen,
                    self.wrapped_sum().ok_or(StateError::BridgeInvariantViolated)?,
                ) {
                    return Err(StateError::BridgeInvariantViolated);
                }
                // All checks passed; mutate.
                let sender_acc = self.accounts.get_mut(sender).unwrap();
                sender_acc.balance = new_sender_balance;
                self.bridge.locked_total = new_locked_total;
                self.bridge.locked_cumulative = new_locked_cumulative;
                self.bridge.locks.insert(
                    id,
                    BridgeLockRecord {
                        id,
                        src_chain_id: *src_chain_id,
                        dest_chain_id: *dest_chain_id,
                        sender: *sender,
                        recipient: *recipient,
                        amount: *amount,
                        created_epoch: self.current_epoch,
                    },
                );
                self.bridge.check_invariant()?;
                id
            }
            BridgeOp::Mint {
                message,
                source_header,
                inclusion,
                source_tx,
                finality,
            } => {
                let id = self.verify_bridge_certificate(
                    message,
                    BridgeMessageKind::Lock,
                    source_header,
                    inclusion,
                    source_tx,
                    finality,
                    &BridgeOp::Lock {
                        src_chain_id: message.src_chain_id,
                        dest_chain_id: message.dest_chain_id,
                        recipient: message.recipient,
                        amount: message.amount,
                    },
                )?;
                if self.bridge.processed.contains(&id) {
                    return Err(StateError::BridgeMessageAlreadyProcessed { id });
                }
                // The supply check: after this message's amount
                // joins the proven locked total, the wrapped
                // outstanding must not exceed it.
                let new_locked_seen = self
                    .bridge
                    .locked_seen
                    .checked_add(message.amount)
                    .ok_or(StateError::AmountOverflow)?;
                let new_minted = self
                    .bridge
                    .minted_total
                    .checked_add(message.amount)
                    .ok_or(StateError::AmountOverflow)?;
                if new_minted.0 > new_locked_seen.0 {
                    return Err(StateError::BridgeMintExceedsLocked {
                        minted_total: self.bridge.minted_total.0,
                        locked_seen: self.bridge.locked_seen.0,
                        amount: message.amount.0,
                    });
                }
                // The recipient's new wrapped balance and the
                // post-transition invariant, computed before any
                // mutation (audit fix E-06).
                let new_recipient_wrapped = self
                    .bridge
                    .wrapped_balance(&message.recipient)
                    .checked_add(message.amount)
                    .ok_or(StateError::AmountOverflow)?;
                let new_wrapped_sum = self
                    .wrapped_sum()
                    .and_then(|s| s.checked_add(message.amount.0))
                    .ok_or(StateError::BridgeInvariantViolated)?;
                if !Self::bridge_invariant_holds(
                    self.bridge.locked_total,
                    self.bridge.locked_cumulative,
                    self.bridge.released_total,
                    new_minted,
                    new_locked_seen,
                    new_wrapped_sum,
                ) {
                    return Err(StateError::BridgeInvariantViolated);
                }
                // All checks passed; mutate.
                self.bridge.locked_seen = new_locked_seen;
                self.bridge.minted_total = new_minted;
                self.bridge
                    .wrapped
                    .insert(message.recipient, new_recipient_wrapped);
                self.bridge.processed.insert(id);
                self.bridge.check_invariant()?;
                id
            }
            BridgeOp::Burn {
                src_chain_id,
                dest_chain_id,
                recipient,
                amount,
            } => {
                if amount.0 == 0 {
                    return Err(StateError::InvalidTransaction(ValidationError::ZeroAmount));
                }
                if src_chain_id == dest_chain_id {
                    return Err(StateError::InvalidTransaction(
                        ValidationError::InvalidBridgeOp(
                            "source and destination chains must differ",
                        ),
                    ));
                }
                // Chain binding (audit fix E-10): the wrapped is
                // burned HERE, so this chain must be the source
                // the message names.
                if *src_chain_id != self.chain_id {
                    return Err(StateError::InvalidTransaction(
                        ValidationError::InvalidBridgeOp(
                            "burn source chain is not this chain",
                        ),
                    ));
                }
                let balance = self.bridge.wrapped_balance(sender);
                if balance.0 < amount.0 {
                    return Err(StateError::BridgeInsufficientWrapped {
                        balance: balance.0,
                        needed: amount.0,
                    });
                }
                let id = crate::bridge::BridgeMessage::derive_id(
                    BridgeMessageKind::Burn,
                    *src_chain_id,
                    *dest_chain_id,
                    sender,
                    sender_nonce,
                    recipient,
                    *amount,
                );
                if self.bridge.burns.contains_key(&id) {
                    return Err(StateError::BridgeMessageAlreadyProcessed { id });
                }
                // Every checked value and the post-transition
                // invariant, computed before any mutation
                // (audit fix E-06).
                let new_sender_wrapped = balance
                    .checked_sub(*amount)
                    .ok_or(StateError::AmountOverflow)?;
                let new_minted = self
                    .bridge
                    .minted_total
                    .checked_sub(*amount)
                    .ok_or(StateError::BridgeInvariantViolated)?;
                let new_wrapped_sum = self
                    .wrapped_sum()
                    .and_then(|s| s.checked_sub(amount.0))
                    .ok_or(StateError::BridgeInvariantViolated)?;
                if !Self::bridge_invariant_holds(
                    self.bridge.locked_total,
                    self.bridge.locked_cumulative,
                    self.bridge.released_total,
                    new_minted,
                    self.bridge.locked_seen,
                    new_wrapped_sum,
                ) {
                    return Err(StateError::BridgeInvariantViolated);
                }
                // All checks passed; mutate.
                if new_sender_wrapped.0 == 0 {
                    self.bridge.wrapped.remove(sender);
                } else {
                    self.bridge.wrapped.insert(*sender, new_sender_wrapped);
                }
                self.bridge.minted_total = new_minted;
                self.bridge.burns.insert(
                    id,
                    BridgeBurnRecord {
                        id,
                        src_chain_id: *src_chain_id,
                        dest_chain_id: *dest_chain_id,
                        sender: *sender,
                        recipient: *recipient,
                        amount: *amount,
                        created_epoch: self.current_epoch,
                    },
                );
                self.bridge.check_invariant()?;
                id
            }
            BridgeOp::Release {
                message,
                source_header,
                inclusion,
                source_tx,
                finality,
            } => {
                let id = self.verify_bridge_certificate(
                    message,
                    BridgeMessageKind::Burn,
                    source_header,
                    inclusion,
                    source_tx,
                    finality,
                    &BridgeOp::Burn {
                        src_chain_id: message.src_chain_id,
                        dest_chain_id: message.dest_chain_id,
                        recipient: message.recipient,
                        amount: message.amount,
                    },
                )?;
                if self.bridge.processed.contains(&id) {
                    return Err(StateError::BridgeMessageAlreadyProcessed { id });
                }
                // The release check: native returned never exceeds
                // native ever locked on this chain.
                let new_released = self
                    .bridge
                    .released_total
                    .checked_add(message.amount)
                    .ok_or(StateError::AmountOverflow)?;
                if new_released.0 > self.bridge.locked_cumulative.0 {
                    return Err(StateError::BridgeReleaseExceedsLocked {
                        released_total: self.bridge.released_total.0,
                        locked_cumulative: self.bridge.locked_cumulative.0,
                        amount: message.amount.0,
                    });
                }
                // Every checked value and the post-transition
                // invariant, computed before any mutation
                // (audit fix E-06).
                let new_locked_total = self
                    .bridge
                    .locked_total
                    .checked_sub(message.amount)
                    .ok_or(StateError::BridgeInvariantViolated)?;
                let new_balance = self
                    .balance(&message.recipient)
                    .checked_add(message.amount)
                    .ok_or(StateError::AmountOverflow)?;
                if !Self::bridge_invariant_holds(
                    new_locked_total,
                    self.bridge.locked_cumulative,
                    new_released,
                    self.bridge.minted_total,
                    self.bridge.locked_seen,
                    self.wrapped_sum().ok_or(StateError::BridgeInvariantViolated)?,
                ) {
                    return Err(StateError::BridgeInvariantViolated);
                }
                // All checks passed; mutate.
                self.bridge.locked_total = new_locked_total;
                self.bridge.released_total = new_released;
                self.accounts.entry(message.recipient).or_default().balance = new_balance;
                self.bridge.processed.insert(id);
                self.bridge.check_invariant()?;
                id
            }
            BridgeOp::SetUpdate {
                src_chain_id,
                new_set,
                header,
                finality,
                set_attestation,
            } => {
                // The light-client set update (Phase 10, ADR-055,
                // Q-20): replace the tracked validator set for a
                // source chain with a newer one, proven by a
                // finality proof against the set it replaces.
                // Checks, in order:
                // 1. A set is already tracked for this chain: the
                //    first set is a genesis trust anchor, never a
                //    transaction — there is no earlier set to
                //    prove it against.
                // 2. The header, the new set, and the op all name
                //    the same source chain, and the new set is as
                //    of the header's height (the header's state
                //    root is what commits the new set).
                // 3. The new set advances the tracked set: its
                //    height is strictly newer. A replayed or
                //    older update is rejected, never applied.
                // 4. The new set is well-formed (non-empty,
                //    address-ordered, no zero power, keys derive
                //    to their addresses).
                // 5. The header finalized under the OLD set: the
                //    precommits verify against the currently
                //    tracked set. No staleness check here — a
                //    stale set is exactly what an update refreshes.
                // 6. The OLD set attests THIS new set for THIS
                //    header (audit fix E-09): quorum signatures
                //    over the payload binding the new set's hash
                //    to the header's hash. The state machine
                //    cannot recompute the set from the header's
                //    state root (it holds no source state), so
                //    the binding is the old set's own signature
                //    over the set it is handing over to — a
                //    public finalized header alone installs
                //    nothing.
                let tracked = self.bridge.tracked_sets.get(src_chain_id).ok_or(
                    StateError::BridgeNoTrackedValidatorSet {
                        chain_id: *src_chain_id,
                    },
                )?;
                if header.chain_id != *src_chain_id {
                    return Err(StateError::BridgeSetUpdateInvalid(
                        "set-update header is for a different chain",
                    ));
                }
                if new_set.chain_id != *src_chain_id {
                    return Err(StateError::BridgeSetUpdateInvalid(
                        "new set is for a different chain",
                    ));
                }
                if new_set.as_of_height != header.height {
                    return Err(StateError::BridgeSetUpdateInvalid(
                        "new set is not as of the header height",
                    ));
                }
                if header.height <= tracked.as_of_height {
                    return Err(StateError::BridgeSetUpdateInvalid(
                        "set update does not advance the tracked set",
                    ));
                }
                new_set
                    .check_well_formed()
                    .map_err(StateError::BridgeSetUpdateInvalid)?;
                let client = crate::bridge::LightClient::new(tracked);
                client
                    .verify_finality(header, finality)
                    .map_err(|e| match e {
                        crate::bridge::LightClientError::EmptyProof => {
                            StateError::BridgeFinalityProofInvalid("finality proof is empty")
                        }
                        crate::bridge::LightClientError::BadSignature => {
                            StateError::BridgeFinalityProofInvalid(
                                "a precommit signature does not verify",
                            )
                        }
                        crate::bridge::LightClientError::SignerMismatch { .. } => {
                            StateError::BridgeFinalityProofInvalid(
                                "a precommit public key does not derive to its voter",
                            )
                        }
                        crate::bridge::LightClientError::InvalidPublicKey => {
                            StateError::BridgeFinalityProofInvalid(
                                "a precommit public key is not a valid Ed25519 point",
                            )
                        }
                        crate::bridge::LightClientError::UnknownVoter => {
                            StateError::BridgeFinalityProofInvalid(
                                "a precommit comes from outside the tracked validator set",
                            )
                        }
                        crate::bridge::LightClientError::NoQuorum { .. } => {
                            StateError::BridgeFinalityProofInvalid(
                                "precommit power does not reach quorum",
                            )
                        }
                        crate::bridge::LightClientError::StaleSet { .. } => {
                            unreachable!("set updates verify finality without the staleness check")
                        }
                    })?;
                // Check 6 (audit fix E-09): the tracked set's
                // quorum attests this exact new set for this
                // exact header. Without it, anyone holding the
                // public header + finality proof above could
                // install a set of their own choosing.
                client
                    .verify_set_attestation(header, new_set, set_attestation)
                    .map_err(|e| match e {
                        crate::bridge::LightClientError::EmptyProof => {
                            StateError::BridgeSetAttestationInvalid("set attestation is empty")
                        }
                        crate::bridge::LightClientError::BadSignature => {
                            StateError::BridgeSetAttestationInvalid(
                                "a set attestation signature does not verify",
                            )
                        }
                        crate::bridge::LightClientError::SignerMismatch { .. } => {
                            StateError::BridgeSetAttestationInvalid(
                                "a set attestation public key does not derive to its voter",
                            )
                        }
                        crate::bridge::LightClientError::InvalidPublicKey => {
                            StateError::BridgeSetAttestationInvalid(
                                "a set attestation public key is not a valid Ed25519 point",
                            )
                        }
                        crate::bridge::LightClientError::UnknownVoter => {
                            StateError::BridgeSetAttestationInvalid(
                                "a set attestation comes from outside the tracked validator set",
                            )
                        }
                        crate::bridge::LightClientError::NoQuorum { .. } => {
                            StateError::BridgeSetAttestationInvalid(
                                "set attestation power does not reach quorum",
                            )
                        }
                        crate::bridge::LightClientError::StaleSet { .. } => {
                            unreachable!("set attestations verify without the staleness check")
                        }
                    })?;
                // The invariant on the CURRENT totals, checked
                // before mutating (audit fix E-06): a set update
                // changes no totals, so this proves the
                // post-transition check cannot fail.
                self.bridge.check_invariant()?;
                // All checks passed; mutate.
                self.bridge
                    .tracked_sets
                    .insert(*src_chain_id, new_set.clone());
                self.bridge.check_invariant()?;
                Hash::of(&{
                    let mut v = crate::bridge::BRIDGE_SET_UPDATE_DOMAIN.to_vec();
                    crate::encoding::put_u64(&mut v, *src_chain_id);
                    v.extend_from_slice(&new_set.encode());
                    v
                })
            }
        };
        // Consume the sender's nonce exactly once, on success
        // (the checked value computed at entry).
        let sender_acc = self.accounts.get_mut(sender).unwrap();
        sender_acc.nonce = new_nonce;
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Sum of the wrapped balances, checked. `None` on
    /// overflow (a corrupt ledger — the invariant check would
    /// reject it). Read-only; used to prove the bridge supply
    /// invariant on computed totals before mutating (audit fix
    /// E-06).
    fn wrapped_sum(&self) -> Option<u128> {
        self.bridge
            .wrapped
            .values()
            .try_fold(0u128, |acc, b| acc.checked_add(b.0))
    }

    /// The bridge supply invariant evaluated on computed
    /// post-transition totals: exactly the four equations
    /// `BridgeLedger::check_invariant` enforces, so a
    /// transition can prove the invariant will hold before it
    /// mutates anything (audit fix E-06).
    fn bridge_invariant_holds(
        locked_total: Amount,
        locked_cumulative: Amount,
        released_total: Amount,
        minted_total: Amount,
        locked_seen: Amount,
        wrapped_sum: u128,
    ) -> bool {
        minted_total.0 <= locked_seen.0
            && released_total.0 <= locked_cumulative.0
            && locked_cumulative.checked_sub(released_total) == Some(locked_total)
            && wrapped_sum == minted_total.0
    }

    /// Verify a mint/release certificate against the message it
    /// claims to prove. Checks, in order:
    ///
    /// 1. The message kind matches the operation (Lock for mint,
    ///    Burn for release) and the amount is positive.
    /// 2. The message names THIS chain as its destination
    ///    (audit fix E-10): a lock mints only on the chain it
    ///    was locked for, and a burn releases only on the chain
    ///    it names — never on a third chain that happens to
    ///    track the same source set.
    /// 3. The source header belongs to the message's source chain
    ///    and height.
    /// 4. The source transaction's hash is the message's
    ///    `src_tx_hash`.
    /// 5. The source transaction is signed under the source chain
    ///    id (so the certificate cannot reuse a signature from
    ///    another chain).
    /// 6. The source transaction IS the lock/burn the message
    ///    describes: same sender, nonce, chains, recipient, and
    ///    amount. A forged message claiming more than the real
    ///    lock fails here — the fields are bound to the signed
    ///    transaction, not just to the message.
    /// 7. The Merkle proof places the source transaction in the
    ///    source header's transaction root.
    /// 8. Finality (Phase 10, ADR-055, Q-20): the source header
    ///    finalized under the source chain's validator set as
    ///    this chain tracks it — the finality proof's precommits
    ///    verify against the tracked set and reach quorum, and
    ///    the tracked set is not stale for this header. This
    ///    runs in the state machine, so a mint submitted
    ///    directly — bypassing the orchestrator — is refused
    ///    exactly the same way. The orchestrator runs the same
    ///    check before submitting; neither layer trusts the
    ///    other.
    ///
    /// Returns the message id on success.
    fn verify_bridge_certificate(
        &self,
        message: &crate::bridge::BridgeMessage,
        expected_kind: BridgeMessageKind,
        source_header: &crate::types::BlockHeader,
        inclusion: &crate::merkle::MerkleProof,
        source_tx: &SignedTransaction,
        finality: &crate::bridge::FinalityProof,
        expected_op: &BridgeOp,
    ) -> Result<Hash, StateError> {
        if message.kind != expected_kind {
            return Err(StateError::BridgeCertificateMismatch(
                "message kind does not match the operation",
            ));
        }
        if message.amount.0 == 0 {
            return Err(StateError::BridgeCertificateMismatch(
                "message amount is zero",
            ));
        }
        // Chain binding (audit fix E-10): this chain must be
        // the destination the message names. Without it, the
        // same lock mints on every chain tracking the source,
        // and a burn releases against any chain's locked pool.
        if message.dest_chain_id != self.chain_id {
            return Err(StateError::BridgeCertificateMismatch(
                "message destination is not this chain",
            ));
        }
        if source_header.chain_id != message.src_chain_id {
            return Err(StateError::BridgeCertificateMismatch(
                "source header is for a different chain than the message",
            ));
        }
        if source_header.height != message.src_height {
            return Err(StateError::BridgeCertificateMismatch(
                "source header height does not match the message",
            ));
        }
        let tx_hash = source_tx.hash();
        if tx_hash != message.src_tx_hash {
            return Err(StateError::BridgeCertificateMismatch(
                "source transaction hash does not match the message",
            ));
        }
        source_tx
            .verify(message.src_chain_id)
            .map_err(StateError::InvalidSignature)?;
        match &source_tx.tx.body {
            TxBody::Bridge(op) if op == expected_op => {}
            _ => {
                return Err(StateError::BridgeCertificateMismatch(
                    "source transaction is not the lock/burn the message describes",
                ));
            }
        }
        if source_tx.tx.sender != message.sender || source_tx.tx.nonce != message.sender_nonce {
            return Err(StateError::BridgeCertificateMismatch(
                "source transaction sender or nonce does not match the message",
            ));
        }
        if !verify_merkle_proof(&source_header.tx_root, &tx_hash, inclusion) {
            return Err(StateError::BridgeInclusionProofInvalid);
        }
        // 8. Finality, in-state (ADR-055): the header must have
        // finalized under the tracked set for its chain, and the
        // tracked set must not be stale for this header.
        let tracked = self.bridge.tracked_sets.get(&message.src_chain_id).ok_or(
            StateError::BridgeNoTrackedValidatorSet {
                chain_id: message.src_chain_id,
            },
        )?;
        let client = crate::bridge::LightClient::new(tracked);
        client
            .verify_header(source_header, finality)
            .map_err(|e| match e {
                crate::bridge::LightClientError::EmptyProof => {
                    StateError::BridgeFinalityProofInvalid("finality proof is empty")
                }
                crate::bridge::LightClientError::BadSignature => {
                    StateError::BridgeFinalityProofInvalid("a precommit signature does not verify")
                }
                crate::bridge::LightClientError::SignerMismatch { .. } => {
                    StateError::BridgeFinalityProofInvalid(
                        "a precommit public key does not derive to its voter",
                    )
                }
                crate::bridge::LightClientError::InvalidPublicKey => {
                    StateError::BridgeFinalityProofInvalid(
                        "a precommit public key is not a valid Ed25519 point",
                    )
                }
                crate::bridge::LightClientError::UnknownVoter => {
                    StateError::BridgeFinalityProofInvalid(
                        "a precommit comes from outside the tracked validator set",
                    )
                }
                crate::bridge::LightClientError::NoQuorum { .. } => {
                    StateError::BridgeFinalityProofInvalid("precommit power does not reach quorum")
                }
                crate::bridge::LightClientError::StaleSet {
                    as_of_height,
                    header_height,
                    max_age,
                } => StateError::BridgeStaleValidatorSet {
                    chain_id: message.src_chain_id,
                    as_of_height,
                    header_height,
                    max_age,
                },
            })?;
        Ok(message.id())
    }

    /// Wrapped balance held by an address on this chain; zero for
    /// unknown addresses. Wrapped is a separate token from the
    /// native balance (`balance`): it never mixes with native
    /// supply accounting.
    pub fn wrapped_balance(&self, addr: &Address) -> Amount {
        self.bridge.wrapped_balance(addr)
    }

    /// Check the bridge supply invariant on this state
    /// (ADR-041). Exposed for reconciliation and tests; every
    /// bridge transition already calls it.
    pub fn check_bridge_invariant(&self) -> Result<(), StateError> {
        self.bridge.check_invariant()
    }

    /// Points held by an address; zero for unknown addresses.
    /// Points are recorded only (ADR-021): not voting power, not
    /// spendable balance, not convertible to tokens in Phase 4.
    pub fn points(&self, addr: &Address) -> u64 {
        self.points.get(addr).copied().unwrap_or(0)
    }

    /// Apply a signed transfer: verify the Ed25519 signature first
    /// (against `chain_id`), then apply the inner transition. A bad
    /// signature leaves the state unchanged.
    ///
    /// The chain id must be this state's own chain (audit fix
    /// E-10): a transaction signed for another chain never
    /// applies here, even if the caller verified it under that
    /// other chain's id.
    pub fn apply_signed_transaction(
        &mut self,
        stx: &SignedTransaction,
        chain_id: u64,
    ) -> Result<Receipt, StateError> {
        if chain_id != self.chain_id {
            return Err(StateError::WrongChainId {
                expected: self.chain_id,
                got: chain_id,
            });
        }
        stx.verify(chain_id).map_err(StateError::InvalidSignature)?;
        self.apply_transaction(&stx.tx)
    }

    /// Apply a burn: permanently remove `amount` from `burner`'s
    /// balance and add it to the named category's ledger.
    ///
    /// Burn alone never creates a mining reward (master plan §2.5);
    /// this function only moves value out of circulation. The burn
    /// record hash is SHA-256 over
    /// `b"sicash-burn-v1" || category_byte || burner(32)
    ///  || amount(u128 BE) || ledger_total_after(u128 BE)`,
    /// so receipts for different categories can never collide.
    pub fn apply_burn(
        &mut self,
        burner: &Address,
        amount: Amount,
        category: BurnCategory,
    ) -> Result<Receipt, StateError> {
        if amount.0 == 0 {
            return Err(StateError::InvalidTransaction(ValidationError::ZeroAmount));
        }
        let acc = self.accounts.get(burner).ok_or(StateError::UnknownSender)?;
        if acc.balance.0 < amount.0 {
            return Err(StateError::InsufficientBalance {
                balance: acc.balance.0,
                needed: amount.0,
            });
        }
        let new_total = self
            .burns
            .get(category)
            .checked_add(amount)
            .ok_or(StateError::AmountOverflow)?;

        let acc = self.accounts.get_mut(burner).unwrap();
        acc.balance = acc.balance.checked_sub(amount).unwrap();
        // Assign the precomputed total (audit fix E-06): the
        // ledger addition was already proven above, so no
        // fallible step remains after the debit.
        match category {
            BurnCategory::Mining => self.burns.mining = new_total,
            BurnCategory::Fee => self.burns.fee = new_total,
            BurnCategory::Bridge => self.burns.bridge = new_total,
        }

        let record_hash = Hash::of(&{
            let mut v = b"sicash-burn-v1".to_vec();
            v.push(category.code());
            put_fixed(&mut v, &burner.0);
            put_u128(&mut v, amount.0);
            put_u128(&mut v, new_total.0);
            v
        });
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Bond `amount` of `address`'s spendable balance into bonded
    /// stake. The address must derive from `pubkey` (ADR-006); a
    /// first bond creates the validator record, a later bond tops
    /// it up. Bonded stake counts as voting power (Phase 2).
    /// The epoch recorded is the state's current epoch.
    pub fn bond(
        &mut self,
        address: &Address,
        pubkey: &[u8; 32],
        amount: Amount,
    ) -> Result<Receipt, StateError> {
        if Address::from_pubkey(pubkey) != *address {
            return Err(StateError::PubkeyAddressMismatch);
        }
        if amount.0 == 0 {
            return Err(StateError::InvalidTransaction(ValidationError::ZeroAmount));
        }
        let acc = self
            .accounts
            .get(address)
            .ok_or(StateError::UnknownSender)?;
        if acc.balance.0 < amount.0 {
            return Err(StateError::InsufficientBalance {
                balance: acc.balance.0,
                needed: amount.0,
            });
        }
        // Every check and every checked value BEFORE any
        // mutation (audit fix E-06): the record's key is
        // verified and the new bonded total computed while the
        // balance is still untouched, so a rejected bond
        // neither debits the account nor creates a record.
        if let Some(rec) = self.validators.get(address) {
            if rec.pubkey != *pubkey {
                // Defensive: the derivation check above already
                // implies this, since two keys cannot derive to
                // one address without a SHA-256 collision. Kept
                // so the record can never hold a key that does
                // not match its address.
                return Err(StateError::PubkeyAddressMismatch);
            }
        }
        let new_bonded = self
            .validators
            .get(address)
            .map(|r| r.bonded_stake)
            .unwrap_or(Amount::ZERO)
            .checked_add(amount)
            .ok_or(StateError::AmountOverflow)?;
        let new_balance = acc
            .balance
            .checked_sub(amount)
            .ok_or(StateError::AmountOverflow)?;

        // All checks passed; mutate.
        self.accounts.get_mut(address).unwrap().balance = new_balance;
        let epoch = self.current_epoch;
        let rec = self
            .validators
            .entry(*address)
            .or_insert_with(|| ValidatorRecord::new(*address, *pubkey, epoch));
        rec.bonded_stake = new_bonded;

        let record_hash = Hash::of(&{
            let mut v = b"sicash-bond-v1".to_vec();
            put_fixed(&mut v, &address.0);
            put_u128(&mut v, amount.0);
            put_u128(&mut v, new_bonded.0);
            v
        });
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Credit a PoW block reward as BONDED stake (Phase 12,
    /// ADR-064): a miner's block reward is never spendable. A
    /// first credit creates the validator record (bonded at the
    /// current epoch, as `bond` does); later credits top it up.
    /// Returns `true` when this credit makes the miner an active
    /// validator (bonded stake reaches the minimum bond 1,000).
    /// The reward AMOUNT is a caller parameter: its value and
    /// source (share of the daily pool vs separate issuance) are
    /// undecided — see OPEN_QUESTIONS.md (Phase 12 follow-up).
    /// No reward is issued by the BFT path; the caller is the
    /// PoW mining mode, which does not exist in the node yet
    /// (see OPEN_QUESTIONS.md).
    /// Phase D (W6): the credited amount is issuance and is
    /// recorded in the cumulative `issued_total` ledger; a zero
    /// reward credits nothing and records nothing.
    pub fn credit_block_reward(
        &mut self,
        miner: &Address,
        pubkey: &[u8; 32],
        reward: Amount,
    ) -> Result<bool, StateError> {
        // Phase 13: a zero reward is an unconditional no-op —
        // checked BEFORE the pubkey, so a PoS block (reward 0)
        // applies regardless of the header's `proposer_pubkey`
        // field, which carries no key in BFT/PoS mode. A
        // positive reward still requires the pubkey to derive
        // to the miner (checked below).
        if reward.0 == 0 {
            return Ok(false);
        }
        if Address::from_pubkey(pubkey) != *miner {
            return Err(StateError::PubkeyAddressMismatch);
        }
        // Every check and every checked value BEFORE any
        // mutation (audit fix E-06): the record's key is
        // verified and both totals computed while the state is
        // untouched, so a rejected credit creates no record.
        if let Some(rec) = self.validators.get(miner) {
            if rec.pubkey != *pubkey {
                return Err(StateError::PubkeyAddressMismatch);
            }
        }
        let before = self
            .validators
            .get(miner)
            .map(|r| r.bonded_stake.0)
            .unwrap_or(0);
        // Phase D (W6): a block reward CREATES supply — it is
        // not drawn from any funded pool — so the credited amount
        // is issuance, recorded in the cumulative ledger
        // (`issued_total`). Computed before mutating, so an
        // overflow error leaves the state unchanged (the slash
        // pattern, ADR-060).
        let new_bonded = Amount(before)
            .checked_add(reward)
            .ok_or(StateError::AmountOverflow)?;
        let new_issued_total = self
            .issued_total
            .checked_add(reward)
            .ok_or(StateError::AmountOverflow)?;
        // All checks passed; mutate.
        let epoch = self.current_epoch;
        let rec = self
            .validators
            .entry(*miner)
            .or_insert_with(|| ValidatorRecord::new(*miner, *pubkey, epoch));
        rec.bonded_stake = new_bonded;
        self.issued_total = new_issued_total;
        Ok(before < crate::payout::MINIMUM_BOND
            && new_bonded.0 >= crate::payout::MINIMUM_BOND)
    }

    /// Start unbonding `amount` of a validator's bonded stake. The
    /// amount moves to the unbonding (locked) balance and matures at
    /// `current_epoch + UNBONDING_DELAY_EPOCHS`. Unbonding stake
    /// does NOT count as voting power. Only one pending unbond per
    /// validator at a time (ADR-009).
    pub fn unbond(&mut self, address: &Address, amount: Amount) -> Result<Receipt, StateError> {
        if amount.0 == 0 {
            return Err(StateError::InvalidTransaction(ValidationError::ZeroAmount));
        }
        // Validate against the immutable record and compute
        // every new value before mutating (audit fixes
        // E-05/E-06/E-14): the maturity epoch is checked
        // arithmetic, never a panic on an extreme epoch.
        let rec = self
            .validators
            .get(address)
            .ok_or(StateError::UnknownValidator)?;
        if rec.unbonding_stake.0 > 0 {
            return Err(StateError::UnbondAlreadyPending);
        }
        if rec.bonded_stake.0 < amount.0 {
            return Err(StateError::InsufficientBondedStake {
                bonded: rec.bonded_stake.0,
                needed: amount.0,
            });
        }
        let new_bonded = rec
            .bonded_stake
            .checked_sub(amount)
            .ok_or(StateError::AmountOverflow)?;
        let complete_epoch = self
            .current_epoch
            .checked_add(UNBONDING_DELAY_EPOCHS)
            .ok_or(StateError::AmountOverflow)?;
        // All checks passed; mutate.
        let rec = self.validators.get_mut(address).unwrap();
        rec.bonded_stake = new_bonded;
        rec.unbonding_stake = amount;
        rec.unbonding_complete_epoch = Some(complete_epoch);

        let record_hash = Hash::of(&{
            let mut v = b"sicash-unbond-v1".to_vec();
            put_fixed(&mut v, &address.0);
            put_u128(&mut v, amount.0);
            put_u64(&mut v, complete_epoch);
            v
        });
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Complete a matured unbond: move the locked amount back to the
    /// validator's spendable balance. Requires the current epoch to
    /// have reached the maturity epoch recorded by `unbond`.
    ///
    /// Atomic and panic-free (audit fixes E-05/E-06): every
    /// check and the credited balance are computed before the
    /// validator record is touched, and a validator with no
    /// account entry yet (a miner whose rewards auto-bonded)
    /// gets its account created by the credit instead of
    /// panicking on a missing entry after its stake was
    /// already zeroed.
    pub fn complete_unbond(&mut self, address: &Address) -> Result<Receipt, StateError> {
        let rec = self
            .validators
            .get(address)
            .ok_or(StateError::UnknownValidator)?;
        if rec.unbonding_stake.0 == 0 {
            return Err(StateError::NoPendingUnbond);
        }
        // A pending unbond always carries its maturity epoch
        // (`unbond` sets both together); a record without one
        // is inconsistent state, reported as no pending unbond
        // rather than unwrapped.
        let complete_epoch = rec
            .unbonding_complete_epoch
            .ok_or(StateError::NoPendingUnbond)?;
        if self.current_epoch < complete_epoch {
            return Err(StateError::UnbondNotMature {
                complete_epoch,
                current_epoch: self.current_epoch,
            });
        }
        let amount = rec.unbonding_stake;
        let new_balance = self
            .balance(address)
            .checked_add(amount)
            .ok_or(StateError::AmountOverflow)?;
        // All checks passed; mutate.
        let rec = self.validators.get_mut(address).unwrap();
        rec.unbonding_stake = Amount::ZERO;
        rec.unbonding_complete_epoch = None;
        self.accounts.entry(*address).or_default().balance = new_balance;

        let record_hash = Hash::of(&{
            let mut v = b"sicash-unbond-complete-v1".to_vec();
            put_fixed(&mut v, &address.0);
            put_u128(&mut v, amount.0);
            put_u64(&mut v, self.current_epoch);
            v
        });
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Slash a validator's bonded stake: permanently remove
    /// `amount` from bonded stake. The slashed stake is destroyed —
    /// it is credited to no account and to no burn ledger; the
    /// slash receipt hash commits to it, and the state root commits
    /// to the reduced bonded stake. Total supply therefore falls by
    /// exactly the slashed amount, attributable to the receipt.
    /// The slashed amount is also added to the cumulative
    /// `slashed_total` (Phase 12, ADR-060), so the supply equation
    /// closes without replaying slash receipts.
    /// This is the state transition behind Phase 2 slashing
    /// (ADR-012); the consensus engine decides *when* a slash is
    /// warranted, this function only performs it.
    pub fn slash_validator(
        &mut self,
        address: &Address,
        amount: Amount,
    ) -> Result<Receipt, StateError> {
        if amount.0 == 0 {
            return Err(StateError::InvalidTransaction(ValidationError::ZeroAmount));
        }
        let rec = self
            .validators
            .get_mut(address)
            .ok_or(StateError::UnknownValidator)?;
        if rec.bonded_stake.0 < amount.0 {
            return Err(StateError::InsufficientBondedStake {
                bonded: rec.bonded_stake.0,
                needed: amount.0,
            });
        }
        // Compute the new cumulative total BEFORE mutating anything,
        // so an overflow error leaves the state unchanged.
        let new_slashed_total = self
            .slashed_total
            .checked_add(amount)
            .ok_or(StateError::AmountOverflow)?;
        rec.bonded_stake = rec.bonded_stake.checked_sub(amount).unwrap();
        let record_hash = Hash::of(&{
            let mut v = b"sicash-slash-v1".to_vec();
            put_fixed(&mut v, &address.0);
            put_u128(&mut v, amount.0);
            put_u128(&mut v, rec.bonded_stake.0);
            v
        });
        // `rec` is dead after the hash block (NLL): assigning the
        // cumulative total here keeps the receipt's state root
        // committing to it.
        self.slashed_total = new_slashed_total;
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Slash a validator's UNBONDING stake (Phase 4, Q-16a state
    /// primitive). The slashed stake is destroyed — credited to no
    /// account and to no burn ledger — exactly like a bonded slash.
    /// The slashed amount is also added to the cumulative
    /// `slashed_total` (Phase 12, ADR-060), shared with bonded
    /// slashes: one ledger for all destroyed stake.
    ///
    /// This is the state-side half of Q-16(a) only: evidence
    /// against a validator who has already fully unbonded is still
    /// not actionable at the consensus layer, because the engine's
    /// evidence validation admits only current-set members
    /// (ADR-015) and this function is not yet called from any
    /// consensus path. Wiring evidence admission for `Unbonding`
    /// validators is Phase 5 work; see OPEN_QUESTIONS.md Q-16.
    /// The primitive exists here, tested, so that wiring has a
    /// correct target to call.
    pub fn slash_unbonding(
        &mut self,
        address: &Address,
        amount: Amount,
    ) -> Result<Receipt, StateError> {
        if amount.0 == 0 {
            return Err(StateError::InvalidTransaction(ValidationError::ZeroAmount));
        }
        let rec = self
            .validators
            .get_mut(address)
            .ok_or(StateError::UnknownValidator)?;
        if rec.unbonding_stake.0 == 0 {
            return Err(StateError::NoPendingUnbond);
        }
        if rec.unbonding_stake.0 < amount.0 {
            return Err(StateError::InsufficientUnbondingStake {
                unbonding: rec.unbonding_stake.0,
                needed: amount.0,
            });
        }
        // Compute the new cumulative total BEFORE mutating anything,
        // so an overflow error leaves the state unchanged.
        let new_slashed_total = self
            .slashed_total
            .checked_add(amount)
            .ok_or(StateError::AmountOverflow)?;
        rec.unbonding_stake = rec.unbonding_stake.checked_sub(amount).unwrap();
        if rec.unbonding_stake.0 == 0 {
            rec.unbonding_complete_epoch = None;
        }
        let record_hash = Hash::of(&{
            let mut v = b"sicash-slash-unbonding-v1".to_vec();
            put_fixed(&mut v, &address.0);
            put_u128(&mut v, amount.0);
            put_u128(&mut v, rec.unbonding_stake.0);
            v
        });
        // `rec` is dead after the hash block (NLL): assigning the
        // cumulative total here keeps the receipt's state root
        // committing to it.
        self.slashed_total = new_slashed_total;
        Ok(Receipt {
            tx_hash: record_hash,
            state_root: self.state_root(),
        })
    }

    /// Pure predicate (Phase 13, contract §2): does the PoS
    /// transition fire AT `height`, from the PRE-block state?
    /// Fires iff not already transitioned and (`total_bonded
    /// >= S` OR `height >= H`), using this state's own
    /// threshold fields. This is the predicate the consensus
    /// consistency test pins core against (W2 owns that test).
    pub fn transition_fires_at(&self, height: u64) -> bool {
        self.transition_height.is_none()
            && (self.total_bonded_stake().0 >= self.transition_stake_threshold as u128
                || height >= self.transition_height_threshold)
    }

    /// Evaluate the transition trigger for `height` (Phase 13,
    /// contract §2): from the pre-block state, if
    /// [`Self::transition_fires_at`] holds, set
    /// `transition_height = Some(height)` — this height is then
    /// the FIRST PoS block. Returns `true` iff this height is
    /// PoS AFTER the evaluation: `true` when the trigger fired
    /// at this height, `true` when the state had already
    /// transitioned at or before this height, `false`
    /// otherwise. Called by BOTH `apply_block` and `build_block`
    /// (W3) — the single helper, no drift. Consequence, pinned
    /// by test: a block whose own reward or Bond tx pushes
    /// bonded over S does NOT itself trigger the transition —
    /// the evaluation runs on the pre-block state, so the NEXT
    /// height is the first PoS block.
    pub fn evaluate_transition_for_height(&mut self, height: u64) -> bool {
        if self.transition_fires_at(height) {
            self.transition_height = Some(height);
        }
        self.transition_height.map_or(false, |t| height >= t)
    }

    /// PoW block reward for `height` (Phase 13, ADR-089):
    /// 5 while this height is a PoW block, 0 once it is PoS.
    /// ORDER: call AFTER [`Self::evaluate_transition_for_height`]
    /// — the reward is decided by the (possibly just latched)
    /// `transition_height`: a height `>= transition_height` is
    /// PoS and pays 0; any earlier height pays 5.
    pub fn block_reward_for_height(&self, height: u64) -> u64 {
        match self.transition_height {
            Some(t) if height >= t => 0,
            _ => crate::payout::POW_BLOCK_REWARD,
        }
    }

    /// Count of PoW heights in `epoch` (Phase 13, ADR-089):
    /// heights `h` in the epoch with `h < transition_height`
    /// (all of them while untransitioned). Drives the
    /// per-epoch split in [`Self::settle_epoch_rewards`]: the
    /// point pool is the daily pool minus 5 per PoW block. The
    /// count is stable once the transition latches, so settling
    /// an old epoch later (at `e + 3`) sees the same split the
    /// epoch itself had.
    pub fn pow_blocks_in_epoch(&self, epoch: u64) -> u64 {
        let len = self.epoch_length_blocks.max(1);
        let start = epoch.saturating_mul(len);
        let end = start.saturating_add(len);
        let t = self.transition_height.unwrap_or(u64::MAX);
        end.min(t).saturating_sub(start)
    }

    /// Total bonded stake across all validators.
    pub fn total_bonded_stake(&self) -> Amount {
        Amount(
            self.validators
                .values()
                .fold(0u128, |acc, r| acc.saturating_add(r.bonded_stake.0)),
        )
    }

    /// Validators currently holding bonded stake, in address order.
    /// This is the Phase 2 validator set (unbonding and unbonded
    /// records hold no voting power).
    pub fn bonded_validators(&self) -> Vec<&ValidatorRecord> {
        self.validators
            .values()
            .filter(|r| r.bonded_stake.0 > 0)
            .collect()
    }

    /// Snapshot the current epoch's validator set.
    pub fn snapshot_epoch(&self, start_height: u64) -> EpochRecord {
        EpochRecord {
            epoch: self.current_epoch,
            start_height,
            total_bonded: self.total_bonded_stake(),
            validator_count: self.validators.len() as u32,
        }
    }

    /// Advance to the next epoch (exactly one step). Epochs do not
    /// advance implicitly with blocks; the caller (Phase 2
    /// consensus) advances them explicitly, so every epoch change
    /// is attributable to a call.
    ///
    /// Phase 5 (ADR-025): the epoch boundary is also the
    /// difficulty retarget. The difficulty target is adjusted from
    /// the observed hash-puzzle solution count of the epoch just
    /// ended (`solutions_in_epoch` vs
    /// `TARGET_SOLUTIONS_PER_EPOCH`), then the counter resets for
    /// the new epoch. The adjustment is deterministic given the
    /// state, so every node that applies the same transitions
    /// computes the same target.
    pub fn advance_epoch(
        &mut self,
        new_epoch: u64,
        start_height: u64,
    ) -> Result<EpochRecord, StateError> {
        let expected = self
            .current_epoch
            .checked_add(1)
            .ok_or(StateError::AmountOverflow)?;
        if new_epoch != expected {
            return Err(StateError::InvalidEpoch {
                expected,
                got: new_epoch,
            });
        }
        // The retargeted difficulty, computed before any
        // mutation (audit fix E-06).
        let new_target = adjust_target(
            &self.difficulty_target,
            self.solutions_in_epoch,
            TARGET_SOLUTIONS_PER_EPOCH,
        );
        // Phase 12 (ADR-066/076/082): settle the epoch whose
        // dispute window has closed — rewards of epoch e settle
        // at e+3. Computed here, at the advance to e+3, from the
        // (possibly dispute-adjusted) point buckets, so a revoked
        // point is never paid. The pool is the settled epoch's
        // pool (halving schedule); the distribution is floor
        // pro-rata plus the leftover, one unit at a time to the
        // lowest addresses (ADR-082, the simulator's rule).
        // Settlement is strictly sequential (this function only
        // advances one epoch at a time), so each epoch settles
        // exactly once. No pending ledger is kept.
        //
        // Phase D (W5, Q-16(b)): settle-then-prune — the settled
        // epoch's buckets are pruned in the same advance, right
        // after settlement. This is safe only because the
        // dispute window (2 epochs) has already closed at e+3:
        // no dispute can touch epoch e's buckets after this
        // point, and settlement has already read them. Pruning
        // is a consensus change: `epoch_points` is committed
        // by the state root, so every node prunes the same
        // buckets at the same advance and keeps the same root
        // (see `prune_epoch_points`).
        // Settlement runs BEFORE the epoch fields move (audit
        // fix E-06): `settle_epoch_rewards` is itself atomic
        // and reads only the settled epoch's buckets and the
        // transition latch — never `current_epoch` — so on a
        // settlement error the state is exactly as it was,
        // epoch included. Everything after the settlement is
        // infallible.
        if new_epoch >= crate::epoch::SETTLEMENT_DELAY_EPOCHS {
            let settle = new_epoch - crate::epoch::SETTLEMENT_DELAY_EPOCHS;
            self.settle_epoch_rewards(settle)?;
        }
        self.difficulty_target = new_target;
        self.solutions_in_epoch = 0;
        self.current_epoch = new_epoch;
        if new_epoch >= crate::epoch::SETTLEMENT_DELAY_EPOCHS {
            let settle = new_epoch - crate::epoch::SETTLEMENT_DELAY_EPOCHS;
            self.prune_epoch_points(settle);
        }
        Ok(self.snapshot_epoch(start_height))
    }

    /// Advance the epoch to the epoch of `height` (Phase 12,
    /// ADR-067/068/088): the epoch of a block is a function of
    /// its height (`height / epoch_length_blocks`), so applying
    /// or building a block at height `height` first brings the
    /// state to that block's epoch. This is the single choke
    /// point that keeps the proposer and every validator on
    /// the same state root: `apply_block` calls it on its
    /// scratch before applying the block's transactions, and
    /// every block builder calls it on its scratch before
    /// computing the header's state root. A state already at
    /// or past the target epoch is untouched (a no-op, never
    /// an error — blocks are applied in increasing height
    /// order, so the target epoch never goes backwards).
    /// The only failure is a settlement amount overflow
    /// (ADR-088: unreachable for real states — balances are
    /// bounded by genesis funds + issuance, far below
    /// u128::MAX — but the state machine must not silently
    /// ignore it, so it is returned, not swallowed).
    pub fn advance_to_height(&mut self, height: u64) -> Result<(), StateError> {
        let target = crate::epoch::epoch_of_blocks(height, self.epoch_length_blocks);
        while self.current_epoch < target {
            self.advance_epoch(self.current_epoch + 1, height)?;
        }
        Ok(())
    }

    /// Settle one epoch's point rewards to spendable balances
    /// (Phase 12, ADR-066/076/082). Called by `advance_epoch`
    /// when the chain reaches `epoch + 3`. The pool is the
    /// settled epoch's pool under the halving schedule; the
    /// distribution is floor pro-rata plus the leftover to the
    /// lowest addresses. An epoch with no points, or a zero pool,
    /// settles nothing. Called once per epoch by construction
    /// (see `advance_epoch`).
    pub fn settle_epoch_rewards(&mut self, epoch: u64) -> Result<(), StateError> {
        // The pool comes from THIS state's genesis parameters
        // (ADR-070/071): the decided 14,384 / 730 by default, a
        // test genesis's shorter interval when one was set.
        // Phase 13 (ADR-089): the POINT pool is the daily pool
        // MINUS the PoW block rewards already paid out of it in
        // this epoch — 5 per PoW block — saturating at 0. A full
        // PoW epoch (1,440 blocks) pays 7,200 to miners (bonded)
        // and 14,384 − 7,200 = 7,184 to points; a mixed epoch
        // splits pro-rata by PoW block count; a post-transition
        // epoch pays the full pool to points. The distribution
        // itself is unchanged (ADR-082).
        let daily_pool = crate::payout::daily_pool_for_epoch_with_params(
            epoch,
            self.initial_pool_per_epoch,
            self.halving_interval_epochs,
        );
        let pool = daily_pool.saturating_sub(
            crate::payout::POW_BLOCK_REWARD.saturating_mul(self.pow_blocks_in_epoch(epoch)),
        );
        if pool == 0 {
            return Ok(());
        }
        let entries: Vec<(Address, u64)> = self
            .epoch_points
            .iter()
            .filter(|((e, _), _)| *e == epoch)
            .map(|((_, a), p)| (*a, *p))
            .collect();
        if entries.is_empty() {
            return Ok(());
        }
        let payouts = crate::payout::distribute_epoch_rewards(pool, &entries);
        // Phase D (W6): settlement CREATES supply — the pool is
        // not pre-funded anywhere — so every unit actually
        // credited here is issuance, recorded in the cumulative
        // ledger (`issued_total`). The distribution pays exactly
        // `pool` when entries are non-empty (ADR-082), but the
        // ledger counts the sum actually credited, never the
        // scheduled pool: an epoch with no points issues
        // nothing (the early return above).
        //
        // Every credited balance and the new issuance total are
        // computed BEFORE any account is touched (audit fix
        // E-06): payouts are per-address unique (the buckets
        // are a BTreeMap), so precomputing against the current
        // balances is exact, and an overflow anywhere leaves
        // every balance unchanged.
        let mut credits: Vec<(Address, Amount)> = Vec::new();
        let mut issued: u128 = 0;
        for (addr, amount) in payouts {
            if amount == 0 {
                continue;
            }
            let new_balance = self
                .balance(&addr)
                .checked_add(Amount(amount as u128))
                .ok_or(StateError::AmountOverflow)?;
            issued = issued
                .checked_add(amount as u128)
                .ok_or(StateError::AmountOverflow)?;
            credits.push((addr, new_balance));
        }
        let new_issued_total = if issued > 0 {
            self.issued_total
                .checked_add(Amount(issued))
                .ok_or(StateError::AmountOverflow)?
        } else {
            self.issued_total
        };
        // All checks passed; mutate.
        for (addr, new_balance) in credits {
            self.accounts.entry(addr).or_insert_with(Account::default).balance = new_balance;
        }
        self.issued_total = new_issued_total;
        Ok(())
    }

    /// Prune point buckets for epochs up to and including
    /// `epoch` (Phase D, W5, Q-16(b) — settle-then-prune).
    ///
    /// Call ONLY right after `settle_epoch_rewards(epoch)` in
    /// `advance_epoch`. The buckets of a settled epoch are dead
    /// data: the dispute window for its claims closed at
    /// `epoch + 2`, settlement at `epoch + 3` already paid the
    /// points out, and no later transition reads them — a
    /// dispute for a claim verified in `epoch` is rejected once
    /// `current_epoch > epoch + 2`, and `settle_epoch_rewards`
    /// reads only the epoch it settles. Pruning here, in the
    /// same deterministic advance every node applies, keeps the
    /// state root identical across nodes while bounding storage
    /// to the buckets of the current epoch and the two preceding
    /// unsettled ones (at most 3 epochs of buckets, however long
    /// the chain runs).
    ///
    /// Consequences, by design (see the ADR): per-epoch point
    /// totals for pruned epochs are no longer queryable from
    /// state — only the paid-out balances remain. That is why
    /// there is no `settled_points_in_epoch` query anymore: with
    /// pruning it could only ever report 0. `points_in_epoch`
    /// and `epoch_points_total` report 0 for pruned epochs.
    pub fn prune_epoch_points(&mut self, epoch: u64) {
        self.epoch_points.retain(|(e, _), _| *e > epoch);
    }

    /// Points earned by one address in one epoch (Phase 5,
    /// ADR-030). Zero when the address earned nothing that epoch.
    pub fn points_in_epoch(&self, epoch: u64, addr: &Address) -> u64 {
        self.epoch_points.get(&(epoch, *addr)).copied().unwrap_or(0)
    }

    /// Total points earned by all addresses in one epoch — the
    /// denominator of the Phase 5 reward formula.
    pub fn epoch_points_total(&self, epoch: u64) -> u64 {
        self.epoch_points
            .iter()
            .filter(|((e, _), _)| *e == epoch)
            .map(|(_, p)| *p)
            .sum()
    }

    /// Verifications performed by each address in one epoch
    /// (Phase 5, ADR-029): derived from the claim records
    /// (`verified_by` + `verified_epoch`), which the state root
    /// already commits to — no second ledger is kept for this.
    /// This is the input to the (simulation-only) verifier
    /// incentive rule: a verifier's share of an epoch pool is
    /// pro-rata by verifications performed in that epoch.
    pub fn verifier_counts_in_epoch(&self, epoch: u64) -> BTreeMap<Address, u64> {
        let mut counts: BTreeMap<Address, u64> = BTreeMap::new();
        for claim in self.claims.values() {
            if claim.status == ClaimStatus::Verified && claim.verified_epoch == Some(epoch) {
                if let Some(verifier) = claim.verified_by {
                    *counts.entry(verifier).or_insert(0) += 1;
                }
            }
        }
        counts
    }

    /// Validate a block and apply it, atomically.
    ///
    /// Checks, in order:
    /// 1. Header chain id matches the context, and the context
    ///    chain id matches this state's chain (audit fix E-10).
    /// 2. Header protocol version equals `PROTOCOL_VERSION`
    ///    and the transaction count is within `MAX_BLOCK_TXS`
    ///    (audit fix E-07).
    /// 3. Header height follows the previous block (or is the
    ///    genesis height 0 with a zero prev-hash).
    /// 4. Header prev-hash matches the previous block hash.
    /// 5. Header transaction root matches the recomputed Merkle root.
    /// 6. Every transaction verifies (signature, nonce, balance) and
    ///    applies on a scratch copy of the state.
    /// 7. The scratch state root matches the header's state root.
    ///
    /// Only then is the scratch state committed. On ANY failure the
    /// state is left exactly as it was — an invalid block never
    /// partially applies, even if its first transactions were valid.
    pub fn apply_block(
        &mut self,
        block: &Block,
        ctx: &BlockContext,
    ) -> Result<BlockReceipt, BlockError> {
        if block.header.chain_id != ctx.chain_id {
            return Err(BlockError::WrongChainId {
                expected: ctx.chain_id,
                got: block.header.chain_id,
            });
        }
        // The block must belong to THIS state's chain (audit
        // fix E-10): the context names the chain the caller
        // believes it is extending; a state for another chain
        // never applies it.
        if ctx.chain_id != self.chain_id {
            return Err(BlockError::WrongChainId {
                expected: self.chain_id,
                got: ctx.chain_id,
            });
        }
        // Protocol version, exact equality (audit fix E-07):
        // checked next to the chain-id check, the same rule
        // consensus applies at proposal validation — enforced
        // here too so no adoption/sync path can apply a
        // foreign-version block by calling the state machine
        // directly.
        if block.header.protocol_version != PROTOCOL_VERSION {
            return Err(BlockError::WrongProtocolVersion {
                expected: PROTOCOL_VERSION,
                got: block.header.protocol_version,
            });
        }
        // Transaction-count cap (audit fix E-07): rejected
        // before any transaction is applied (or even hashed
        // into a root), so an oversized block cannot amplify
        // validation work. `Block::decode` enforces the same
        // cap on the wire; this covers programmatically built
        // blocks.
        if block.transactions.len() > MAX_BLOCK_TXS {
            return Err(BlockError::TooManyTransactions {
                count: block.transactions.len(),
                max: MAX_BLOCK_TXS,
            });
        }
        match ctx.prev_height {
            Some(prev_height) => {
                if block.header.height != prev_height + 1 {
                    return Err(BlockError::WrongHeight {
                        expected: prev_height + 1,
                        got: block.header.height,
                    });
                }
                if block.header.prev_hash != ctx.prev_hash {
                    return Err(BlockError::WrongPrevHash {
                        expected: ctx.prev_hash,
                        got: block.header.prev_hash,
                    });
                }
            }
            None => {
                if block.header.height != 0 {
                    return Err(BlockError::WrongHeight {
                        expected: 0,
                        got: block.header.height,
                    });
                }
                if block.header.prev_hash != Hash::zero() {
                    return Err(BlockError::WrongPrevHash {
                        expected: Hash::zero(),
                        got: block.header.prev_hash,
                    });
                }
            }
        }
        let computed_tx_root = Block::compute_tx_root(&block.transactions);
        if computed_tx_root != block.header.tx_root {
            return Err(BlockError::WrongTxRoot {
                expected: block.header.tx_root,
                got: computed_tx_root,
            });
        }

        // Validate and apply on a scratch copy; the real state is
        // untouched until every check passes.
        let mut scratch = self.clone();
        // Phase 13 (ADR-063/089): evaluate the PoS transition
        // from the PRE-block state FIRST, before the epoch
        // advance and the transactions — a block whose own
        // reward or Bond tx pushes bonded over S does NOT
        // itself trigger the transition; the next height does.
        // The proposer does the same evaluation in
        // `build_block` (same helper, no drift).
        let is_pos = scratch.evaluate_transition_for_height(block.header.height);
        // Phase 12 (ADR-088): bring the scratch to the block's
        // epoch BEFORE applying its transactions, so the
        // transactions are evaluated at the block's own epoch
        // (point buckets, burn suspension, settlement) and the
        // computed root matches the proposer's — the proposer
        // does the same advance in `build_block`. Without this,
        // the proposer and the validators diverge at the first
        // epoch boundary (found by the Phase 12 testnet at
        // height 20). The advance is on the scratch, so a
        // rejected block leaves the real state untouched.
        scratch
            .advance_to_height(block.header.height)
            .map_err(BlockError::EpochAdvance)?;
        for (index, stx) in block.transactions.iter().enumerate() {
            scratch
                .apply_signed_transaction(stx, ctx.chain_id)
                .map_err(|error| BlockError::InvalidTransaction { index, error })?;
        }
        // Phase 13 (ADR-089): credit the PoW block reward to
        // the proposer's BONDED stake — 5 in PoW mode, 0 in PoS
        // mode. The 0 is called explicitly (not skipped) so the
        // mode is visible in the code; it is a no-op in
        // `credit_block_reward`. This MUST be inside
        // `apply_block` (not in the node) so proposer and
        // validators compute the same root — same lesson as
        // ADR-088. The header's `proposer_pubkey` creates the
        // validator record on first credit.
        let reward = scratch.block_reward_for_height(block.header.height);
        debug_assert_eq!(
            reward,
            if is_pos {
                0
            } else {
                crate::payout::POW_BLOCK_REWARD
            }
        );
        scratch
            .credit_block_reward(
                &block.header.proposer,
                &block.header.proposer_pubkey,
                Amount(reward as u128),
            )
            .map_err(BlockError::BlockReward)?;
        let new_root = scratch.state_root();
        if new_root != block.header.state_root {
            return Err(BlockError::WrongStateRoot {
                expected: block.header.state_root,
                got: new_root,
            });
        }

        *self = scratch;
        Ok(BlockReceipt {
            block_hash: block.hash(),
            state_root: new_root,
            tx_count: block.transactions.len(),
        })
    }
}

/// Genesis: the initial state of a chain.
///
/// Phase 0 defines the shape only. `Genesis::empty` creates a chain
/// with no accounts and no allocation. There is NO founder allocation
/// anywhere in this code: any funded genesis used in tests is built
/// explicitly by the test, and no genesis values are hardcoded into
/// the protocol. Real genesis rules are blocker B1 (see
/// OPEN_QUESTIONS.md).
#[derive(Clone, Debug)]
pub struct Genesis {
    pub chain_id: u64,
    pub initial_balances: BTreeMap<Address, Amount>,
    /// Halving interval in epochs (Phase 12, ADR-070). A genesis
    /// parameter: the decided 730 by default; a test genesis may
    /// set a shorter interval so the halving is reachable in a
    /// local testnet.
    pub halving_interval_epochs: u64,
    /// Initial reward pool per epoch (Phase 12, ADR-071). A
    /// genesis parameter: the decided 14,384 by default.
    pub initial_pool_per_epoch: u64,
    /// Blocks per epoch (Phase 12, ADR-067/068). A genesis
    /// parameter: the decided 1,440 by default; a test genesis
    /// may set a shorter length so epochs turn over in a local
    /// testnet.
    pub epoch_length_blocks: u64,
    /// Bonded-stake threshold S of the hybrid transition
    /// trigger (Phase 13, ADR-063/080). A genesis parameter:
    /// the decided 100,000 by default.
    pub transition_stake_threshold: u64,
    /// Height threshold H of the hybrid transition trigger
    /// (Phase 13, ADR-063/080). A genesis parameter: the
    /// decided 43,200 by default. (In `GenesisParams` this is
    /// named `transition_height` — here it is the THRESHOLD,
    /// not the fired height.)
    pub transition_height_threshold: u64,
}

impl Default for Genesis {
    /// The default genesis has no accounts and no allocation, but
    /// carries the decided emission parameters — never 0 (a 0
    /// interval would make every pool 0). `Genesis::empty` is the
    /// normal constructor; it sets the same values.
    fn default() -> Self {
        Self {
            chain_id: 0,
            initial_balances: BTreeMap::new(),
            halving_interval_epochs: crate::epoch::HALVING_INTERVAL_EPOCHS,
            initial_pool_per_epoch: crate::epoch::INITIAL_POOL_PER_DAY,
            epoch_length_blocks: crate::epoch::EPOCH_LENGTH_BLOCKS,
            transition_stake_threshold: crate::payout::TRANSITION_STAKE_THRESHOLD as u64,
            transition_height_threshold: crate::payout::TRANSITION_HEIGHT,
        }
    }
}

impl Genesis {
    /// Empty genesis: no accounts, no allocation.
    pub fn empty(chain_id: u64) -> Self {
        Self {
            chain_id,
            initial_balances: BTreeMap::new(),
            // Decided emission parameters (ADR-070/071). A
            // test genesis overrides them explicitly.
            halving_interval_epochs: crate::epoch::HALVING_INTERVAL_EPOCHS,
            initial_pool_per_epoch: crate::epoch::INITIAL_POOL_PER_DAY,
            // Decided epoch length (ADR-067/068).
            epoch_length_blocks: crate::epoch::EPOCH_LENGTH_BLOCKS,
            // Decided transition thresholds (ADR-063/080).
            transition_stake_threshold: crate::payout::TRANSITION_STAKE_THRESHOLD as u64,
            transition_height_threshold: crate::payout::TRANSITION_HEIGHT,
        }
    }

    /// Build the initial state. Accounts start with nonce 0.
    pub fn into_state(self) -> State {
        let mut state = State::default();
        // The state's chain id comes from this genesis (audit
        // fix E-10): bridge transitions and signed-transaction
        // verification decide by it.
        state.chain_id = self.chain_id;
        // The state's emission parameters come from this genesis,
        // so a test genesis with a short halving interval settles
        // its own pool (Phase 12).
        state.halving_interval_epochs = self.halving_interval_epochs;
        state.initial_pool_per_epoch = self.initial_pool_per_epoch;
        // The state's epoch length comes from this genesis too,
        // so a test genesis with short epochs advances on the
        // same schedule everywhere (proposer and validators).
        state.epoch_length_blocks = self.epoch_length_blocks;
        // Phase 13: the transition thresholds come from this
        // genesis too (ADR-063/080), so a test genesis with a
        // low S/H transitions on its own schedule everywhere.
        state.transition_stake_threshold = self.transition_stake_threshold;
        state.transition_height_threshold = self.transition_height_threshold;
        for (addr, balance) in self.initial_balances {
            state.accounts.insert(addr, Account { balance, nonce: 0 });
        }
        state
    }
}

/// Hex-encode a hash (convenience re-export for tests and the CLI).
pub fn hash_hex(h: &Hash) -> String {
    to_hex(&h.0)
}

/// SHA-256 over multiple parts (convenience re-export).
pub fn hash_multi(parts: &[&[u8]]) -> [u8; 32] {
    sha256_multi(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::difficulty::{difficulty_bits, target_for_bits};
    use crate::types::{Amount, SignedTransaction, Transaction, DEV_CHAIN_ID};
    use crate::vcr::{TaskParams, TaskSpec};
    use ed25519_dalek::SigningKey;

    fn addr(b: u8) -> Address {
        Address([b; 32])
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn funded_state() -> State {
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(addr(0x01), Amount(1_000));
        g.initial_balances.insert(addr(0x02), Amount(500));
        g.into_state()
    }

    fn tx(sender: u8, recipient: u8, amount: u128, nonce: u64) -> Transaction {
        Transaction {
            sender: addr(sender),
            nonce,
            memo: Vec::new(),
            body: TxBody::Transfer {
                recipient: addr(recipient),
                amount: Amount(amount),
            },
        }
    }

    fn signed_tx(
        seed: u8,
        sender: Address,
        recipient: u8,
        amount: u128,
        nonce: u64,
    ) -> SignedTransaction {
        let k = key(seed);
        let tx = Transaction {
            sender,
            nonce,
            memo: Vec::new(),
            body: TxBody::Transfer {
                recipient: addr(recipient),
                amount: Amount(amount),
            },
        };
        SignedTransaction::sign(DEV_CHAIN_ID, tx, &k)
    }

    /// Build a block that WILL validate against `state`: the header
    /// carries the state root after applying `txs` to a scratch copy.
    fn build_block(
        state: &State,
        txs: Vec<SignedTransaction>,
        height: u64,
        prev_hash: Hash,
        chain_id: u64,
    ) -> Block {
        let mut scratch = state.clone();
        // Phase 13: mirror `State::apply_block` EXACTLY, in the
        // same order — evaluate the transition from the
        // pre-block state, advance to the block's epoch, apply
        // the transactions, then credit the block reward. Any
        // drift here is a WrongStateRoot in `apply_block`.
        scratch.evaluate_transition_for_height(height);
        // Phase 12 (ADR-088): the block's epoch, as
        // `State::apply_block` computes it.
        scratch
            .advance_to_height(height)
            .expect("test block epoch advance must succeed");
        for stx in &txs {
            scratch
                .apply_signed_transaction(stx, chain_id)
                .expect("test block transactions must apply");
        }
        // The proposer is the first tx's sender (its pubkey
        // rides in the signed tx); an empty block is proposed
        // by the test key 0x09. The pubkey must derive to the
        // proposer, or `apply_block`'s reward credit rejects
        // the block.
        let (proposer, proposer_pubkey) = match txs.first() {
            Some(stx) => (stx.tx.sender, stx.public_key),
            None => {
                let k = key(0x09);
                (
                    Address::from_pubkey(&k.verifying_key().to_bytes()),
                    k.verifying_key().to_bytes(),
                )
            }
        };
        let reward = scratch.block_reward_for_height(height);
        scratch
            .credit_block_reward(&proposer, &proposer_pubkey, Amount(reward as u128))
            .expect("test block reward credit must succeed");
        Block {
            header: crate::types::BlockHeader {
                protocol_version: crate::PROTOCOL_VERSION,
                chain_id,
                height,
                prev_hash,
                tx_root: Block::compute_tx_root(&txs),
                state_root: scratch.state_root(),
                timestamp: 1_800_000_000 + height,
                proposer,
                proposer_pubkey,
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: txs,
        }
    }

    #[test]
    fn empty_genesis_has_no_accounts() {
        let s = Genesis::empty(DEV_CHAIN_ID).into_state();
        assert!(s.accounts.is_empty());
        assert_eq!(s.total_burned(), Amount::ZERO);
        assert_eq!(s.current_epoch, 0);
    }

    #[test]
    fn transfer_moves_value_and_increments_nonce() {
        let mut s = funded_state();
        let before = s.state_root();
        let r = s.apply_transaction(&tx(0x01, 0x02, 400, 0)).unwrap();
        assert_eq!(s.balance(&addr(0x01)), Amount(600));
        assert_eq!(s.balance(&addr(0x02)), Amount(900));
        assert_eq!(s.nonce(&addr(0x01)), 1);
        assert_eq!(r.state_root, s.state_root());
        assert_ne!(r.state_root, before);
    }

    #[test]
    fn transfer_creates_recipient_account() {
        let mut s = funded_state();
        s.apply_transaction(&tx(0x01, 0x09, 100, 0)).unwrap();
        assert_eq!(s.balance(&addr(0x09)), Amount(100));
        assert_eq!(s.nonce(&addr(0x09)), 0);
    }

    #[test]
    fn transfer_rejects_unknown_sender() {
        let mut s = funded_state();
        assert_eq!(
            s.apply_transaction(&tx(0x09, 0x02, 10, 0)),
            Err(StateError::UnknownSender)
        );
    }

    #[test]
    fn transfer_rejects_wrong_nonce() {
        let mut s = funded_state();
        assert_eq!(
            s.apply_transaction(&tx(0x01, 0x02, 10, 1)),
            Err(StateError::NonceMismatch {
                expected: 0,
                got: 1
            })
        );
    }

    #[test]
    fn transfer_rejects_insufficient_balance() {
        let mut s = funded_state();
        assert_eq!(
            s.apply_transaction(&tx(0x01, 0x02, 1_001, 0)),
            Err(StateError::InsufficientBalance {
                balance: 1_000,
                needed: 1_001
            })
        );
    }

    #[test]
    fn failed_transfer_leaves_state_unchanged() {
        let mut s = funded_state();
        let before = s.encode();
        let _ = s.apply_transaction(&tx(0x01, 0x02, 1_001, 0));
        let _ = s.apply_transaction(&tx(0x01, 0x02, 10, 5));
        assert_eq!(s.encode(), before);
    }

    #[test]
    fn replayed_nonce_is_rejected() {
        let mut s = funded_state();
        s.apply_transaction(&tx(0x01, 0x02, 10, 0)).unwrap();
        assert_eq!(
            s.apply_transaction(&tx(0x01, 0x02, 10, 0)),
            Err(StateError::NonceMismatch {
                expected: 1,
                got: 0
            })
        );
    }

    #[test]
    fn signed_transfer_applies_and_rejects_bad_signature() {
        // Fund the address derived from the test key.
        let k = key(0x11);
        let sender = Address::from_pubkey(&k.verifying_key().to_bytes());
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(1_000));
        let mut s = g.into_state();

        let stx = signed_tx(0x11, sender, 0x02, 400, 0);
        let r = s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        assert_eq!(s.balance(&sender), Amount(600));
        assert_eq!(s.balance(&addr(0x02)), Amount(400));
        assert_eq!(r.state_root, s.state_root());

        // Tamper after signing: the signature no longer verifies.
        let mut bad = signed_tx(0x11, sender, 0x02, 10, 1);
        if let TxBody::Transfer { amount, .. } = &mut bad.tx.body {
            *amount = Amount(999);
        }
        let before = s.encode();
        assert_eq!(
            s.apply_signed_transaction(&bad, DEV_CHAIN_ID),
            Err(StateError::InvalidSignature(SignatureError::BadSignature))
        );
        assert_eq!(s.encode(), before);

        // A signature made for another chain does not verify here.
        let other_chain = signed_tx(0x11, sender, 0x02, 10, 1);
        let mut cross = other_chain.clone();
        // Re-sign for a different chain id.
        cross = SignedTransaction::sign(DEV_CHAIN_ID + 1, cross.tx, &k);
        assert!(matches!(
            s.apply_signed_transaction(&cross, DEV_CHAIN_ID),
            Err(StateError::InvalidSignature(_))
        ));
        assert_eq!(s.encode(), before);
    }

    #[test]
    fn burn_reduces_balance_and_raises_mining_ledger() {
        let mut s = funded_state();
        let r = s
            .apply_burn(&addr(0x01), Amount(250), BurnCategory::Mining)
            .unwrap();
        assert_eq!(s.balance(&addr(0x01)), Amount(750));
        assert_eq!(s.burns.mining, Amount(250));
        assert_eq!(s.burns.fee, Amount::ZERO);
        assert_eq!(s.burns.bridge, Amount::ZERO);
        assert_eq!(s.total_burned(), Amount(250));
        assert_eq!(r.state_root, s.state_root());
    }

    #[test]
    fn burn_ledgers_are_separate() {
        let mut s = funded_state();
        s.apply_burn(&addr(0x01), Amount(100), BurnCategory::Mining)
            .unwrap();
        s.apply_burn(&addr(0x01), Amount(50), BurnCategory::Fee)
            .unwrap();
        s.apply_burn(&addr(0x02), Amount(30), BurnCategory::Bridge)
            .unwrap();
        assert_eq!(s.burns.mining, Amount(100));
        assert_eq!(s.burns.fee, Amount(50));
        assert_eq!(s.burns.bridge, Amount(30));
        assert_eq!(s.total_burned(), Amount(180));
        // Bridge burn never counts as mining burn.
        assert_ne!(s.burns.mining, Amount(130));
    }

    #[test]
    fn burn_rejects_more_than_balance_and_zero() {
        let mut s = funded_state();
        assert_eq!(
            s.apply_burn(&addr(0x01), Amount(1_001), BurnCategory::Mining),
            Err(StateError::InsufficientBalance {
                balance: 1_000,
                needed: 1_001
            })
        );
        assert_eq!(
            s.apply_burn(&addr(0x01), Amount::ZERO, BurnCategory::Fee),
            Err(StateError::InvalidTransaction(ValidationError::ZeroAmount))
        );
    }

    #[test]
    fn burn_receipt_hash_differs_across_categories() {
        let mut a = funded_state();
        let ra = a
            .apply_burn(&addr(0x01), Amount(100), BurnCategory::Mining)
            .unwrap();
        let rb = a
            .apply_burn(&addr(0x01), Amount(100), BurnCategory::Fee)
            .unwrap();
        assert_ne!(ra.tx_hash, rb.tx_hash);
    }

    #[test]
    fn state_root_is_insertion_order_independent() {
        let mut g1 = Genesis::empty(DEV_CHAIN_ID);
        g1.initial_balances.insert(addr(0x01), Amount(1_000));
        g1.initial_balances.insert(addr(0x02), Amount(500));
        let mut g2 = Genesis::empty(DEV_CHAIN_ID);
        g2.initial_balances.insert(addr(0x02), Amount(500));
        g2.initial_balances.insert(addr(0x01), Amount(1_000));
        assert_eq!(g1.into_state().state_root(), g2.into_state().state_root());
    }

    #[test]
    fn state_root_is_deterministic_across_identical_transitions() {
        let mut a = funded_state();
        let mut b = funded_state();
        let t = tx(0x01, 0x02, 123, 0);
        let ra = a.apply_transaction(&t).unwrap();
        let rb = b.apply_transaction(&t).unwrap();
        assert_eq!(ra, rb);
        assert_eq!(a.encode(), b.encode());
    }

    // ---- Staking ----

    fn bonded_state() -> (State, Address, [u8; 32]) {
        let k = key(0x11);
        let pubkey = k.verifying_key().to_bytes();
        let sender = Address::from_pubkey(&pubkey);
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(1_000));
        let mut s = g.into_state();
        s.bond(&sender, &pubkey, Amount(600)).unwrap();
        (s, sender, pubkey)
    }

    #[test]
    fn bond_moves_balance_to_stake() {
        let (mut s, sender, pubkey) = bonded_state();
        assert_eq!(s.balance(&sender), Amount(400));
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.bonded_stake, Amount(600));
        assert_eq!(rec.pubkey, pubkey);
        assert_eq!(rec.bonded_epoch, 0);
        assert_eq!(rec.status(), crate::stake::ValidatorStatus::Bonded);
        assert_eq!(s.total_bonded_stake(), Amount(600));
        assert_eq!(s.bonded_validators().len(), 1);

        // Top-up bond.
        s.bond(&sender, &pubkey, Amount(100)).unwrap();
        assert_eq!(s.balance(&sender), Amount(300));
        assert_eq!(s.validators.get(&sender).unwrap().bonded_stake, Amount(700));
    }

    #[test]
    fn bond_rejects_wrong_pubkey_and_insufficient_balance() {
        let k = key(0x11);
        let pubkey = k.verifying_key().to_bytes();
        let sender = Address::from_pubkey(&pubkey);
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(100));
        let mut s = g.into_state();
        // A key that does not derive to the claimed address.
        let other = key(0x22).verifying_key().to_bytes();
        assert_eq!(
            s.bond(&sender, &other, Amount(10)),
            Err(StateError::PubkeyAddressMismatch)
        );
        // More than the balance.
        assert_eq!(
            s.bond(&sender, &pubkey, Amount(101)),
            Err(StateError::InsufficientBalance {
                balance: 100,
                needed: 101
            })
        );
        // Unknown account.
        assert_eq!(
            s.bond(&addr(0x09), &other, Amount(10)),
            Err(StateError::PubkeyAddressMismatch)
        );
    }

    #[test]
    fn bond_transaction_applies_through_apply_transaction() {
        // Phase 10 (ADR-051): the Bond transaction body. The
        // bond moves balance to stake, creates the validator
        // record, consumes the nonce exactly once, and the
        // receipt carries the transaction hash.
        let k = key(0x11);
        let pubkey = k.verifying_key().to_bytes();
        let sender = Address::from_pubkey(&pubkey);
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(1_000));
        let mut s = g.into_state();
        let bond_tx = Transaction {
            sender,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bond {
                pubkey,
                amount: Amount(600),
            },
        };
        // Encode/decode roundtrip (tag 0x03).
        let encoded = bond_tx.encode();
        assert_eq!(Transaction::decode(&encoded).unwrap(), bond_tx);
        let r = s.apply_transaction(&bond_tx).unwrap();
        assert_eq!(r.tx_hash, bond_tx.hash());
        assert_eq!(s.balance(&sender), Amount(400));
        assert_eq!(s.nonce(&sender), 1);
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.bonded_stake, Amount(600));
        assert_eq!(rec.status(), crate::stake::ValidatorStatus::Bonded);
        // The same transaction again is a nonce mismatch now.
        assert_eq!(
            s.apply_transaction(&bond_tx),
            Err(StateError::NonceMismatch {
                expected: 1,
                got: 0
            })
        );
        // A top-up bond with the next nonce works.
        let topup = Transaction {
            sender,
            nonce: 1,
            memo: Vec::new(),
            body: TxBody::Bond {
                pubkey,
                amount: Amount(100),
            },
        };
        s.apply_transaction(&topup).unwrap();
        assert_eq!(s.validators.get(&sender).unwrap().bonded_stake, Amount(700));
        assert_eq!(s.nonce(&sender), 2);
    }

    #[test]
    fn bond_transaction_rejects_bad_bonds() {
        let k = key(0x11);
        let pubkey = k.verifying_key().to_bytes();
        let sender = Address::from_pubkey(&pubkey);
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(100));
        let mut s = g.into_state();
        // Zero amount: invalid at validation.
        let zero = Transaction {
            sender,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bond {
                pubkey,
                amount: Amount(0),
            },
        };
        assert_eq!(zero.validate(), Err(ValidationError::ZeroAmount));
        assert_eq!(
            s.apply_transaction(&zero),
            Err(StateError::InvalidTransaction(ValidationError::ZeroAmount))
        );
        // A key that does not derive to the sender.
        let other = key(0x22).verifying_key().to_bytes();
        let wrong_key = Transaction {
            sender,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bond {
                pubkey: other,
                amount: Amount(10),
            },
        };
        assert_eq!(
            wrong_key.validate(),
            Err(ValidationError::PubkeyAddressMismatch)
        );
        assert_eq!(
            s.apply_transaction(&wrong_key),
            Err(StateError::InvalidTransaction(
                ValidationError::PubkeyAddressMismatch
            ))
        );
        // More than the balance.
        let too_big = Transaction {
            sender,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bond {
                pubkey,
                amount: Amount(101),
            },
        };
        assert_eq!(
            s.apply_transaction(&too_big),
            Err(StateError::InsufficientBalance {
                balance: 100,
                needed: 101
            })
        );
        // None of the failures moved anything.
        assert_eq!(s.balance(&sender), Amount(100));
        assert_eq!(s.nonce(&sender), 0);
        assert!(s.validators.get(&sender).is_none());
    }

    #[test]
    fn unbond_locks_and_completes_after_delay() {
        let (mut s, sender, _pubkey) = bonded_state();
        let r = s.unbond(&sender, Amount(200)).unwrap();
        assert_eq!(r.state_root, s.state_root());
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.bonded_stake, Amount(400));
        assert_eq!(rec.unbonding_stake, Amount(200));
        assert_eq!(rec.unbonding_complete_epoch, Some(UNBONDING_DELAY_EPOCHS));
        // Still Bonded (holds bonded stake) and still counts power.
        assert_eq!(rec.status(), crate::stake::ValidatorStatus::Bonded);
        assert_eq!(s.total_bonded_stake(), Amount(400));
        // Unbonding stake is NOT voting power.
        assert_eq!(s.bonded_validators().len(), 1);

        // Completing early is rejected.
        assert_eq!(
            s.complete_unbond(&sender),
            Err(StateError::UnbondNotMature {
                complete_epoch: UNBONDING_DELAY_EPOCHS,
                current_epoch: 0
            })
        );
        // A second unbond while one is pending is rejected.
        assert_eq!(
            s.unbond(&sender, Amount(10)),
            Err(StateError::UnbondAlreadyPending)
        );

        // Advance two epochs; the unbond matures.
        s.advance_epoch(1, 100).unwrap();
        assert_eq!(
            s.complete_unbond(&sender),
            Err(StateError::UnbondNotMature {
                complete_epoch: UNBONDING_DELAY_EPOCHS,
                current_epoch: 1
            })
        );
        s.advance_epoch(2, 200).unwrap();
        s.complete_unbond(&sender).unwrap();
        assert_eq!(s.balance(&sender), Amount(600));
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.unbonding_stake, Amount::ZERO);
        assert_eq!(rec.unbonding_complete_epoch, None);
        assert_eq!(rec.status(), crate::stake::ValidatorStatus::Bonded);
    }

    #[test]
    fn full_unbond_moves_validator_to_unbonding_status() {
        let (mut s, sender, _pubkey) = bonded_state();
        s.unbond(&sender, Amount(600)).unwrap();
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.bonded_stake, Amount::ZERO);
        assert_eq!(rec.status(), crate::stake::ValidatorStatus::Unbonding);
        assert_eq!(s.total_bonded_stake(), Amount::ZERO);
        assert!(s.bonded_validators().is_empty());
        // Completing after the delay leaves an Unbonded record.
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        s.complete_unbond(&sender).unwrap();
        assert_eq!(
            s.validators.get(&sender).unwrap().status(),
            crate::stake::ValidatorStatus::Unbonded
        );
        assert_eq!(s.balance(&sender), Amount(1_000));
    }

    #[test]
    fn unbond_rejects_unknown_and_overbond() {
        let (mut s, sender, _pubkey) = bonded_state();
        assert_eq!(
            s.unbond(&addr(0x09), Amount(10)),
            Err(StateError::UnknownValidator)
        );
        assert_eq!(
            s.unbond(&sender, Amount(601)),
            Err(StateError::InsufficientBondedStake {
                bonded: 600,
                needed: 601
            })
        );
        assert_eq!(s.complete_unbond(&sender), Err(StateError::NoPendingUnbond));
    }

    #[test]
    fn slash_reduces_bonded_stake_and_destroys_it() {
        let (mut s, sender, _pubkey) = bonded_state();
        let before = s.encode();
        let r = s.slash_validator(&sender, Amount(60)).unwrap();
        assert_eq!(r.state_root, s.state_root());
        assert_ne!(r.state_root, State::default().state_root());
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.bonded_stake, Amount(540));
        // Slashed stake is destroyed: it reaches no account and no
        // burn ledger. The balance is untouched.
        assert_eq!(s.balance(&sender), Amount(400));
        assert_eq!(s.total_burned(), Amount::ZERO);
        assert_eq!(s.total_bonded_stake(), Amount(540));
        assert_ne!(s.encode(), before);
    }

    #[test]
    fn slash_rejects_unknown_zero_and_overbond() {
        let (mut s, sender, _pubkey) = bonded_state();
        assert_eq!(
            s.slash_validator(&addr(0x09), Amount(10)),
            Err(StateError::UnknownValidator)
        );
        assert_eq!(
            s.slash_validator(&sender, Amount::ZERO),
            Err(StateError::InvalidTransaction(ValidationError::ZeroAmount))
        );
        assert_eq!(
            s.slash_validator(&sender, Amount(601)),
            Err(StateError::InsufficientBondedStake {
                bonded: 600,
                needed: 601
            })
        );
        // A full slash leaves the record Unbonded.
        s.slash_validator(&sender, Amount(600)).unwrap();
        assert_eq!(
            s.validators.get(&sender).unwrap().status(),
            crate::stake::ValidatorStatus::Unbonded
        );
        assert!(s.bonded_validators().is_empty());
    }

    #[test]
    fn failed_stake_ops_leave_state_unchanged() {
        let (mut s, sender, pubkey) = bonded_state();
        let before = s.encode();
        let _ = s.unbond(&sender, Amount(601));
        let _ = s.bond(&sender, &pubkey, Amount(401));
        let _ = s.complete_unbond(&sender);
        assert_eq!(s.encode(), before);
    }

    #[test]
    fn epoch_advance_is_strictly_sequential() {
        let mut s = funded_state();
        assert_eq!(
            s.advance_epoch(2, 100),
            Err(StateError::InvalidEpoch {
                expected: 1,
                got: 2
            })
        );
        assert_eq!(
            s.advance_epoch(0, 100),
            Err(StateError::InvalidEpoch {
                expected: 1,
                got: 0
            })
        );
        let snap = s.advance_epoch(1, 100).unwrap();
        assert_eq!(snap.epoch, 1);
        assert_eq!(snap.start_height, 100);
        assert_eq!(snap.total_bonded, Amount::ZERO);
        assert_eq!(snap.validator_count, 0);
        assert_eq!(s.current_epoch, 1);
        // A snapshot reflects bonded stake.
        let (mut s2, _sender, _pk) = bonded_state();
        let snap2 = s2.snapshot_epoch(0);
        assert_eq!(snap2.total_bonded, Amount(600));
        assert_eq!(snap2.validator_count, 1);
        let _ = s2.advance_epoch(1, 50);
    }

    // ---- Block validation ----

    #[test]
    fn valid_block_applies() {
        let k = key(0x11);
        let sender = Address::from_pubkey(&k.verifying_key().to_bytes());
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(1_000));
        let mut s = g.into_state();
        let stx = signed_tx(0x11, sender, 0x02, 400, 0);
        let block = build_block(&s, vec![stx], 0, Hash::zero(), DEV_CHAIN_ID);
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };
        let r = s.apply_block(&block, &ctx).unwrap();
        assert_eq!(r.tx_count, 1);
        assert_eq!(r.block_hash, block.hash());
        assert_eq!(r.state_root, s.state_root());
        assert_eq!(s.balance(&sender), Amount(600));
        assert_eq!(s.balance(&addr(0x02)), Amount(400));
        assert_eq!(s.nonce(&sender), 1);
    }

    #[test]
    fn valid_block_chain_applies_sequentially() {
        let k = key(0x11);
        let sender = Address::from_pubkey(&k.verifying_key().to_bytes());
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(1_000));
        let mut s = g.into_state();
        let b0 = build_block(
            &s,
            vec![signed_tx(0x11, sender, 0x02, 100, 0)],
            0,
            Hash::zero(),
            DEV_CHAIN_ID,
        );
        s.apply_block(
            &b0,
            &BlockContext {
                chain_id: DEV_CHAIN_ID,
                prev_height: None,
                prev_hash: Hash::zero(),
            },
        )
        .unwrap();
        let b1 = build_block(
            &s,
            vec![signed_tx(0x11, sender, 0x02, 100, 1)],
            1,
            b0.hash(),
            DEV_CHAIN_ID,
        );
        s.apply_block(
            &b1,
            &BlockContext {
                chain_id: DEV_CHAIN_ID,
                prev_height: Some(0),
                prev_hash: b0.hash(),
            },
        )
        .unwrap();
        assert_eq!(s.balance(&sender), Amount(800));
        assert_eq!(s.nonce(&sender), 2);
    }

    #[test]
    fn invalid_block_leaves_state_untouched() {
        let k = key(0x11);
        let sender = Address::from_pubkey(&k.verifying_key().to_bytes());
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(1_000));
        let mut s = g.into_state();
        let good = signed_tx(0x11, sender, 0x02, 100, 0);
        let bad = signed_tx(0x11, sender, 0x02, 10_000, 1); // insufficient balance
        let before = s.encode();
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };

        // The state root after applying ONLY the good transaction
        // (plus the block reward credit, as `apply_block` does —
        // computed here via `build_block`, the mirror of it).
        let good_only_root = build_block(&s, vec![good.clone()], 0, Hash::zero(), DEV_CHAIN_ID)
            .header
            .state_root;

        // Case 1: a bad transaction late in the block. The first
        // transaction is valid, but the block must not partially
        // apply. (The block is built by hand here: build_block
        // would refuse to assemble a block whose transactions do
        // not all apply.)
        let block1 = Block {
            header: crate::types::BlockHeader {
                protocol_version: crate::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 0,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[good.clone(), bad.clone()]),
                state_root: good_only_root,
                timestamp: 1_800_000_000,
                proposer: sender,
                proposer_pubkey: k.verifying_key().to_bytes(),
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![good.clone(), bad],
        };
        assert!(matches!(
            s.apply_block(&block1, &ctx),
            Err(BlockError::InvalidTransaction { index: 1, .. })
        ));
        assert_eq!(s.encode(), before);

        // Case 2: tampered signature in the only transaction.
        let mut tampered = signed_tx(0x11, sender, 0x02, 100, 0);
        if let TxBody::Transfer { amount, .. } = &mut tampered.tx.body {
            *amount = Amount(200);
        }
        let block2 = Block {
            header: crate::types::BlockHeader {
                protocol_version: crate::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 0,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(std::slice::from_ref(&tampered)),
                state_root: good_only_root,
                timestamp: 1_800_000_000,
                proposer: sender,
                proposer_pubkey: k.verifying_key().to_bytes(),
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![tampered],
        };
        assert!(matches!(
            s.apply_block(&block2, &ctx),
            Err(BlockError::InvalidTransaction { index: 0, .. })
        ));
        assert_eq!(s.encode(), before);

        // Case 3: header state root is wrong although the
        // transactions are fine.
        let mut wrong_root = build_block(&s, vec![good], 0, Hash::zero(), DEV_CHAIN_ID);
        wrong_root.header.state_root = Hash([0xEE; 32]);
        assert_eq!(
            s.apply_block(&wrong_root, &ctx),
            Err(BlockError::WrongStateRoot {
                expected: Hash([0xEE; 32]),
                got: good_only_root,
            })
        );
        assert_eq!(s.encode(), before);
    }

    #[test]
    fn block_rejects_wrong_header_fields() {
        let k = key(0x11);
        let sender = Address::from_pubkey(&k.verifying_key().to_bytes());
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(sender, Amount(1_000));
        let mut s = g.into_state();
        let stx = signed_tx(0x11, sender, 0x02, 100, 0);
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };
        let before = s.encode();

        // Wrong chain id.
        let mut b = build_block(&s, vec![stx.clone()], 0, Hash::zero(), DEV_CHAIN_ID);
        b.header.chain_id = DEV_CHAIN_ID + 1;
        assert_eq!(
            s.apply_block(&b, &ctx),
            Err(BlockError::WrongChainId {
                expected: DEV_CHAIN_ID,
                got: DEV_CHAIN_ID + 1
            })
        );
        // Wrong height for a genesis block.
        let mut b = build_block(&s, vec![stx.clone()], 0, Hash::zero(), DEV_CHAIN_ID);
        b.header.height = 1;
        assert_eq!(
            s.apply_block(&b, &ctx),
            Err(BlockError::WrongHeight {
                expected: 0,
                got: 1
            })
        );
        // Wrong prev-hash for a genesis block.
        let mut b = build_block(&s, vec![stx.clone()], 0, Hash::zero(), DEV_CHAIN_ID);
        b.header.prev_hash = Hash([0xAA; 32]);
        assert_eq!(
            s.apply_block(&b, &ctx),
            Err(BlockError::WrongPrevHash {
                expected: Hash::zero(),
                got: Hash([0xAA; 32])
            })
        );
        // Wrong tx root.
        let mut b = build_block(&s, vec![stx.clone()], 0, Hash::zero(), DEV_CHAIN_ID);
        b.header.tx_root = Hash([0xBB; 32]);
        assert!(matches!(
            s.apply_block(&b, &ctx),
            Err(BlockError::WrongTxRoot { .. })
        ));
        // A non-genesis context rejects a height-0 block.
        let ctx1 = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: Some(0),
            prev_hash: Hash([0xCC; 32]),
        };
        let b = build_block(&s, vec![stx], 0, Hash::zero(), DEV_CHAIN_ID);
        assert_eq!(
            s.apply_block(&b, &ctx1),
            Err(BlockError::WrongHeight {
                expected: 1,
                got: 0
            })
        );
        assert_eq!(s.encode(), before);
    }

    // ---- VCR / UWM (Phase 4) ----

    /// Three funded accounts: a task creator, a solver, and a
    /// verifier, each with a distinct key.
    fn vcr_state() -> (State, SigningKey, SigningKey, SigningKey) {
        let creator = key(0x11);
        let solver = key(0x22);
        let verifier = key(0x33);
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        for k in [&creator, &solver, &verifier] {
            g.initial_balances.insert(
                Address::from_pubkey(&k.verifying_key().to_bytes()),
                Amount(1_000),
            );
        }
        (g.into_state(), creator, solver, verifier)
    }

    fn addr_of(k: &SigningKey) -> Address {
        Address::from_pubkey(&k.verifying_key().to_bytes())
    }

    fn vcr_tx(sender: Address, nonce: u64, op: VcrOp, signer: &SigningKey) -> SignedTransaction {
        let tx = Transaction {
            sender,
            nonce,
            memo: Vec::new(),
            body: TxBody::Vcr(op),
        };
        SignedTransaction::sign(DEV_CHAIN_ID, tx, signer)
    }

    fn known_answer_task(output: &[u8]) -> TaskSpec {
        TaskSpec {
            params: TaskParams::KnownAnswer {
                function: crate::vcr::known_answer_fn::FIBONACCI,
                input: vec![10],
                expected_output_hash: Hash::of(output),
            },
        }
    }

    /// Create a known-answer task (creator nonce 0) and return its id.
    fn create_known_answer_task(s: &mut State, creator: &SigningKey, output: &[u8]) -> Hash {
        let spec = known_answer_task(output);
        let creator_addr = addr_of(creator);
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);
        let stx = vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, creator);
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        task_id
    }

    #[test]
    fn vcr_full_lifecycle_awards_one_point() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let output = b"fib(10)=55";
        let task_id = create_known_answer_task(&mut s, &creator, output);
        assert_eq!(s.tasks.get(&task_id).unwrap().status, TaskStatus::Open);

        // Solver submits the claim (nonce 0).
        let solver_addr = addr_of(&solver);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim = s.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Submitted);
        assert_eq!(s.points(&solver_addr), 0);

        // Verifier (not the claimant) verifies: 1 point, task closes.
        let verifier_addr = addr_of(&verifier);
        let stx = vcr_tx(verifier_addr, 0, VcrOp::ClaimVerify { claim_id }, &verifier);
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim = s.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Verified);
        assert_eq!(claim.points_awarded, 1);
        assert_eq!(claim.verified_by, Some(verifier_addr));
        assert_eq!(s.points(&solver_addr), 1);
        assert_eq!(s.tasks.get(&task_id).unwrap().status, TaskStatus::Closed);
        // Points are not balances and not voting power.
        assert_eq!(s.balance(&solver_addr), Amount(1_000));
        assert!(s.bonded_validators().is_empty());
    }

    #[test]
    fn vcr_self_verification_rejected() {
        let (mut s, creator, solver, _verifier) = vcr_state();
        let output = b"fib(10)=55";
        let task_id = create_known_answer_task(&mut s, &creator, output);
        let solver_addr = addr_of(&solver);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        // The claimant tries to verify their own claim.
        let stx = vcr_tx(solver_addr, 1, VcrOp::ClaimVerify { claim_id }, &solver);
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::SelfVerification)
        );
        assert_eq!(
            s.claims.get(&claim_id).unwrap().status,
            ClaimStatus::Submitted
        );
        assert_eq!(s.points(&solver_addr), 0);
    }

    #[test]
    fn vcr_wrong_evidence_rejected_task_stays_open() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let task_id = create_known_answer_task(&mut s, &creator, b"fib(10)=55");
        let solver_addr = addr_of(&solver);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, b"fib(10)=54");
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: b"fib(10)=54".to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            addr_of(&verifier),
            0,
            VcrOp::ClaimVerify { claim_id },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim = s.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Rejected);
        assert_eq!(claim.reject_reason, Some(ClaimRejectReason::VerifyFailed));
        assert_eq!(s.points(&solver_addr), 0);
        // The task stays open: a correct claim can still win it.
        assert_eq!(s.tasks.get(&task_id).unwrap().status, TaskStatus::Open);
    }

    #[test]
    fn vcr_relay_claim_never_verifies() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let spec = TaskSpec {
            params: TaskParams::Relay,
        };
        let creator_addr = addr_of(&creator);
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);
        let stx = vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, &creator);
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let solver_addr = addr_of(&solver);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, b"relayed 3 blocks");
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: b"relayed 3 blocks".to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            addr_of(&verifier),
            0,
            VcrOp::ClaimVerify { claim_id },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim = s.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Rejected);
        assert_eq!(
            claim.reject_reason,
            Some(ClaimRejectReason::UnsupportedKind)
        );
        assert_eq!(s.points(&solver_addr), 0);
        assert_eq!(s.tasks.get(&task_id).unwrap().status, TaskStatus::Open);
    }

    #[test]
    fn vcr_replay_rejected() {
        let (mut s, creator, solver, _verifier) = vcr_state();
        let output = b"fib(10)=55";
        let task_id = create_known_answer_task(&mut s, &creator, output);
        let solver_addr = addr_of(&solver);
        let submit = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&submit, DEV_CHAIN_ID).unwrap();
        // Exact replay of the same signed transaction: the nonce
        // was consumed by the first application.
        assert_eq!(
            s.apply_signed_transaction(&submit, DEV_CHAIN_ID),
            Err(StateError::NonceMismatch {
                expected: 1,
                got: 0
            })
        );
        // Same claim, fresh nonce: a deterministic duplicate by
        // claim id (task, claimant, evidence hash).
        let submit2 = vcr_tx(
            solver_addr,
            1,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver,
        );
        assert_eq!(
            s.apply_signed_transaction(&submit2, DEV_CHAIN_ID),
            Err(StateError::ClaimAlreadyExists)
        );
    }

    #[test]
    fn vcr_one_task_one_point() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let output = b"fib(10)=55";
        let task_id = create_known_answer_task(&mut s, &creator, output);
        let solver_addr = addr_of(&solver);
        let verifier_addr = addr_of(&verifier);
        // A second solver submits a competing claim first (before
        // any verification).
        let solver2 = key(0x44);
        let solver2_addr = addr_of(&solver2);
        s.accounts.insert(
            solver2_addr,
            Account {
                balance: Amount(1_000),
                nonce: 0,
            },
        );
        let claim2_id = ClaimRecord::derive_id(&task_id, &solver2_addr, output);
        let stx = vcr_tx(
            solver2_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver2,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        // First solver's claim verifies: task closes, the second
        // claim is auto-rejected with the reason recorded.
        let claim1_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            verifier_addr,
            0,
            VcrOp::ClaimVerify {
                claim_id: claim1_id,
            },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        assert_eq!(s.points(&solver_addr), 1);
        assert_eq!(s.points(&solver2_addr), 0);
        let claim2 = s.claims.get(&claim2_id).unwrap();
        assert_eq!(claim2.status, ClaimStatus::Rejected);
        assert_eq!(claim2.reject_reason, Some(ClaimRejectReason::TaskClosed));
        // A fresh claim on the closed task is rejected outright.
        let stx = vcr_tx(
            solver2_addr,
            1,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver2,
        );
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::TaskClosed)
        );
    }

    #[test]
    fn vcr_dispute_on_valid_claim_is_rejected() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let output = b"fib(10)=55";
        let task_id = create_known_answer_task(&mut s, &creator, output);
        let solver_addr = addr_of(&solver);
        let verifier_addr = addr_of(&verifier);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(verifier_addr, 0, VcrOp::ClaimVerify { claim_id }, &verifier);
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        // Reverification dispute: the adapter still passes.
        let stx = vcr_tx(
            verifier_addr,
            1,
            VcrOp::ClaimDispute {
                claim_id,
                reason: DisputeReason::Reverification,
            },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim = s.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Verified);
        assert_eq!(claim.dispute_count, 1);
        assert_eq!(s.points(&solver_addr), 1);
        // Copied-evidence dispute: recorded, never adjudicated.
        let stx = vcr_tx(
            verifier_addr,
            2,
            VcrOp::ClaimDispute {
                claim_id,
                reason: DisputeReason::CopiedEvidence,
            },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim = s.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Verified);
        assert_eq!(claim.dispute_count, 2);
        assert_eq!(s.points(&solver_addr), 1);
    }

    #[test]
    fn vcr_dispute_rules() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let output = b"fib(10)=55";
        let task_id = create_known_answer_task(&mut s, &creator, output);
        let solver_addr = addr_of(&solver);
        let verifier_addr = addr_of(&verifier);
        // Unknown claim.
        let stx = vcr_tx(
            verifier_addr,
            0,
            VcrOp::ClaimDispute {
                claim_id: Hash([0xAA; 32]),
                reason: DisputeReason::Reverification,
            },
            &verifier,
        );
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::UnknownClaim)
        );
        // Dispute on a merely Submitted claim.
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            verifier_addr,
            0,
            VcrOp::ClaimDispute {
                claim_id,
                reason: DisputeReason::Reverification,
            },
            &verifier,
        );
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::ClaimNotVerified)
        );
        // Verify (verifier nonce still 0: the failed disputes did
        // not consume it), then self-dispute by the claimant.
        let stx = vcr_tx(verifier_addr, 0, VcrOp::ClaimVerify { claim_id }, &verifier);
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            solver_addr,
            1,
            VcrOp::ClaimDispute {
                claim_id,
                reason: DisputeReason::Reverification,
            },
            &solver,
        );
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::SelfDispute)
        );
        // Verify on an unknown claim.
        let stx = vcr_tx(
            verifier_addr,
            1,
            VcrOp::ClaimVerify {
                claim_id: Hash([0xBB; 32]),
            },
            &verifier,
        );
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::UnknownClaim)
        );
        // Claim on an unknown task.
        let stx = vcr_tx(
            solver_addr,
            1,
            VcrOp::ClaimSubmit {
                task_id: Hash([0xCC; 32]),
                evidence: output.to_vec(),
            },
            &solver,
        );
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::UnknownTask)
        );
    }

    #[test]
    fn vcr_upheld_dispute_revokes_point() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let output = b"fib(10)=55";
        let task_id = create_known_answer_task(&mut s, &creator, output);
        let solver_addr = addr_of(&solver);
        // White-box: a Verified claim whose stored evidence does
        // NOT verify. Impossible through the normal path —
        // verification is deterministic — but the dispute path
        // must handle it if it ever occurs (e.g. after a spec
        // change), so the upheld-dispute branch is tested
        // directly instead of left unexercised.
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, b"wrong");
        s.claims.insert(
            claim_id,
            ClaimRecord {
                id: claim_id,
                task_id,
                claimant: solver_addr,
                evidence: b"wrong".to_vec(),
                status: ClaimStatus::Verified,
                reject_reason: None,
                points_awarded: 1,
                verified_by: Some(addr_of(&verifier)),
                dispute_count: 0,
                created_epoch: 0,
                verified_epoch: Some(0),
            },
        );
        s.points.insert(solver_addr, 1);
        let stx = vcr_tx(
            addr_of(&verifier),
            0,
            VcrOp::ClaimDispute {
                claim_id,
                reason: DisputeReason::Reverification,
            },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim = s.claims.get(&claim_id).unwrap();
        assert_eq!(claim.status, ClaimStatus::Rejected);
        assert_eq!(claim.reject_reason, Some(ClaimRejectReason::VerifyFailed));
        assert_eq!(claim.points_awarded, 0);
        assert_eq!(s.points(&solver_addr), 0);
    }

    // ---- Phase 5: difficulty, per-epoch accounting, dispute window ----

    /// Verify one known-answer claim end to end, reading the
    /// current nonces from the state so the helper stays usable
    /// across epochs and solvers.
    fn verify_one_known_answer(
        s: &mut State,
        creator: &SigningKey,
        solver: &SigningKey,
        verifier: &SigningKey,
        output: &[u8],
    ) -> Hash {
        let creator_addr = addr_of(creator);
        let solver_addr = addr_of(solver);
        let verifier_addr = addr_of(verifier);
        let spec = known_answer_task(output);
        let task_id = TaskRecord::derive_id(&creator_addr, s.nonce(&creator_addr), &spec);
        let stx = vcr_tx(
            creator_addr,
            s.nonce(&creator_addr),
            VcrOp::TaskCreate { spec },
            creator,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let stx = vcr_tx(
            solver_addr,
            s.nonce(&solver_addr),
            VcrOp::ClaimSubmit {
                task_id,
                evidence: output.to_vec(),
            },
            solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            verifier_addr,
            s.nonce(&verifier_addr),
            VcrOp::ClaimVerify { claim_id },
            verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        claim_id
    }

    #[test]
    fn difficulty_floor_rejects_trivial_hash_puzzle() {
        let (mut s, creator, _solver, _verifier) = vcr_state();
        let creator_addr = addr_of(&creator);
        // A maximal target (any 1-byte preimage wins) is below
        // the floor and cannot be created.
        let trivial = TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash([0xFF; 32]),
            },
        };
        let stx = vcr_tx(
            creator_addr,
            s.nonce(&creator_addr),
            VcrOp::TaskCreate { spec: trivial },
            &creator,
        );
        assert_eq!(
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID),
            Err(StateError::PuzzleTargetTooEasy)
        );
        // Exactly at the floor: accepted.
        let at_floor = TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash(floor_target()),
            },
        };
        let stx = vcr_tx(
            creator_addr,
            s.nonce(&creator_addr),
            VcrOp::TaskCreate { spec: at_floor },
            &creator,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        // Tighter than the floor: accepted.
        let tighter = TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash(target_for_bits(16)),
            },
        };
        let stx = vcr_tx(
            creator_addr,
            s.nonce(&creator_addr),
            VcrOp::TaskCreate { spec: tighter },
            &creator,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
    }

    #[test]
    fn difficulty_adjusts_from_observed_solution_rate() {
        let (mut s, creator, solver, verifier) = vcr_state();
        assert_eq!(difficulty_bits(&s.difficulty_target), 8);
        assert_eq!(s.solutions_in_epoch, 0);
        // 20 verified hash-puzzle solutions in epoch 0 (target:
        // 10) — twice the target rate, so the target halves
        // (9 bits).
        for i in 0..20u32 {
            verify_one_hash_puzzle(&mut s, &creator, &solver, &verifier, i);
        }
        assert_eq!(s.solutions_in_epoch, 20);
        s.advance_epoch(1, 100).unwrap();
        assert_eq!(s.solutions_in_epoch, 0);
        assert_eq!(difficulty_bits(&s.difficulty_target), 9);
        // An idle epoch (0 solutions) loosens by the maximum
        // factor, clamped back to the floor.
        s.advance_epoch(2, 200).unwrap();
        assert_eq!(difficulty_bits(&s.difficulty_target), 8);
        assert_eq!(s.difficulty_target, floor_target());
    }

    #[test]
    fn demand_driven_claims_do_not_move_difficulty() {
        // ADR-025 revision (found by the economics simulator):
        // demand-driven verifications must not feed the puzzle
        // difficulty adjustment — exogenous demand would peg the
        // difficulty at the cap. Twenty known-answer verifications
        // in one epoch leave the target at the floor.
        let (mut s, creator, solver, verifier) = vcr_state();
        for i in 0..20u32 {
            verify_one_known_answer(
                &mut s,
                &creator,
                &solver,
                &verifier,
                format!("out-{i}").as_bytes(),
            );
        }
        assert_eq!(s.solutions_in_epoch, 0);
        assert_eq!(s.points(&addr_of(&solver)), 20);
        s.advance_epoch(1, 100).unwrap();
        assert_eq!(s.difficulty_target, floor_target());
    }

    /// Verify one floor-target hash puzzle end to end, finding a
    /// preimage by brute force (~256 tries at the floor).
    fn verify_one_hash_puzzle(
        s: &mut State,
        creator: &SigningKey,
        solver: &SigningKey,
        verifier: &SigningKey,
        salt: u32,
    ) -> Hash {
        let creator_addr = addr_of(creator);
        let solver_addr = addr_of(solver);
        let verifier_addr = addr_of(verifier);
        let spec = TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash(floor_target()),
            },
        };
        let task_id = TaskRecord::derive_id(&creator_addr, s.nonce(&creator_addr), &spec);
        let stx = vcr_tx(
            creator_addr,
            s.nonce(&creator_addr),
            VcrOp::TaskCreate { spec },
            creator,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let task = s.tasks.get(&task_id).unwrap().clone();
        let mut preimage = None;
        for i in 0u32..100_000 {
            let mut candidate = salt.to_be_bytes().to_vec();
            candidate.extend_from_slice(&i.to_be_bytes());
            if crate::vcr::verify_claim(&task, &candidate).is_ok() {
                preimage = Some(candidate);
                break;
            }
        }
        let preimage = preimage.expect("a preimage must exist for a floor target");
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, &preimage);
        let stx = vcr_tx(
            solver_addr,
            s.nonce(&solver_addr),
            VcrOp::ClaimSubmit {
                task_id,
                evidence: preimage,
            },
            solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            verifier_addr,
            s.nonce(&verifier_addr),
            VcrOp::ClaimVerify { claim_id },
            verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        claim_id
    }

    #[test]
    fn per_epoch_point_buckets_and_settlement() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let solver_addr = addr_of(&solver);
        // A second solver, funded directly (its own nonces).
        let solver2 = key(0x44);
        let solver2_addr = addr_of(&solver2);
        s.accounts.insert(
            solver2_addr,
            Account {
                balance: Amount(1_000),
                nonce: 0,
            },
        );
        // Epoch 0: solver earns 3, solver2 earns 2.
        for i in 0..3u32 {
            verify_one_known_answer(
                &mut s,
                &creator,
                &solver,
                &verifier,
                format!("a-{i}").as_bytes(),
            );
        }
        for i in 0..2u32 {
            verify_one_known_answer(
                &mut s,
                &creator,
                &solver2,
                &verifier,
                format!("b-{i}").as_bytes(),
            );
        }
        assert_eq!(s.points_in_epoch(0, &solver_addr), 3);
        assert_eq!(s.points_in_epoch(0, &solver2_addr), 2);
        assert_eq!(s.epoch_points_total(0), 5);
        assert_eq!(s.points(&solver_addr), 3);
        // Epoch 1: one more point for solver.
        s.advance_epoch(1, 100).unwrap();
        verify_one_known_answer(&mut s, &creator, &solver, &verifier, b"c-0");
        assert_eq!(s.points_in_epoch(1, &solver_addr), 1);
        assert_eq!(s.points_in_epoch(0, &solver_addr), 3);
        assert_eq!(s.epoch_points_total(1), 1);
        // Settlement: epoch 0 is inside the dispute window at
        // epoch 1 (window = 2), so nothing has settled yet.
        // Phase D (W5, Q-16(b)): settlement is asserted on the
        // BALANCES (the money moved), not on a settled-points
        // query — settle-then-prune pays epoch 0 out at the
        // advance to epoch 3 and prunes its buckets in the same
        // advance, so no per-epoch total survives to query.
        // The solver starts funded (1,000 in `vcr_state`), so
        // the assertions are on the DELTA from that baseline.
        let baseline = s.balance(&solver_addr);
        assert_eq!(s.balance(&solver_addr), baseline);
        s.advance_epoch(2, 200).unwrap();
        assert_eq!(s.balance(&solver_addr), baseline);
        s.advance_epoch(3, 300).unwrap();
        // Epoch 0 settled at the advance to 3: 3 points of 5
        // total, pool = daily pool minus 5 per PoW block in the
        // epoch (ADR-089; no transition here, so every block in
        // the epoch is a PoW block). Epoch 1 has not settled.
        let pool0 = crate::payout::daily_pool_for_epoch_with_params(
            0,
            s.initial_pool_per_epoch,
            s.halving_interval_epochs,
        )
        .saturating_sub(crate::payout::POW_BLOCK_REWARD.saturating_mul(s.pow_blocks_in_epoch(0)));
        let expected0 =
            crate::payout::distribute_epoch_rewards(pool0, &[(solver_addr, 3), (solver2_addr, 2)])
                .into_iter()
                .find(|(a, _)| *a == solver_addr)
                .map(|(_, amt)| amt)
                .unwrap_or(0);
        assert_eq!(
            s.balance(&solver_addr),
            Amount(baseline.0 + expected0 as u128)
        );
        // Epoch 0's buckets are pruned; epoch 1's survive.
        assert_eq!(s.points_in_epoch(0, &solver_addr), 0);
        assert_eq!(s.epoch_points_total(0), 0);
        assert_eq!(s.points_in_epoch(1, &solver_addr), 1);
        assert_eq!(s.epoch_points_total(1), 1);
        // Verifier counts are derivable from the claim records.
        let counts = s.verifier_counts_in_epoch(0);
        assert_eq!(counts.len(), 1);
        assert_eq!(counts[&addr_of(&verifier)], 5);
        assert!(s.verifier_counts_in_epoch(9).is_empty());
    }

    #[test]
    fn epoch_point_buckets_stay_bounded_over_a_long_run() {
        // Phase D (W5, Q-16(b)): settle-then-prune over 40
        // epochs — bucket storage stays bounded (at most the
        // current epoch plus the two unsettled ones) while every
        // settled epoch pays out exactly the formula amount.
        // White-box: buckets are inserted directly (the VCR
        // path that fills them is covered by
        // `per_epoch_point_buckets_and_settlement`).
        let epochs: u64 = 40;
        let run = || {
            let mut s = Genesis::empty(DEV_CHAIN_ID).into_state();
            s.epoch_length_blocks = 10;
            // One claimant per epoch, 1 point each: each epoch's
            // whole pool goes to its single claimant, so the
            // expected payout is the pool itself.
            let mut claimants = Vec::new();
            for e in 0..epochs {
                let addr = addr_of(&key(0x40 + e as u8));
                s.epoch_points.insert((e, addr), 1);
                claimants.push(addr);
            }
            s.advance_to_height(epochs * 10).unwrap();
            (s, claimants)
        };
        let (s, claimants) = run();
        assert_eq!(s.current_epoch, epochs);
        // Bounded: only epochs 38 and 39 survive — both inside
        // the dispute window; epoch 40 (current) has no buckets
        // yet. Every settled epoch (0..=37) was pruned in its
        // settle advance. Without pruning this would be 40
        // entries, growing one epoch per day forever.
        assert_eq!(s.epoch_points.len(), 2);
        for e in [epochs - 2, epochs - 1] {
            assert_eq!(s.epoch_points_total(e), 1);
        }
        assert_eq!(s.epoch_points_total(epochs), 0);
        for e in 0..=epochs - 3 {
            assert_eq!(s.epoch_points_total(e), 0);
            assert_eq!(s.points_in_epoch(e, &claimants[e as usize]), 0);
        }
        // Exact: every settled epoch paid its single claimant
        // the full point pool (daily pool minus 5 per PoW block
        // in the epoch, ADR-089; no transition here, so every
        // block in the epoch is a PoW block).
        for e in 0..=epochs - 3 {
            let pool = crate::payout::daily_pool_for_epoch_with_params(
                e,
                s.initial_pool_per_epoch,
                s.halving_interval_epochs,
            )
            .saturating_sub(
                crate::payout::POW_BLOCK_REWARD.saturating_mul(s.pow_blocks_in_epoch(e)),
            );
            assert_eq!(s.balance(&claimants[e as usize]), Amount(pool as u128));
        }
        // Unsettled epochs paid nothing yet.
        for e in [epochs - 2, epochs - 1] {
            assert_eq!(s.balance(&claimants[e as usize]), Amount(0));
        }
        // Deterministic: an identical run lands on the same
        // state root — pruning is a consensus rule, not local
        // bookkeeping, so two nodes pruning the same way agree.
        let (s2, _) = run();
        assert_eq!(s.state_root(), s2.state_root());
    }

    #[test]
    fn dispute_window_closes_after_two_epochs() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let claim_id = verify_one_known_answer(&mut s, &creator, &solver, &verifier, b"fib(10)=55");
        let disputer = key(0x55);
        let disputer_addr = addr_of(&disputer);
        s.accounts.insert(
            disputer_addr,
            Account {
                balance: Amount(1_000),
                nonce: 0,
            },
        );
        let dispute = |s: &mut State| {
            let stx = vcr_tx(
                disputer_addr,
                s.nonce(&disputer_addr),
                VcrOp::ClaimDispute {
                    claim_id,
                    reason: DisputeReason::CopiedEvidence,
                },
                &disputer,
            );
            s.apply_signed_transaction(&stx, DEV_CHAIN_ID)
        };
        // Epoch 0 (verified) and epoch 2: inside the window.
        dispute(&mut s).unwrap();
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        dispute(&mut s).unwrap();
        assert_eq!(s.claims.get(&claim_id).unwrap().dispute_count, 2);
        // Epoch 3: the window has closed.
        s.advance_epoch(3, 300).unwrap();
        assert_eq!(
            dispute(&mut s),
            Err(StateError::DisputeWindowClosed {
                verified_epoch: 0,
                current_epoch: 3,
            })
        );
        assert_eq!(s.claims.get(&claim_id).unwrap().dispute_count, 2);
    }

    #[test]
    fn upheld_dispute_revokes_epoch_bucket_point() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let solver_addr = addr_of(&solver);
        // White-box, as in the Phase 4 test: a Verified HASH
        // PUZZLE claim whose stored evidence does not verify,
        // plus the Phase 5 bookkeeping a real verification would
        // have produced (epoch bucket, puzzle solution count,
        // verification epoch). The task is fabricated with a zero
        // target, so no preimage can verify — the upheld path is
        // deterministic, not a 1-in-256 accident.
        let task_id = TaskRecord::derive_id(
            &addr_of(&creator),
            0,
            &TaskSpec {
                params: TaskParams::HashPuzzle {
                    target: Hash::zero(),
                },
            },
        );
        s.tasks.insert(
            task_id,
            TaskRecord {
                id: task_id,
                spec: TaskSpec {
                    params: TaskParams::HashPuzzle {
                        target: Hash::zero(),
                    },
                },
                creator: addr_of(&creator),
                status: TaskStatus::Closed,
                created_epoch: 0,
            },
        );
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, b"wrong");
        s.claims.insert(
            claim_id,
            ClaimRecord {
                id: claim_id,
                task_id,
                claimant: solver_addr,
                evidence: b"wrong".to_vec(),
                status: ClaimStatus::Verified,
                reject_reason: None,
                points_awarded: 1,
                verified_by: Some(addr_of(&verifier)),
                dispute_count: 0,
                created_epoch: 0,
                verified_epoch: Some(0),
            },
        );
        s.points.insert(solver_addr, 1);
        s.epoch_points.insert((0, solver_addr), 1);
        s.solutions_in_epoch = 1;
        let stx = vcr_tx(
            addr_of(&verifier),
            0,
            VcrOp::ClaimDispute {
                claim_id,
                reason: DisputeReason::Reverification,
            },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        assert_eq!(s.points(&solver_addr), 0);
        assert_eq!(s.points_in_epoch(0, &solver_addr), 0);
        assert_eq!(s.epoch_points_total(0), 0);
        assert_eq!(s.solutions_in_epoch, 0);
    }

    #[test]
    fn vcr_txs_in_block_apply_and_invalid_block_rejected() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let output = b"fib(10)=55";
        let spec = known_answer_task(output);
        let creator_addr = addr_of(&creator);
        let solver_addr = addr_of(&solver);
        let verifier_addr = addr_of(&verifier);
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };
        // A valid block: create task, submit claim, verify — all
        // in one block, nonces in order.
        let txs = vec![
            vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, &creator),
            vcr_tx(
                solver_addr,
                0,
                VcrOp::ClaimSubmit {
                    task_id,
                    evidence: output.to_vec(),
                },
                &solver,
            ),
            vcr_tx(verifier_addr, 0, VcrOp::ClaimVerify { claim_id }, &verifier),
        ];
        let block = build_block(&s, txs, 0, Hash::zero(), DEV_CHAIN_ID);
        let first_hash = block.hash();
        s.apply_block(&block, &ctx).unwrap();
        assert_eq!(s.points(&solver_addr), 1);
        assert_eq!(s.tasks.get(&task_id).unwrap().status, TaskStatus::Closed);
        // A block with an invalid VCR tx (verify an unknown claim)
        // is rejected as a unit; the state is untouched.
        let before = s.encode();
        let bad = vcr_tx(
            verifier_addr,
            1,
            VcrOp::ClaimVerify {
                claim_id: Hash([0xDD; 32]),
            },
            &verifier,
        );
        let bad_block = Block {
            header: crate::types::BlockHeader {
                protocol_version: crate::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 1,
                prev_hash: first_hash,
                tx_root: Block::compute_tx_root(std::slice::from_ref(&bad)),
                state_root: s.state_root(),
                timestamp: 1_800_000_001,
                proposer: verifier_addr,
                proposer_pubkey: verifier.verifying_key().to_bytes(),
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![bad],
        };
        let ctx1 = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: Some(0),
            prev_hash: first_hash,
        };
        assert!(matches!(
            s.apply_block(&bad_block, &ctx1),
            Err(BlockError::InvalidTransaction { index: 0, .. })
        ));
        assert_eq!(s.encode(), before);
    }

    #[test]
    fn vcr_points_deterministic_across_nodes() {
        // T06 (SWU determinism): two states applying the same VCR
        // transactions end up with identical encodings and roots.
        let (mut a, creator, solver, verifier) = vcr_state();
        let (mut b, _, _, _) = vcr_state();
        let output = b"fib(10)=55";
        let spec = known_answer_task(output);
        let creator_addr = addr_of(&creator);
        let solver_addr = addr_of(&solver);
        let verifier_addr = addr_of(&verifier);
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, output);
        let txs = vec![
            vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, &creator),
            vcr_tx(
                solver_addr,
                0,
                VcrOp::ClaimSubmit {
                    task_id,
                    evidence: output.to_vec(),
                },
                &solver,
            ),
            vcr_tx(verifier_addr, 0, VcrOp::ClaimVerify { claim_id }, &verifier),
        ];
        for stx in &txs {
            a.apply_signed_transaction(stx, DEV_CHAIN_ID).unwrap();
            b.apply_signed_transaction(stx, DEV_CHAIN_ID).unwrap();
        }
        assert_eq!(a.encode(), b.encode());
        assert_eq!(a.state_root(), b.state_root());
        assert_eq!(a.points(&solver_addr), 1);
    }

    #[test]
    fn vcr_hash_puzzle_end_to_end() {
        let (mut s, creator, solver, verifier) = vcr_state();
        let target = {
            let mut t = [0xFFu8; 32];
            t[0] = 0x00;
            t
        };
        let spec = TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash(target),
            },
        };
        let creator_addr = addr_of(&creator);
        let task_id = TaskRecord::derive_id(&creator_addr, 0, &spec);
        let stx = vcr_tx(creator_addr, 0, VcrOp::TaskCreate { spec }, &creator);
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        // Find a preimage by brute force (lax target: ~1/256 per try).
        let task = s.tasks.get(&task_id).unwrap().clone();
        let mut preimage = None;
        for i in 0u32..100_000 {
            let candidate = i.to_be_bytes().to_vec();
            if crate::vcr::verify_claim(&task, &candidate).is_ok() {
                preimage = Some(candidate);
                break;
            }
        }
        let preimage = preimage.expect("a preimage must exist for a lax target");
        let solver_addr = addr_of(&solver);
        let claim_id = ClaimRecord::derive_id(&task_id, &solver_addr, &preimage);
        let stx = vcr_tx(
            solver_addr,
            0,
            VcrOp::ClaimSubmit {
                task_id,
                evidence: preimage,
            },
            &solver,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        let stx = vcr_tx(
            addr_of(&verifier),
            0,
            VcrOp::ClaimVerify { claim_id },
            &verifier,
        );
        s.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        assert_eq!(s.points(&solver_addr), 1);
        assert_eq!(s.tasks.get(&task_id).unwrap().status, TaskStatus::Closed);
    }

    #[test]
    fn vcr_activity_changes_state_root() {
        let (mut s, creator, _solver, _verifier) = vcr_state();
        let before = s.state_root();
        let _task_id = create_known_answer_task(&mut s, &creator, b"fib(10)=55");
        assert_ne!(s.state_root(), before);
    }

    #[test]
    fn slash_unbonding_destroys_locked_stake() {
        let (mut s, sender, _pubkey) = bonded_state();
        s.unbond(&sender, Amount(200)).unwrap();
        let r = s.slash_unbonding(&sender, Amount(50)).unwrap();
        assert_eq!(r.state_root, s.state_root());
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.unbonding_stake, Amount(150));
        assert_eq!(rec.bonded_stake, Amount(400));
        // Destroyed: no account, no burn ledger.
        assert_eq!(s.balance(&sender), Amount(400));
        assert_eq!(s.total_burned(), Amount::ZERO);
        // Slashing the remainder clears the maturity epoch.
        s.slash_unbonding(&sender, Amount(150)).unwrap();
        let rec = s.validators.get(&sender).unwrap();
        assert_eq!(rec.unbonding_stake, Amount::ZERO);
        assert_eq!(rec.unbonding_complete_epoch, None);
        assert_eq!(rec.status(), crate::stake::ValidatorStatus::Bonded);
    }

    #[test]
    fn slash_unbonding_rejects_without_locked_stake() {
        let (mut s, sender, _pubkey) = bonded_state();
        // No unbond pending: nothing to slash.
        assert_eq!(
            s.slash_unbonding(&sender, Amount(10)),
            Err(StateError::NoPendingUnbond)
        );
        s.unbond(&sender, Amount(200)).unwrap();
        assert_eq!(
            s.slash_unbonding(&sender, Amount(201)),
            Err(StateError::InsufficientUnbondingStake {
                unbonding: 200,
                needed: 201
            })
        );
        assert_eq!(
            s.slash_unbonding(&sender, Amount::ZERO),
            Err(StateError::InvalidTransaction(ValidationError::ZeroAmount))
        );
        assert_eq!(
            s.slash_unbonding(&addr(0x09), Amount(10)),
            Err(StateError::UnknownValidator)
        );
    }

    // --- slashed_total (Phase 12, ADR-060) -------------------

    #[test]
    fn fresh_state_has_zero_slashed_total() {
        assert_eq!(State::default().slashed_total, Amount::ZERO);
        let s = Genesis::empty(DEV_CHAIN_ID).into_state();
        assert_eq!(s.slashed_total, Amount::ZERO);
        let (s, _, _) = bonded_state();
        assert_eq!(s.slashed_total, Amount::ZERO);
    }

    #[test]
    fn slashing_twice_accumulates_slashed_total() {
        let (mut s, sender, _pubkey) = bonded_state();
        s.slash_validator(&sender, Amount(60)).unwrap();
        assert_eq!(s.slashed_total, Amount(60));
        s.slash_validator(&sender, Amount(40)).unwrap();
        assert_eq!(s.slashed_total, Amount(100));
        // Unbonding slashes feed the SAME cumulative ledger.
        s.unbond(&sender, Amount(200)).unwrap();
        s.slash_unbonding(&sender, Amount(50)).unwrap();
        assert_eq!(s.slashed_total, Amount(150));
        // Destroyed stake still reaches no account and no burn
        // ledger; only the cumulative slash ledger records it.
        assert_eq!(s.total_burned(), Amount::ZERO);
        assert_eq!(s.balance(&sender), Amount(400));
    }

    #[test]
    fn slashed_total_never_decreases() {
        let (mut s, sender, pubkey) = bonded_state();
        s.slash_validator(&sender, Amount(60)).unwrap();
        s.unbond(&sender, Amount(200)).unwrap();
        s.slash_unbonding(&sender, Amount(50)).unwrap();
        assert_eq!(s.slashed_total, Amount(110));
        // Ordinary transitions never move it.
        s.bond(&sender, &pubkey, Amount(100)).unwrap();
        assert_eq!(s.slashed_total, Amount(110));
        // (No second unbond here: one is already pending —
        // `unbond` rejects a second one with UnbondAlreadyPending.)
        s.bond(&sender, &pubkey, Amount(50)).unwrap();
        assert_eq!(s.slashed_total, Amount(110));
        // Failed slashes never move it either.
        let _ = s.slash_validator(&sender, Amount::ZERO);
        let _ = s.slash_validator(&sender, Amount(10_000));
        let _ = s.slash_validator(&addr(0x09), Amount(10));
        let _ = s.slash_unbonding(&sender, Amount(10_000));
        assert_eq!(s.slashed_total, Amount(110));
        // A further successful slash only grows it.
        s.slash_validator(&sender, Amount(10)).unwrap();
        assert_eq!(s.slashed_total, Amount(120));
    }

    #[test]
    fn slashed_total_encode_roundtrip_and_state_root() {
        // No `State::decode` exists in the codebase — state is
        // rebuilt by replaying blocks, never by loading serialized
        // state — so the round-trip reads the field back from its
        // documented position: the 16 bytes before the trailing
        // 64 (the three Phase 12 genesis parameters —
        // `halving_interval_epochs`, `initial_pool_per_epoch`,
        // `epoch_length_blocks`, 8 bytes each — plus the three
        // Phase 13 fields — `transition_height`,
        // `transition_stake_threshold`,
        // `transition_height_threshold`, 8 bytes each — plus the
        // Phase D `issued_total`, 16 bytes, appended after it),
        // big-endian u128 (see `State::encode`).
        let read_slashed = |s: &State| -> u128 {
            let enc = s.encode();
            // Phase D: `issued_total` (16 bytes) is appended
            // after the Phase 13 fields, so the slashed field is
            // now 80..64 bytes from the end.
            let field = &enc[enc.len() - 80..enc.len() - 64];
            u128::from_be_bytes(field.try_into().unwrap())
        };
        // Fresh state: the field is zero.
        let (mut s, sender, _pubkey) = bonded_state();
        assert_eq!(read_slashed(&s), 0);
        // After slashes the field carries the total.
        s.slash_validator(&sender, Amount(60)).unwrap();
        assert_eq!(read_slashed(&s), 60);
        s.unbond(&sender, Amount(200)).unwrap();
        s.slash_unbonding(&sender, Amount(50)).unwrap();
        assert_eq!(read_slashed(&s), 110);
        // The field is fixed-width: encoding length is unchanged
        // by slashing, only the field's bytes change.
        let len_before = s.encode().len();
        s.slash_validator(&sender, Amount(10)).unwrap();
        assert_eq!(s.encode().len(), len_before);
        assert_eq!(read_slashed(&s), 120);
        // The state root commits to it: two states identical
        // except for the slashed amount have different roots.
        let (mut a, sender_a, _) = bonded_state();
        let (mut b, sender_b, _) = bonded_state();
        a.slash_validator(&sender_a, Amount(60)).unwrap();
        b.slash_validator(&sender_b, Amount(61)).unwrap();
        assert_ne!(a.state_root(), b.state_root());
        assert_ne!(a.state_root(), State::default().state_root());
    }

    // --- issued_total (Phase D, W6) -------------------------

    #[test]
    fn issued_total_starts_zero_and_counts_block_rewards() {
        let (mut s, sender, pubkey) = bonded_state();
        assert_eq!(s.issued_total, Amount::ZERO);
        // A zero reward is a no-op: it credits nothing and
        // records nothing (Phase 13).
        assert!(!s
            .credit_block_reward(&sender, &pubkey, Amount::ZERO)
            .unwrap());
        assert_eq!(s.issued_total, Amount::ZERO);
        // Positive rewards are issuance: bonded stake grows by
        // the reward and the ledger grows by exactly the same
        // amount.
        assert!(!s.credit_block_reward(&sender, &pubkey, Amount(5)).unwrap());
        assert_eq!(s.issued_total, Amount(5));
        assert_eq!(s.validators.get(&sender).unwrap().bonded_stake, Amount(605));
        s.credit_block_reward(&sender, &pubkey, Amount(5)).unwrap();
        assert_eq!(s.issued_total, Amount(10));
        // A failed credit (wrong pubkey) records nothing.
        let other = key(0x22).verifying_key().to_bytes();
        assert!(s.credit_block_reward(&sender, &other, Amount(5)).is_err());
        assert_eq!(s.issued_total, Amount(10));
    }

    #[test]
    fn issued_total_counts_settled_point_rewards_not_the_schedule() {
        // One earner holds all of epoch 0's points; advancing to
        // epoch 3 settles epoch 0 (e+3). Epoch 0 is a full PoW
        // epoch at the decided parameters (1,440 blocks, no
        // transition yet), so its point pool is the daily pool
        // minus 5 per PoW block: 14,384 - 7,200 = 7,184 — and
        // that is what is issued, not the scheduled 14,384.
        let (mut s, sender, _) = bonded_state();
        s.epoch_points.insert((0, sender), 10);
        assert_eq!(s.issued_total, Amount::ZERO);
        s.advance_epoch(1, 1).unwrap();
        s.advance_epoch(2, 2).unwrap();
        assert_eq!(s.issued_total, Amount::ZERO);
        s.advance_epoch(3, 3).unwrap();
        assert_eq!(s.issued_total, Amount(7_184));
        assert_eq!(s.balance(&sender), Amount(400 + 7_184));
        // An epoch with no points settles nothing and issues
        // nothing: advancing to epoch 4 settles epoch 1 (empty).
        s.advance_epoch(4, 4).unwrap();
        assert_eq!(s.issued_total, Amount(7_184));
    }

    #[test]
    fn issued_total_encode_roundtrip_and_state_root() {
        // The field is the trailing 16 bytes of the encoding
        // (appended last, Phase D), big-endian u128.
        let read_issued = |s: &State| -> u128 {
            let enc = s.encode();
            let field = &enc[enc.len() - 16..];
            u128::from_be_bytes(field.try_into().unwrap())
        };
        let (mut s, sender, pubkey) = bonded_state();
        assert_eq!(read_issued(&s), 0);
        s.credit_block_reward(&sender, &pubkey, Amount(5)).unwrap();
        assert_eq!(read_issued(&s), 5);
        s.epoch_points.insert((0, sender), 10);
        s.advance_epoch(1, 1).unwrap();
        s.advance_epoch(2, 2).unwrap();
        s.advance_epoch(3, 3).unwrap();
        assert_eq!(read_issued(&s), 5 + 7_184);
        // The field is fixed-width: encoding length is unchanged
        // by issuance, only the field's bytes change.
        let len_before = s.encode().len();
        s.credit_block_reward(&sender, &pubkey, Amount(5)).unwrap();
        assert_eq!(s.encode().len(), len_before);
        assert_eq!(read_issued(&s), 5 + 7_184 + 5);
        // The state root commits to it: two states identical
        // except for the issued amount have different roots.
        let (mut a, sender_a, pubkey_a) = bonded_state();
        let (mut b, sender_b, pubkey_b) = bonded_state();
        a.credit_block_reward(&sender_a, &pubkey_a, Amount(5))
            .unwrap();
        b.credit_block_reward(&sender_b, &pubkey_b, Amount(6))
            .unwrap();
        assert_ne!(a.state_root(), b.state_root());
        assert_ne!(a.state_root(), State::default().state_root());
        // The chain id is NOT encoded (audit fix E-10 keeps it
        // out of the root so fork snapshots rebuild to the
        // same root under a new chain id, ADR-095): the same
        // logical state on another chain encodes identically,
        // while the field itself comes from genesis.
        assert_eq!(s.chain_id, DEV_CHAIN_ID);
        let mut other_chain = s.clone();
        other_chain.chain_id = DEV_CHAIN_ID + 1;
        assert_eq!(s.encode(), other_chain.encode());
        assert_eq!(s.state_root(), other_chain.state_root());
    }

    // --- Bridge (Phase 8) -------------------------------------

    const SRC_CHAIN: u64 = 0x53_49_43_41_53_48_00_01;
    const DST_CHAIN: u64 = 0x53_49_43_41_53_48_00_02;

    /// A funded source chain and a funded destination chain, plus
    /// the keypairs the test drives. The locker holds 1,000 native
    /// on the source chain; the relayer holds 1,000 native on both
    /// chains (it pays the nonce for mint/release transactions).
    /// Each chain also tracks the other's validator set (four
    /// validators, 100 power each, deterministic keys), as a
    /// genesis trust anchor — the state machine's light client
    /// verifies finality proofs against these sets (ADR-055).
    struct BridgeSetup {
        src: State,
        dst: State,
        locker_key: SigningKey,
        locker: Address,
        relayer_key: SigningKey,
        relayer: Address,
        src_keys: Vec<SigningKey>,
        dst_keys: Vec<SigningKey>,
    }

    /// Four deterministic validators, 100 power each: total 400,
    /// quorum 267, so three precommits finalize.
    fn tracked_set_from_keys(
        chain_id: u64,
        as_of_height: u64,
        keys: &[SigningKey],
    ) -> crate::bridge::TrackedValidatorSet {
        let validators = keys
            .iter()
            .map(|k| {
                let pk = k.verifying_key().to_bytes();
                crate::bridge::TrackedValidator {
                    address: Address::from_pubkey(&pk),
                    public_key: pk,
                    power: 100,
                }
            })
            .collect();
        crate::bridge::TrackedValidatorSet::new(chain_id, as_of_height, validators).unwrap()
    }

    /// A finality proof for `header`: precommits from the first
    /// `count` keys, round 0, signed with the core's vote
    /// signing payload.
    fn proof_for_header(
        header: &crate::types::BlockHeader,
        keys: &[SigningKey],
        count: usize,
    ) -> crate::bridge::FinalityProof {
        use ed25519_dalek::Signer;
        let block_hash = header.hash();
        let precommits = keys
            .iter()
            .take(count)
            .map(|k| {
                let pk = k.verifying_key().to_bytes();
                let payload = crate::bridge::vote_signing_payload(
                    header.chain_id,
                    &Address::from_pubkey(&pk),
                    header.height,
                    0,
                    &block_hash,
                );
                crate::bridge::LightPrecommit {
                    voter: Address::from_pubkey(&pk),
                    public_key: pk,
                    signature: k.sign(&payload).to_bytes(),
                }
            })
            .collect();
        crate::bridge::FinalityProof {
            round: 0,
            precommits,
        }
    }

    fn bridge_setup() -> BridgeSetup {
        let locker_key = key(0x21);
        let locker = Address::from_pubkey(&locker_key.verifying_key().to_bytes());
        let relayer_key = key(0x22);
        let relayer = Address::from_pubkey(&relayer_key.verifying_key().to_bytes());
        let mut g_src = Genesis::empty(SRC_CHAIN);
        g_src.initial_balances.insert(locker, Amount(1_000));
        g_src.initial_balances.insert(relayer, Amount(1_000));
        let mut g_dst = Genesis::empty(DST_CHAIN);
        g_dst.initial_balances.insert(relayer, Amount(1_000));
        let src_keys: Vec<SigningKey> = (0xA0u8..0xA4).map(|s| key(s)).collect();
        let dst_keys: Vec<SigningKey> = (0xB0u8..0xB4).map(|s| key(s)).collect();
        let mut src = g_src.into_state();
        let mut dst = g_dst.into_state();
        // Genesis trust anchors (ADR-055): each chain tracks the
        // other's initial validator set, as of height 0.
        dst.bridge
            .tracked_sets
            .insert(SRC_CHAIN, tracked_set_from_keys(SRC_CHAIN, 0, &src_keys));
        src.bridge
            .tracked_sets
            .insert(DST_CHAIN, tracked_set_from_keys(DST_CHAIN, 0, &dst_keys));
        BridgeSetup {
            src,
            dst,
            locker_key,
            locker,
            relayer_key,
            relayer,
            src_keys,
            dst_keys,
        }
    }

    /// Lock `amount` on the source chain and build the certificate
    /// the destination needs: the lock message, the finalized
    /// source block header, the Merkle inclusion proof, the
    /// signed lock transaction, and the block's finality proof
    /// (three precommits from the source validators — the state
    /// machine verifies it in-state against the tracked set,
    /// ADR-055). The lock is finalized by applying a block
    /// containing it (the bridge crate's `SimChain` does this
    /// with real precommits; here the block application is what
    /// the certificate proves).
    fn lock_and_certify(
        setup: &mut BridgeSetup,
        recipient: Address,
        amount: u128,
    ) -> (
        crate::bridge::BridgeMessage,
        crate::types::BlockHeader,
        crate::merkle::MerkleProof,
        SignedTransaction,
        crate::bridge::FinalityProof,
    ) {
        let nonce = setup.src.nonce(&setup.locker);
        let tx = Transaction {
            sender: setup.locker,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: SRC_CHAIN,
                dest_chain_id: DST_CHAIN,
                recipient,
                amount: Amount(amount),
            }),
        };
        let stx = SignedTransaction::sign(SRC_CHAIN, tx, &setup.locker_key);
        let block = build_block(&setup.src, vec![stx.clone()], 1, Hash::zero(), SRC_CHAIN);
        setup
            .src
            .apply_block(
                &block,
                &BlockContext {
                    chain_id: SRC_CHAIN,
                    prev_height: Some(0),
                    prev_hash: Hash::zero(),
                },
            )
            .expect("lock block must apply");
        let message = crate::bridge::BridgeMessage {
            kind: BridgeMessageKind::Lock,
            src_chain_id: SRC_CHAIN,
            dest_chain_id: DST_CHAIN,
            sender: setup.locker,
            sender_nonce: nonce,
            recipient,
            amount: Amount(amount),
            src_height: block.header.height,
            src_tx_hash: stx.hash(),
        };
        let inclusion = crate::merkle::merkle_proof(&[stx.hash()], 0).unwrap();
        let finality = proof_for_header(&block.header, &setup.src_keys, 3);
        (message, block.header.clone(), inclusion, stx, finality)
    }

    /// Submit a mint transaction for `cert` to the destination
    /// chain, signed by the relayer.
    fn mint_on_dst(
        setup: &mut BridgeSetup,
        cert: &(
            crate::bridge::BridgeMessage,
            crate::types::BlockHeader,
            crate::merkle::MerkleProof,
            SignedTransaction,
            crate::bridge::FinalityProof,
        ),
    ) -> Result<Receipt, StateError> {
        let (message, header, inclusion, stx, finality) = cert;
        let tx = Transaction {
            sender: setup.relayer,
            nonce: setup.dst.nonce(&setup.relayer),
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Mint {
                message: message.clone(),
                source_header: header.clone(),
                inclusion: inclusion.clone(),
                source_tx: Box::new(stx.clone()),
                finality: finality.clone(),
            }),
        };
        let signed = SignedTransaction::sign(DST_CHAIN, tx, &setup.relayer_key);
        setup.dst.apply_signed_transaction(&signed, DST_CHAIN)
    }

    /// Burn `amount` of wrapped on the destination chain and build
    /// the certificate the source chain needs for the release.
    fn burn_and_certify(
        setup: &mut BridgeSetup,
        recipient: Address,
        amount: u128,
    ) -> (
        crate::bridge::BridgeMessage,
        crate::types::BlockHeader,
        crate::merkle::MerkleProof,
        SignedTransaction,
        crate::bridge::FinalityProof,
    ) {
        let nonce = setup.dst.nonce(&setup.relayer);
        let tx = Transaction {
            sender: setup.relayer,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Burn {
                src_chain_id: DST_CHAIN,
                dest_chain_id: SRC_CHAIN,
                recipient,
                amount: Amount(amount),
            }),
        };
        let stx = SignedTransaction::sign(DST_CHAIN, tx, &setup.relayer_key);
        let block = build_block(&setup.dst, vec![stx.clone()], 1, Hash::zero(), DST_CHAIN);
        setup
            .dst
            .apply_block(
                &block,
                &BlockContext {
                    chain_id: DST_CHAIN,
                    prev_height: Some(0),
                    prev_hash: Hash::zero(),
                },
            )
            .expect("burn block must apply");
        let message = crate::bridge::BridgeMessage {
            kind: BridgeMessageKind::Burn,
            src_chain_id: DST_CHAIN,
            dest_chain_id: SRC_CHAIN,
            sender: setup.relayer,
            sender_nonce: nonce,
            recipient,
            amount: Amount(amount),
            src_height: block.header.height,
            src_tx_hash: stx.hash(),
        };
        let inclusion = crate::merkle::merkle_proof(&[stx.hash()], 0).unwrap();
        let finality = proof_for_header(&block.header, &setup.dst_keys, 3);
        (message, block.header.clone(), inclusion, stx, finality)
    }

    /// Submit a release transaction for `cert` to the source chain.
    fn release_on_src(
        setup: &mut BridgeSetup,
        cert: &(
            crate::bridge::BridgeMessage,
            crate::types::BlockHeader,
            crate::merkle::MerkleProof,
            SignedTransaction,
            crate::bridge::FinalityProof,
        ),
    ) -> Result<Receipt, StateError> {
        let (message, header, inclusion, stx, finality) = cert;
        let tx = Transaction {
            sender: setup.relayer,
            nonce: setup.src.nonce(&setup.relayer),
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Release {
                message: message.clone(),
                source_header: header.clone(),
                inclusion: inclusion.clone(),
                source_tx: Box::new(stx.clone()),
                finality: finality.clone(),
            }),
        };
        let signed = SignedTransaction::sign(SRC_CHAIN, tx, &setup.relayer_key);
        setup.src.apply_signed_transaction(&signed, SRC_CHAIN)
    }

    #[test]
    fn bridge_lock_debits_native_and_records() {
        let mut setup = bridge_setup();
        let before = setup.src.state_root();
        let receipt = {
            let tx = Transaction {
                sender: setup.locker,
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Bridge(BridgeOp::Lock {
                    src_chain_id: SRC_CHAIN,
                    dest_chain_id: DST_CHAIN,
                    recipient: addr(0x02),
                    amount: Amount(400),
                }),
            };
            let stx = SignedTransaction::sign(SRC_CHAIN, tx, &setup.locker_key);
            setup.src.apply_signed_transaction(&stx, SRC_CHAIN).unwrap()
        };
        assert_eq!(setup.src.balance(&setup.locker), Amount(600));
        assert_eq!(setup.src.bridge.locked_total, Amount(400));
        assert_eq!(setup.src.bridge.locked_cumulative, Amount(400));
        assert_eq!(setup.src.bridge.released_total, Amount(0));
        assert_eq!(setup.src.bridge.locks.len(), 1);
        // The receipt hash IS the message id.
        let id = crate::bridge::BridgeMessage::derive_id(
            BridgeMessageKind::Lock,
            SRC_CHAIN,
            DST_CHAIN,
            &setup.locker,
            0,
            &addr(0x02),
            Amount(400),
        );
        assert_eq!(receipt.tx_hash, id);
        assert!(setup.src.bridge.locks.contains_key(&id));
        assert_ne!(setup.src.state_root(), before);
        assert!(setup.src.check_bridge_invariant().is_ok());
    }

    #[test]
    fn bridge_lock_rejects_insufficient_balance_and_zero() {
        let mut setup = bridge_setup();
        let root = setup.src.state_root();
        let too_much = Transaction {
            sender: setup.locker,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: SRC_CHAIN,
                dest_chain_id: DST_CHAIN,
                recipient: addr(0x02),
                amount: Amount(1_001),
            }),
        };
        assert_eq!(
            setup.src.apply_transaction(&too_much),
            Err(StateError::InsufficientBalance {
                balance: 1_000,
                needed: 1_001
            })
        );
        let zero = Transaction {
            sender: setup.locker,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: SRC_CHAIN,
                dest_chain_id: DST_CHAIN,
                recipient: addr(0x02),
                amount: Amount(0),
            }),
        };
        assert_eq!(
            setup.src.apply_transaction(&zero),
            Err(StateError::InvalidTransaction(ValidationError::ZeroAmount))
        );
        // Both failures left the state untouched.
        assert_eq!(setup.src.state_root(), root);
    }

    #[test]
    fn bridge_mint_end_to_end() {
        let mut setup = bridge_setup();
        let cert = lock_and_certify(&mut setup, addr(0x02), 400);
        assert_eq!(setup.src.bridge.locked_total, Amount(400));
        let receipt = mint_on_dst(&mut setup, &cert).unwrap();
        assert_eq!(receipt.tx_hash, cert.0.id());
        assert_eq!(setup.dst.wrapped_balance(&addr(0x02)), Amount(400));
        assert_eq!(setup.dst.bridge.minted_total, Amount(400));
        assert_eq!(setup.dst.bridge.locked_seen, Amount(400));
        assert!(setup.dst.bridge.processed.contains(&cert.0.id()));
        // Native balances on the destination are untouched: the
        // wrapped is a separate token.
        assert_eq!(setup.dst.balance(&addr(0x02)), Amount(0));
        assert!(setup.dst.check_bridge_invariant().is_ok());
    }

    #[test]
    fn bridge_mint_rejects_replay() {
        let mut setup = bridge_setup();
        let cert = lock_and_certify(&mut setup, addr(0x02), 400);
        mint_on_dst(&mut setup, &cert).unwrap();
        let root = setup.dst.state_root();
        // Same message, fresh relayer nonce: the message-level
        // replay must be rejected, not just the tx-level nonce.
        assert_eq!(
            mint_on_dst(&mut setup, &cert),
            Err(StateError::BridgeMessageAlreadyProcessed { id: cert.0.id() })
        );
        assert_eq!(setup.dst.state_root(), root);
        assert_eq!(setup.dst.bridge.minted_total, Amount(400));
    }

    /// Build a lock certificate at an arbitrary source height
    /// WITHOUT applying anything to the source chain. The
    /// destination state machine verifies only the certificate
    /// (message, header, inclusion, source transaction, finality
    /// proof), so a test of the destination's refusal needs no
    /// source-side block — and a test of staleness needs a
    /// height the source chain never reached in this setup.
    fn lock_cert_at_height(
        setup: &BridgeSetup,
        recipient: Address,
        amount: u128,
        height: u64,
        keys: &[SigningKey],
    ) -> (
        crate::bridge::BridgeMessage,
        crate::types::BlockHeader,
        crate::merkle::MerkleProof,
        SignedTransaction,
        crate::bridge::FinalityProof,
    ) {
        let nonce = setup.src.nonce(&setup.locker);
        let tx = Transaction {
            sender: setup.locker,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: SRC_CHAIN,
                dest_chain_id: DST_CHAIN,
                recipient,
                amount: Amount(amount),
            }),
        };
        let stx = SignedTransaction::sign(SRC_CHAIN, tx, &setup.locker_key);
        let header = crate::types::BlockHeader {
            protocol_version: crate::PROTOCOL_VERSION,
            chain_id: SRC_CHAIN,
            height,
            prev_hash: Hash::zero(),
            tx_root: crate::merkle::merkle_root(&[stx.hash()]),
            state_root: Hash([0x03; 32]),
            timestamp: 1_800_000_000 + height,
            proposer: Address::from_pubkey(&keys[0].verifying_key().to_bytes()),
            proposer_pubkey: keys[0].verifying_key().to_bytes(),
            nonce: 0,
            target: [0xFF; 32],
        };
        let message = crate::bridge::BridgeMessage {
            kind: BridgeMessageKind::Lock,
            src_chain_id: SRC_CHAIN,
            dest_chain_id: DST_CHAIN,
            sender: setup.locker,
            sender_nonce: nonce,
            recipient,
            amount: Amount(amount),
            src_height: height,
            src_tx_hash: stx.hash(),
        };
        let inclusion = crate::merkle::merkle_proof(&[stx.hash()], 0).unwrap();
        let finality = proof_for_header(&header, keys, 3);
        (message, header, inclusion, stx, finality)
    }

    /// A source header at `height`, for set-update tests: the
    /// state machine verifies the header's finality proof, not
    /// the header's contents, so the tx/state roots are
    /// placeholders here.
    fn update_header(chain_id: u64, height: u64) -> crate::types::BlockHeader {
        crate::types::BlockHeader {
            protocol_version: crate::PROTOCOL_VERSION,
            chain_id,
            height,
            prev_hash: Hash::zero(),
            tx_root: Hash([0x02; 32]),
            state_root: Hash([0x03; 32]),
            timestamp: 1_800_000_000 + height,
            proposer: addr(0x09),
            proposer_pubkey: [0u8; 32],
            nonce: 0,
            target: [0xFF; 32],
        }
    }

    /// Submit a set-update transaction to the destination chain,
    /// signed by the relayer. The set attestation (audit fix
    /// E-09) is signed by the source chain's current keys —
    /// the tracked set handing over to `new_set` — as a real
    /// rotation would produce it.
    fn submit_set_update_on_dst(
        setup: &mut BridgeSetup,
        src_chain_id: u64,
        new_set: crate::bridge::TrackedValidatorSet,
        header: crate::types::BlockHeader,
        finality: crate::bridge::FinalityProof,
    ) -> Result<Receipt, StateError> {
        let set_attestation = crate::bridge::SetUpdateAttestation::sign(
            src_chain_id,
            &header,
            &new_set,
            &setup.src_keys,
        );
        let tx = Transaction {
            sender: setup.relayer,
            nonce: setup.dst.nonce(&setup.relayer),
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::SetUpdate {
                src_chain_id,
                new_set,
                header,
                finality,
                set_attestation,
            }),
        };
        let signed = SignedTransaction::sign(DST_CHAIN, tx, &setup.relayer_key);
        setup.dst.apply_signed_transaction(&signed, DST_CHAIN)
    }

    #[test]
    fn bridge_mint_rejects_unfinalized_block_in_state() {
        // THE key Q-20 test: a mint submitted DIRECTLY to the
        // state machine — no orchestrator, no relayer, no
        // `BridgePair` anywhere in the path — for a lock whose
        // source block never finalized. The certificate is real
        // in every other respect (signed lock, inclusion proof,
        // matching fields); only the finality proof is short.
        let mut setup = bridge_setup();
        let cert = lock_and_certify(&mut setup, addr(0x02), 400);
        let root = setup.dst.state_root();
        // (a) No precommits at all.
        let (message, header, inclusion, stx, _) = &cert;
        let empty = (
            message.clone(),
            header.clone(),
            inclusion.clone(),
            stx.clone(),
            crate::bridge::FinalityProof::default(),
        );
        assert_eq!(
            mint_on_dst(&mut setup, &empty),
            Err(StateError::BridgeFinalityProofInvalid(
                "finality proof is empty"
            ))
        );
        // (b) Two valid precommits: real signatures, but below
        // the 267 quorum of 400 — the block never finalized.
        let short = proof_for_header(header, &setup.src_keys, 2);
        let short_cert = (
            message.clone(),
            header.clone(),
            inclusion.clone(),
            stx.clone(),
            short,
        );
        assert_eq!(
            mint_on_dst(&mut setup, &short_cert),
            Err(StateError::BridgeFinalityProofInvalid(
                "precommit power does not reach quorum"
            ))
        );
        // Nothing minted, state untouched, and the full-proof
        // certificate still mints afterwards.
        assert_eq!(setup.dst.state_root(), root);
        assert_eq!(setup.dst.bridge.minted_total, Amount(0));
        mint_on_dst(&mut setup, &cert).expect("finalized mint applies");
        assert_eq!(setup.dst.bridge.minted_total, Amount(400));
    }

    #[test]
    fn bridge_mint_rejects_forged_finality_proof_in_state() {
        // A finality proof for a DIFFERENT header (height 2)
        // presented for the height-1 lock block: the vote binds
        // the block hash, so the signatures do not verify for
        // this header.
        let mut setup = bridge_setup();
        let cert = lock_and_certify(&mut setup, addr(0x02), 400);
        let (message, header, inclusion, stx, _) = cert;
        let other_header = update_header(SRC_CHAIN, 2);
        let forged = proof_for_header(&other_header, &setup.src_keys, 3);
        let forged_cert = (message, header, inclusion, stx, forged);
        assert_eq!(
            mint_on_dst(&mut setup, &forged_cert),
            Err(StateError::BridgeFinalityProofInvalid(
                "a precommit signature does not verify"
            ))
        );
        assert_eq!(setup.dst.bridge.minted_total, Amount(0));
    }

    #[test]
    fn bridge_mint_rejects_stale_validator_set_in_state() {
        // A lock that finalizes 101 source heights after the
        // tracked set's as-of height (0): the set is stale, so
        // the mint is refused even though the finality proof is
        // valid — fail-closed.
        let mut setup = bridge_setup();
        let cert = lock_cert_at_height(&setup, addr(0x02), 400, 101, &setup.src_keys);
        assert_eq!(
            mint_on_dst(&mut setup, &cert),
            Err(StateError::BridgeStaleValidatorSet {
                chain_id: SRC_CHAIN,
                as_of_height: 0,
                header_height: 101,
                max_age: crate::bridge::BRIDGE_SET_MAX_AGE_HEIGHTS,
            })
        );
        assert_eq!(setup.dst.bridge.minted_total, Amount(0));
        // Refresh the set with a set update attested by the old
        // set at height 101 (same validators, newer as-of), and
        // the same mint now applies.
        let refreshed = tracked_set_from_keys(SRC_CHAIN, 101, &setup.src_keys);
        let update_proof = proof_for_header(&cert.1, &setup.src_keys, 3);
        submit_set_update_on_dst(
            &mut setup,
            SRC_CHAIN,
            refreshed,
            cert.1.clone(),
            update_proof,
        )
        .expect("refreshing set update applies");
        assert_eq!(setup.dst.bridge.tracked_sets[&SRC_CHAIN].as_of_height, 101);
        mint_on_dst(&mut setup, &cert).expect("mint applies after refresh");
        assert_eq!(setup.dst.bridge.minted_total, Amount(400));
    }

    #[test]
    fn bridge_set_update_advances_tracked_set_and_rotates() {
        // Rotate the source validators (new keys 0xC0..0xC3) and
        // teach the destination the new set through a set update
        // proven by the OLD set over the height-5 header.
        let mut setup = bridge_setup();
        let new_keys: Vec<SigningKey> = (0xC0u8..0xC4).map(|s| key(s)).collect();
        let new_set = tracked_set_from_keys(SRC_CHAIN, 5, &new_keys);
        let header = update_header(SRC_CHAIN, 5);
        let proof = proof_for_header(&header, &setup.src_keys, 3);
        submit_set_update_on_dst(&mut setup, SRC_CHAIN, new_set.clone(), header, proof)
            .expect("set update applies");
        assert_eq!(setup.dst.bridge.tracked_sets[&SRC_CHAIN], new_set);
        // A lock finalized by the NEW set at height 6 mints.
        let cert = lock_cert_at_height(&setup, addr(0x02), 400, 6, &new_keys);
        mint_on_dst(&mut setup, &cert).expect("mint under the new set applies");
        assert_eq!(setup.dst.bridge.minted_total, Amount(400));
        // The same lock certified by the OLD set does not: the
        // old validators are no longer members of the tracked set.
        let mut setup2 = bridge_setup();
        let new_set2 = tracked_set_from_keys(SRC_CHAIN, 5, &new_keys);
        let header2 = update_header(SRC_CHAIN, 5);
        let proof2 = proof_for_header(&header2, &setup2.src_keys, 3);
        submit_set_update_on_dst(&mut setup2, SRC_CHAIN, new_set2, header2, proof2)
            .expect("set update applies");
        let old_cert = lock_cert_at_height(&setup2, addr(0x02), 400, 6, &setup2.src_keys);
        assert_eq!(
            mint_on_dst(&mut setup2, &old_cert),
            Err(StateError::BridgeFinalityProofInvalid(
                "a precommit comes from outside the tracked validator set"
            ))
        );
        assert_eq!(setup2.dst.bridge.minted_total, Amount(0));
    }

    #[test]
    fn bridge_set_update_rejects_bad_updates() {
        let mut setup = bridge_setup();
        let before = setup.dst.bridge.tracked_sets[&SRC_CHAIN].clone();
        // (a) No quorum: two valid precommits cannot finalize
        // the attesting header.
        let header = update_header(SRC_CHAIN, 5);
        let new_set = tracked_set_from_keys(SRC_CHAIN, 5, &setup.src_keys);
        let short = proof_for_header(&header, &setup.src_keys, 2);
        assert_eq!(
            submit_set_update_on_dst(
                &mut setup,
                SRC_CHAIN,
                new_set.clone(),
                header.clone(),
                short
            ),
            Err(StateError::BridgeFinalityProofInvalid(
                "precommit power does not reach quorum"
            ))
        );
        // (b) Proof for a different header.
        let other = update_header(SRC_CHAIN, 6);
        let forged = proof_for_header(&other, &setup.src_keys, 3);
        assert_eq!(
            submit_set_update_on_dst(
                &mut setup,
                SRC_CHAIN,
                new_set.clone(),
                header.clone(),
                forged
            ),
            Err(StateError::BridgeFinalityProofInvalid(
                "a precommit signature does not verify"
            ))
        );
        // (c) The update does not advance the tracked set
        // (as-of 0, same as the tracked set).
        let stale_header = update_header(SRC_CHAIN, 0);
        let stale_set = tracked_set_from_keys(SRC_CHAIN, 0, &setup.src_keys);
        let stale_proof = proof_for_header(&stale_header, &setup.src_keys, 3);
        assert_eq!(
            submit_set_update_on_dst(&mut setup, SRC_CHAIN, stale_set, stale_header, stale_proof),
            Err(StateError::BridgeSetUpdateInvalid(
                "set update does not advance the tracked set"
            ))
        );
        // (d) No set is tracked for this chain at all: the first
        // set is a genesis anchor, never a transaction.
        let unknown_header = update_header(999, 5);
        let unknown_set = tracked_set_from_keys(999, 5, &setup.src_keys);
        let unknown_proof = proof_for_header(&unknown_header, &setup.src_keys, 3);
        assert_eq!(
            submit_set_update_on_dst(&mut setup, 999, unknown_set, unknown_header, unknown_proof),
            Err(StateError::BridgeNoTrackedValidatorSet { chain_id: 999 })
        );
        // Every failure left the tracked set untouched.
        assert_eq!(setup.dst.bridge.tracked_sets[&SRC_CHAIN], before);
    }

    #[test]
    fn bridge_mint_rejects_unknown_source_chain_in_state() {
        // A certificate for a chain this chain tracks no set
        // for: real in every other respect (signed lock,
        // inclusion, matching fields), refused at the tracked-set
        // lookup.
        let mut setup = bridge_setup();
        let unknown_chain = 999u64;
        let nonce = setup.src.nonce(&setup.locker);
        let tx = Transaction {
            sender: setup.locker,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: unknown_chain,
                dest_chain_id: DST_CHAIN,
                recipient: addr(0x02),
                amount: Amount(400),
            }),
        };
        let stx = SignedTransaction::sign(unknown_chain, tx, &setup.locker_key);
        let header = crate::types::BlockHeader {
            protocol_version: crate::PROTOCOL_VERSION,
            chain_id: unknown_chain,
            height: 1,
            prev_hash: Hash::zero(),
            tx_root: crate::merkle::merkle_root(&[stx.hash()]),
            state_root: Hash([0x03; 32]),
            timestamp: 1_800_000_001,
            proposer: addr(0x09),
            proposer_pubkey: [0u8; 32],
            nonce: 0,
            target: [0xFF; 32],
        };
        let message = crate::bridge::BridgeMessage {
            kind: BridgeMessageKind::Lock,
            src_chain_id: unknown_chain,
            dest_chain_id: DST_CHAIN,
            sender: setup.locker,
            sender_nonce: nonce,
            recipient: addr(0x02),
            amount: Amount(400),
            src_height: 1,
            src_tx_hash: stx.hash(),
        };
        let inclusion = crate::merkle::merkle_proof(&[stx.hash()], 0).unwrap();
        let finality = proof_for_header(&header, &setup.src_keys, 3);
        let cert = (message, header, inclusion, stx, finality);
        assert_eq!(
            mint_on_dst(&mut setup, &cert),
            Err(StateError::BridgeNoTrackedValidatorSet {
                chain_id: unknown_chain
            })
        );
        assert_eq!(setup.dst.bridge.minted_total, Amount(0));
    }

    #[test]
    fn bridge_mint_rejects_forged_amount() {
        let mut setup = bridge_setup();
        let (mut message, header, inclusion, stx, finality) =
            lock_and_certify(&mut setup, addr(0x02), 400);
        // Forge: claim the lock was 900, not 400. The certificate
        // binds the message to the signed lock transaction, whose
        // amount is 400 — the forgery must fail.
        message.amount = Amount(900);
        let tx = Transaction {
            sender: setup.relayer,
            nonce: setup.dst.nonce(&setup.relayer),
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Mint {
                message,
                source_header: header,
                inclusion,
                source_tx: Box::new(stx),
                finality,
            }),
        };
        let signed = SignedTransaction::sign(DST_CHAIN, tx, &setup.relayer_key);
        assert_eq!(
            setup.dst.apply_signed_transaction(&signed, DST_CHAIN),
            Err(StateError::BridgeCertificateMismatch(
                "source transaction is not the lock/burn the message describes"
            ))
        );
        assert_eq!(setup.dst.bridge.minted_total, Amount(0));
    }

    #[test]
    fn bridge_mint_rejects_bad_inclusion_proof() {
        let mut setup = bridge_setup();
        let (message, header, mut inclusion, stx, finality) =
            lock_and_certify(&mut setup, addr(0x02), 400);
        // Tamper with the proof: a single-leaf tree has no
        // siblings, so swap in a bogus sibling.
        inclusion.siblings.push((Hash([0xEE; 32]), false));
        let tx = Transaction {
            sender: setup.relayer,
            nonce: setup.dst.nonce(&setup.relayer),
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Mint {
                message,
                source_header: header,
                inclusion,
                source_tx: Box::new(stx),
                finality,
            }),
        };
        let signed = SignedTransaction::sign(DST_CHAIN, tx, &setup.relayer_key);
        assert_eq!(
            setup.dst.apply_signed_transaction(&signed, DST_CHAIN),
            Err(StateError::BridgeInclusionProofInvalid)
        );
        assert_eq!(setup.dst.bridge.minted_total, Amount(0));
    }

    #[test]
    fn bridge_mint_rejects_wrong_source_chain() {
        let mut setup = bridge_setup();
        let (message, mut header, inclusion, stx, finality) =
            lock_and_certify(&mut setup, addr(0x02), 400);
        // The header claims a different chain than the message.
        header.chain_id = DST_CHAIN;
        let tx = Transaction {
            sender: setup.relayer,
            nonce: setup.dst.nonce(&setup.relayer),
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Mint {
                message,
                source_header: header,
                inclusion,
                source_tx: Box::new(stx),
                finality,
            }),
        };
        let signed = SignedTransaction::sign(DST_CHAIN, tx, &setup.relayer_key);
        assert_eq!(
            setup.dst.apply_signed_transaction(&signed, DST_CHAIN),
            Err(StateError::BridgeCertificateMismatch(
                "source header is for a different chain than the message"
            ))
        );
    }

    #[test]
    fn bridge_burn_and_release_end_to_end() {
        let mut setup = bridge_setup();
        // Mint the wrapped to the relayer, so the relayer (the
        // burn helper's sender) holds it.
        let relayer = setup.relayer;
        let cert = lock_and_certify(&mut setup, relayer, 400);
        mint_on_dst(&mut setup, &cert).unwrap();
        assert_eq!(setup.dst.wrapped_balance(&setup.relayer), Amount(400));
        let locker = setup.locker;
        let burn_cert = burn_and_certify(&mut setup, locker, 250);
        assert_eq!(setup.dst.wrapped_balance(&setup.relayer), Amount(150));
        assert_eq!(setup.dst.bridge.minted_total, Amount(150));
        // Native burn ledgers are untouched by a wrapped burn:
        // bridge burn is never mining burn.
        assert_eq!(setup.dst.burns.bridge, Amount(0));
        assert_eq!(setup.dst.burns.mining, Amount(0));
        let receipt = release_on_src(&mut setup, &burn_cert).unwrap();
        assert_eq!(receipt.tx_hash, burn_cert.0.id());
        // The locker gets its native back on the source chain.
        assert_eq!(setup.src.balance(&setup.locker), Amount(600 + 250));
        assert_eq!(setup.src.bridge.locked_total, Amount(150));
        assert_eq!(setup.src.bridge.released_total, Amount(250));
        assert!(setup.src.check_bridge_invariant().is_ok());
        assert!(setup.dst.check_bridge_invariant().is_ok());
    }

    #[test]
    fn bridge_burn_rejects_insufficient_wrapped() {
        let mut setup = bridge_setup();
        let relayer = setup.relayer;
        let cert = lock_and_certify(&mut setup, relayer, 400);
        mint_on_dst(&mut setup, &cert).unwrap();
        let tx = Transaction {
            sender: setup.relayer,
            nonce: setup.dst.nonce(&setup.relayer),
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Burn {
                src_chain_id: DST_CHAIN,
                dest_chain_id: SRC_CHAIN,
                recipient: setup.locker,
                amount: Amount(401),
            }),
        };
        let signed = SignedTransaction::sign(DST_CHAIN, tx, &setup.relayer_key);
        assert_eq!(
            setup.dst.apply_signed_transaction(&signed, DST_CHAIN),
            Err(StateError::BridgeInsufficientWrapped {
                balance: 400,
                needed: 401
            })
        );
    }

    #[test]
    fn bridge_release_rejects_replay() {
        let mut setup = bridge_setup();
        let relayer = setup.relayer;
        let locker = setup.locker;
        let cert = lock_and_certify(&mut setup, relayer, 400);
        mint_on_dst(&mut setup, &cert).unwrap();
        let burn_cert = burn_and_certify(&mut setup, locker, 400);
        release_on_src(&mut setup, &burn_cert).unwrap();
        let root = setup.src.state_root();
        assert_eq!(
            release_on_src(&mut setup, &burn_cert),
            Err(StateError::BridgeMessageAlreadyProcessed {
                id: burn_cert.0.id()
            })
        );
        assert_eq!(setup.src.state_root(), root);
        assert_eq!(setup.src.balance(&setup.locker), Amount(600 + 400));
    }

    #[test]
    fn bridge_release_rejects_exceeding_locked() {
        // A genuine burn on the destination chain, but the source
        // chain it targets locked less than the burn asks to
        // release. The aggregate supply check must refuse: the
        // release cannot exceed what this chain ever locked.
        let mut setup = bridge_setup();
        let relayer = setup.relayer;
        let locker = setup.locker;
        let cert = lock_and_certify(&mut setup, relayer, 400);
        mint_on_dst(&mut setup, &cert).unwrap();
        let burn_cert = burn_and_certify(&mut setup, locker, 400);
        // Shrink the source chain's locked history: pretend only
        // 100 was ever locked (white-box: the release check reads
        // locked_cumulative, and the certificate is genuine).
        setup.src.bridge.locked_cumulative = Amount(100);
        setup.src.bridge.locked_total = Amount(100);
        assert_eq!(
            release_on_src(&mut setup, &burn_cert),
            Err(StateError::BridgeReleaseExceedsLocked {
                released_total: 0,
                locked_cumulative: 100,
                amount: 400
            })
        );
    }

    #[test]
    fn bridge_state_root_commits_to_ledger() {
        // Two states that lock the same amount for the same
        // recipient have the same root; a different amount gives
        // a different root. The bridge ledger is part of the
        // committed state.
        let mut a = bridge_setup();
        let mut b = bridge_setup();
        lock_and_certify(&mut a, addr(0x02), 400);
        lock_and_certify(&mut b, addr(0x02), 400);
        assert_eq!(a.src.state_root(), b.src.state_root());
        let mut c = bridge_setup();
        lock_and_certify(&mut c, addr(0x02), 401);
        assert_ne!(a.src.state_root(), c.src.state_root());
    }

    #[test]
    fn block_reward_credits_bonded_and_activates_validator() {
        // Phase 12 (ADR-064): a PoW block reward is bonded,
        // never spendable.
        let k = key(0x11);
        let pubkey = k.verifying_key().to_bytes();
        let miner = Address::from_pubkey(&pubkey);
        let mut s = State::default();
        // First credit below the minimum bond: not a validator.
        assert_eq!(
            s.credit_block_reward(&miner, &pubkey, Amount(600)).unwrap(),
            false
        );
        assert_eq!(s.balance(&miner), Amount(0));
        assert_eq!(s.total_bonded_stake(), Amount(600));
        // Crossing the minimum bond (1,000) activates.
        assert_eq!(
            s.credit_block_reward(&miner, &pubkey, Amount(400)).unwrap(),
            true
        );
        assert_eq!(s.total_bonded_stake(), Amount(1_000));
        // Already a validator: a further credit does not
        // re-report activation.
        assert_eq!(
            s.credit_block_reward(&miner, &pubkey, Amount(100)).unwrap(),
            false
        );
        // Zero reward: no-op.
        assert_eq!(
            s.credit_block_reward(&miner, &pubkey, Amount(0)).unwrap(),
            false
        );
        // Wrong pubkey for the address: rejected.
        let other = key(0x22).verifying_key().to_bytes();
        assert_eq!(
            s.credit_block_reward(&miner, &other, Amount(1)),
            Err(StateError::PubkeyAddressMismatch)
        );
    }

    #[test]
    fn point_rewards_settle_to_spendable_at_epoch_plus_three() {
        // Phase 12 (ADR-066/076/082): epoch 0's pool over 5
        // points settles when the chain reaches epoch 3.
        // Phase 13 (ADR-089): the chain is still in PoW mode
        // (no transition), so the epoch is fully PoW: the point
        // pool is 14,384 - 5 x 1,440 = 7,184, not the full
        // 14,384 - the other 7,200 went to miners as bonded
        // block rewards.
        let mut s = funded_state();
        let a1 = addr(0x01);
        let a2 = addr(0x02);
        s.epoch_points.insert((0, a1), 3);
        s.epoch_points.insert((0, a2), 2);
        // Epochs 1 and 2: inside the dispute window, nothing
        // settles yet.
        s.advance_epoch(1, 100).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000));
        s.advance_epoch(2, 200).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000));
        assert_eq!(s.balance(&a2), Amount(500));
        // Epoch 3: epoch 0 settles. Floor shares 4,310 / 2,873,
        // leftover 1 to the lowest address (a1): 4,311 / 2,873.
        s.advance_epoch(3, 300).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 4_311));
        assert_eq!(s.balance(&a2), Amount(500 + 2_873));
        // Advancing further does not re-settle epoch 0.
        s.advance_epoch(4, 400).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 4_311));
    }

    #[test]
    fn genesis_emission_params_drive_settlement_pool() {
        // Phase 12 (ADR-070/071): a genesis with a short halving
        // interval settles its own pool — the interval is a
        // state parameter, not a hardcoded constant.
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.halving_interval_epochs = 2;
        g.initial_balances.insert(addr(0x01), Amount(1_000));
        let mut s = g.into_state();
        assert_eq!(s.halving_interval_epochs, 2);
        assert_eq!(s.initial_pool_per_epoch, 14_384);
        let a1 = addr(0x01);
        // Epoch 0, era 0 (0/2): daily pool 14,384, settles at
        // epoch 3. Phase 13 (ADR-089): the chain is still PoW,
        // so the point pool is 14,384 - 5 x 1,440 = 7,184.
        s.epoch_points.insert((0, a1), 1);
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        s.advance_epoch(3, 300).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 7_184));
        // The chain transitions at height 0 (simulated by
        // latching the field directly): later epochs are fully
        // PoS, so their point pools are the whole daily pool
        // and the halving below is measured without the split.
        s.transition_height = Some(0);
        // Epoch 2, era 1 (2/2): pool halved to 7,192, settles
        // at epoch 5.
        s.epoch_points.insert((2, a1), 1);
        s.advance_epoch(4, 400).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 7_184));
        s.advance_epoch(5, 500).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 7_184 + 7_192));
    }

    #[test]
    fn block_at_epoch_boundary_applies_with_advanced_epoch() {
        // Phase 12 (ADR-088): the proposer and the validators
        // must agree on the state root at an epoch boundary.
        // With a 20-block epoch, a block at height 20 is in
        // epoch 1. Both the builder and `apply_block` advance
        // the state to epoch 1 first, so the block applies and
        // the state ends at epoch 1. (The Phase 12 testnet found
        // the split: the proposer had not advanced, the
        // validators had, and height 20 failed with
        // WrongStateRoot on all four nodes.)
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.epoch_length_blocks = 20;
        g.initial_balances.insert(addr(0x01), Amount(1_000));
        let mut s = g.into_state();
        assert_eq!(s.current_epoch, 0);
        let block = build_block(&s, vec![], 20, Hash::zero(), DEV_CHAIN_ID);
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: Some(19),
            prev_hash: Hash::zero(),
        };
        let r = s.apply_block(&block, &ctx).unwrap();
        assert_eq!(r.state_root, s.state_root());
        assert_eq!(s.current_epoch, 1);
    }

    #[test]
    fn block_without_epoch_advance_is_rejected_at_the_boundary() {
        // The negative half of the same rule: a header whose
        // state root was computed WITHOUT advancing to the
        // block's epoch does not apply — `apply_block` advances
        // first, computes a different root, and rejects the
        // block. This is what the Phase 12 testnet hit at height
        // 20 before the fix.
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.epoch_length_blocks = 20;
        g.initial_balances.insert(addr(0x01), Amount(1_000));
        let s = g.into_state();
        let block = Block {
            header: crate::types::BlockHeader {
                protocol_version: crate::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 20,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[]),
                state_root: s.state_root(),
                timestamp: 1_800_000_020,
                proposer: Address::from_pubkey(&key(0x09).verifying_key().to_bytes()),
                proposer_pubkey: key(0x09).verifying_key().to_bytes(),
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: Some(19),
            prev_hash: Hash::zero(),
        };
        let mut s2 = s;
        assert!(matches!(
            s2.apply_block(&block, &ctx),
            Err(BlockError::WrongStateRoot { .. })
        ));
        // The rejection is atomic: the epoch did not advance.
        assert_eq!(s2.current_epoch, 0);
    }

    #[test]
    fn transition_fires_by_stake_or_height_at_the_boundary_and_latches() {
        // Phase 13 (ADR-063/080): S = 100,000, H = 43,200 by
        // default; whichever comes first fires the transition.
        let mut s = State::default();
        assert_eq!(s.transition_stake_threshold, 100_000);
        assert_eq!(s.transition_height_threshold, 43_200);
        assert_eq!(s.transition_height, None);
        // Zero bonded: no fire below H, fire exactly at H.
        assert!(!s.transition_fires_at(0));
        assert!(!s.transition_fires_at(43_199));
        assert!(s.transition_fires_at(43_200));
        // By stake: one below S does not fire; exactly S does.
        let k = key(0x09);
        let pubkey = k.verifying_key().to_bytes();
        let miner = Address::from_pubkey(&pubkey);
        s.credit_block_reward(&miner, &pubkey, Amount(99_999))
            .unwrap();
        assert!(!s.transition_fires_at(0));
        s.credit_block_reward(&miner, &pubkey, Amount(1)).unwrap();
        assert_eq!(s.total_bonded_stake(), Amount(100_000));
        assert!(s.transition_fires_at(0));
        // Evaluation latches at the evaluated height...
        assert!(s.evaluate_transition_for_height(7));
        assert_eq!(s.transition_height, Some(7));
        // ...and stays latched even if bonded falls below S.
        s.unbond(&miner, Amount(100_000)).unwrap();
        assert_eq!(s.total_bonded_stake(), Amount(0));
        assert_eq!(s.transition_height, Some(7));
        assert!(!s.transition_fires_at(100));
        // Heights >= 7 are PoS (reward 0); earlier ones PoW (5).
        assert_eq!(s.block_reward_for_height(6), 5);
        assert_eq!(s.block_reward_for_height(7), 0);
        assert_eq!(s.block_reward_for_height(100), 0);
        // `evaluate_transition_for_height` returns true iff the
        // height is PoS AFTER the evaluation.
        assert!(s.evaluate_transition_for_height(100));
        assert!(!s.evaluate_transition_for_height(6));
        assert_eq!(s.transition_height, Some(7));
    }

    #[test]
    fn transition_thresholds_come_from_genesis() {
        // Phase 13: S and H are genesis parameters (plumbed
        // GenesisParams -> core Genesis -> State), not
        // constants in the state machine.
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.transition_stake_threshold = 100;
        g.transition_height_threshold = 200;
        let mut s = g.into_state();
        assert_eq!(s.transition_stake_threshold, 100);
        assert_eq!(s.transition_height_threshold, 200);
        assert!(!s.transition_fires_at(199));
        assert!(s.transition_fires_at(200));
        let k = key(0x09);
        let pubkey = k.verifying_key().to_bytes();
        let miner = Address::from_pubkey(&pubkey);
        s.credit_block_reward(&miner, &pubkey, Amount(99)).unwrap();
        assert!(!s.transition_fires_at(0));
        s.credit_block_reward(&miner, &pubkey, Amount(1)).unwrap();
        assert!(s.transition_fires_at(0));
    }

    #[test]
    fn crossing_block_is_the_last_pow_block() {
        // Phase 13 (contract §1): the transition is evaluated
        // from the PRE-block state. A miner pre-credited to
        // 99,995 bonded earns 5 in block 0, reaching exactly S
        // — but block 0 is still PoW; the transition fires at
        // height 1, the first PoS block, which earns nothing.
        let k = key(0x09);
        let pubkey = k.verifying_key().to_bytes();
        let miner = Address::from_pubkey(&pubkey);
        let mut s = State::default();
        s.credit_block_reward(&miner, &pubkey, Amount(99_995))
            .unwrap();
        let ctx0 = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };
        let b0 = build_block(&s, vec![], 0, Hash::zero(), DEV_CHAIN_ID);
        assert_eq!(b0.header.proposer, miner);
        s.apply_block(&b0, &ctx0).unwrap();
        assert_eq!(s.transition_height, None);
        assert_eq!(s.total_bonded_stake(), Amount(100_000));
        let ctx1 = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: Some(0),
            prev_hash: b0.hash(),
        };
        let b1 = build_block(&s, vec![], 1, b0.hash(), DEV_CHAIN_ID);
        s.apply_block(&b1, &ctx1).unwrap();
        assert_eq!(s.transition_height, Some(1));
        assert_eq!(s.total_bonded_stake(), Amount(100_000));
        // Later heights stay PoS and earn no reward.
        let ctx2 = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: Some(1),
            prev_hash: b1.hash(),
        };
        let b2 = build_block(&s, vec![], 2, b1.hash(), DEV_CHAIN_ID);
        s.apply_block(&b2, &ctx2).unwrap();
        assert_eq!(s.transition_height, Some(1));
        assert_eq!(s.total_bonded_stake(), Amount(100_000));
    }

    #[test]
    fn apply_block_credits_first_reward_to_a_new_validator_record() {
        // Phase 13 (ADR-089): a fresh miner's first PoW block
        // creates the validator record with the header's pubkey
        // and bonds the 5 — never to the spendable balance.
        let k = key(0x09);
        let pubkey = k.verifying_key().to_bytes();
        let miner = Address::from_pubkey(&pubkey);
        let mut s = State::default();
        assert!(!s.validators.contains_key(&miner));
        let b0 = build_block(&s, vec![], 0, Hash::zero(), DEV_CHAIN_ID);
        s.apply_block(
            &b0,
            &BlockContext {
                chain_id: DEV_CHAIN_ID,
                prev_height: None,
                prev_hash: Hash::zero(),
            },
        )
        .unwrap();
        let rec = s.validators.get(&miner).expect("record created");
        assert_eq!(rec.pubkey, pubkey);
        assert_eq!(rec.bonded_stake, Amount(5));
        assert_eq!(s.balance(&miner), Amount(0));
        // Crossing the minimum bond (1,000) via blocks: a miner
        // pre-credited to 995 becomes a validator on the next
        // block's reward.
        let mut s = State::default();
        s.credit_block_reward(&miner, &pubkey, Amount(995)).unwrap();
        assert!(!crate::payout::is_active_validator(995));
        let b0 = build_block(&s, vec![], 0, Hash::zero(), DEV_CHAIN_ID);
        s.apply_block(
            &b0,
            &BlockContext {
                chain_id: DEV_CHAIN_ID,
                prev_height: None,
                prev_hash: Hash::zero(),
            },
        )
        .unwrap();
        assert_eq!(
            s.validators.get(&miner).unwrap().bonded_stake,
            Amount(1_000)
        );
        assert!(crate::payout::is_active_validator(
            s.validators.get(&miner).unwrap().bonded_stake.0
        ));
    }

    #[test]
    fn apply_block_rejects_a_reward_with_a_mismatched_pubkey() {
        // The header pubkey must derive to the proposer, or the
        // reward credit — and the whole block — is rejected.
        let k = key(0x09);
        let pubkey = k.verifying_key().to_bytes();
        let miner = Address::from_pubkey(&pubkey);
        let mut s = State::default();
        let mut b0 = build_block(&s, vec![], 0, Hash::zero(), DEV_CHAIN_ID);
        b0.header.proposer_pubkey = [0x22; 32];
        assert_eq!(
            s.apply_block(
                &b0,
                &BlockContext {
                    chain_id: DEV_CHAIN_ID,
                    prev_height: None,
                    prev_hash: Hash::zero(),
                },
            ),
            Err(BlockError::BlockReward(StateError::PubkeyAddressMismatch))
        );
        // Atomic: the state is untouched.
        assert_eq!(s.transition_height, None);
        assert!(!s.validators.contains_key(&miner));
    }

    #[test]
    fn pos_block_with_a_zero_pubkey_applies_and_pays_no_reward() {
        // Phase 13: a PoS block credits 0, and the zero credit
        // is an unconditional no-op — it does not check the
        // header pubkey, so a BFT/PoS block with a zero pubkey
        // applies.
        let mut s = State::default();
        s.transition_height = Some(0);
        let block = Block {
            header: crate::types::BlockHeader {
                protocol_version: crate::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 0,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[]),
                state_root: s.state_root(),
                timestamp: 1_800_000_000,
                proposer: addr(0x09),
                proposer_pubkey: [0u8; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        let r = s
            .apply_block(
                &block,
                &BlockContext {
                    chain_id: DEV_CHAIN_ID,
                    prev_height: None,
                    prev_hash: Hash::zero(),
                },
            )
            .unwrap();
        assert_eq!(r.state_root, s.state_root());
        assert_eq!(s.transition_height, Some(0));
        assert_eq!(s.total_bonded_stake(), Amount(0));
    }

    #[test]
    fn pow_blocks_in_epoch_counts_heights_before_the_transition() {
        // Phase 13 (contract §2): count of heights `h` in the
        // epoch with `h < transition_height`.
        let mut s = State::default(); // 1,440-block epochs.
        assert_eq!(s.pow_blocks_in_epoch(0), 1_440);
        assert_eq!(s.pow_blocks_in_epoch(1), 1_440);
        s.transition_height = Some(12);
        assert_eq!(s.pow_blocks_in_epoch(0), 12);
        assert_eq!(s.pow_blocks_in_epoch(1), 0);
        // Exactly at an epoch boundary: the whole epoch is PoW.
        s.transition_height = Some(1_440);
        assert_eq!(s.pow_blocks_in_epoch(0), 1_440);
        assert_eq!(s.pow_blocks_in_epoch(1), 0);
        s.transition_height = Some(1_441);
        assert_eq!(s.pow_blocks_in_epoch(1), 1);
        // Short test epochs (20 blocks): transition at 12.
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.epoch_length_blocks = 20;
        let mut s = g.into_state();
        s.transition_height = Some(12);
        assert_eq!(s.pow_blocks_in_epoch(0), 12);
        assert_eq!(s.pow_blocks_in_epoch(1), 0);
    }

    #[test]
    fn epoch_split_full_pow_epoch_pays_7200_to_miners_and_7184_to_points() {
        // Phase 13 (ADR-089): a full PoW epoch (1,440 blocks)
        // pays 5 x 1,440 = 7,200 to miners (bonded) and
        // 14,384 - 7,200 = 7,184 to points. Exact numbers.
        let mut s = funded_state();
        assert_eq!(s.pow_blocks_in_epoch(0), 1_440);
        let a1 = addr(0x01);
        s.epoch_points.insert((0, a1), 1);
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        s.advance_epoch(3, 300).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 7_184));
    }

    #[test]
    fn epoch_split_mixed_epoch_splits_pro_rata_by_pow_block_count() {
        // Transition mid-epoch-0 (height 720): 720 PoW blocks,
        // so the point pool is 14,384 - 5 x 720 = 10,784.
        let mut s = funded_state();
        s.transition_height = Some(720);
        assert_eq!(s.pow_blocks_in_epoch(0), 720);
        assert_eq!(s.pow_blocks_in_epoch(1), 0);
        let a1 = addr(0x01);
        s.epoch_points.insert((0, a1), 1);
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        s.advance_epoch(3, 300).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 10_784));
    }

    #[test]
    fn epoch_split_post_transition_epoch_pays_full_pool_to_points() {
        // Transitioned at height 0: no PoW blocks anywhere, so
        // the point pool is the whole daily pool, 14,384.
        let mut s = funded_state();
        s.transition_height = Some(0);
        assert_eq!(s.pow_blocks_in_epoch(0), 0);
        let a1 = addr(0x01);
        s.epoch_points.insert((0, a1), 1);
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        s.advance_epoch(3, 300).unwrap();
        assert_eq!(s.balance(&a1), Amount(1_000 + 14_384));
    }

    #[test]
    fn epoch_split_saturates_at_zero_when_block_rewards_exceed_the_pool() {
        // A tiny daily pool (100) against a full PoW epoch
        // (7,200 of rewards): the point pool saturates at 0,
        // never negative — nothing settles.
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_pool_per_epoch = 100;
        g.initial_balances.insert(addr(0x01), Amount(1_000));
        let mut s = g.into_state();
        s.epoch_points.insert((0, addr(0x01)), 1);
        s.advance_epoch(1, 1).unwrap();
        s.advance_epoch(2, 2).unwrap();
        s.advance_epoch(3, 3).unwrap();
        assert_eq!(s.balance(&addr(0x01)), Amount(1_000));
    }

    #[test]
    fn state_encode_roundtrip_with_transition_fields() {
        // Phase 13: the three new fields are appended near the
        // END of the encoding (append-only rule), fixed-width,
        // and committed to by the state root. Phase D (W6)
        // appended `issued_total` (u128, 16 bytes) AFTER them,
        // so the transition fields sit 16 bytes before the tail:
        // the last 40 bytes are transition_height (8) ||
        // transition_stake_threshold (8) ||
        // transition_height_threshold (8) || issued_total (16).
        let mut s = State::default();
        let enc = s.encode();
        let fields = &enc[enc.len() - 40..enc.len() - 16];
        assert_eq!(
            u64::from_be_bytes(fields[0..8].try_into().unwrap()),
            u64::MAX,
            "transition_height None encodes as u64::MAX"
        );
        assert_eq!(u64::from_be_bytes(fields[8..16].try_into().unwrap()), 100_000);
        assert_eq!(u64::from_be_bytes(fields[16..24].try_into().unwrap()), 43_200);
        // `issued_total` is the trailing 16 bytes, zero by default.
        assert_eq!(
            u128::from_be_bytes(enc[enc.len() - 16..].try_into().unwrap()),
            0
        );
        let len = enc.len();
        let before = s.state_root();
        s.transition_height = Some(12);
        let enc2 = s.encode();
        assert_eq!(enc2.len(), len);
        assert_eq!(
            u64::from_be_bytes(enc2[enc2.len() - 40..enc2.len() - 32].try_into().unwrap()),
            12
        );
        assert_ne!(s.state_root(), before);
        // The thresholds are committed too.
        let mut s2 = State::default();
        s2.transition_stake_threshold = 50;
        assert_ne!(s2.state_root(), State::default().state_root());
        let mut s3 = State::default();
        s3.transition_height_threshold = 100;
        assert_ne!(s3.state_root(), State::default().state_root());
    }

    #[test]
    fn auto_bonded_stake_unbonds_through_the_existing_unbond_path() {
        // Phase 13 ASSUMPTION (a) — NOT a decision: auto-bonded
        // block rewards unbond through the EXISTING
        // `State::unbond` path (2-epoch delay, ADR-079), with
        // no special lockup. This test is the evidence for the
        // assumption: a miner earns rewards, unbonds in the
        // same epoch they were earned, and the stake matures
        // exactly 2 epochs later like any explicit bond.
        let k = key(0x09);
        let pubkey = k.verifying_key().to_bytes();
        let miner = Address::from_pubkey(&pubkey);
        let mut s = State::default();
        // `complete_unbond` pays into the validator's account,
        // so the miner holds one (as every bonded validator
        // does — they bonded from a funded account).
        s.accounts.insert(
            miner,
            Account {
                balance: Amount(0),
                nonce: 0,
            },
        );
        // Earn 1,500 bonded: 300 x 5, via the same call
        // `apply_block` makes per PoW block.
        for _ in 0..300 {
            s.credit_block_reward(
                &miner,
                &pubkey,
                Amount(crate::payout::POW_BLOCK_REWARD as u128),
            )
            .unwrap();
        }
        assert_eq!(s.total_bonded_stake(), Amount(1_500));
        // Unbond 500 immediately, in the epoch it was earned.
        s.unbond(&miner, Amount(500)).unwrap();
        assert_eq!(s.total_bonded_stake(), Amount(1_000));
        let rec = s.validators.get(&miner).unwrap();
        assert_eq!(rec.unbonding_stake, Amount(500));
        assert_eq!(rec.unbonding_complete_epoch, Some(2));
        // Not mature at epoch 0 or 1...
        assert_eq!(
            s.complete_unbond(&miner),
            Err(StateError::UnbondNotMature {
                complete_epoch: 2,
                current_epoch: 0
            })
        );
        s.advance_epoch(1, 100).unwrap();
        assert_eq!(
            s.complete_unbond(&miner),
            Err(StateError::UnbondNotMature {
                complete_epoch: 2,
                current_epoch: 1
            })
        );
        // ...matures exactly at epoch 2 and pays to spendable.
        s.advance_epoch(2, 200).unwrap();
        s.complete_unbond(&miner).unwrap();
        assert_eq!(s.balance(&miner), Amount(500));
        assert_eq!(s.validators.get(&miner).unwrap().unbonding_stake, Amount(0));
        assert_eq!(s.total_bonded_stake(), Amount(1_000));
    }

    #[test]
    fn mining_burn_charged_from_epoch_four_and_must_be_payable() {
        // Phase 12 (ADR-072/073/066): burn 500 per verified
        // claim, suspended epochs 0-3, effective from epoch 4.
        // Audit fix E-04: the burn must be payable IN FULL —
        // a claimant below 500 cannot verify at all (the old
        // cap-by-balance rule let a zero-balance claimant earn
        // points for free).
        let (mut s, creator, solver, verifier) = vcr_state();
        let solver_addr = addr_of(&solver);
        // Epoch 0: no burn (suspended).
        verify_one_known_answer(&mut s, &creator, &solver, &verifier, b"burn-0");
        assert_eq!(s.balance(&solver_addr), Amount(1_000));
        assert_eq!(s.burns.mining, Amount(0));
        // Advance to epoch 4 (settles epoch 0 at epoch 3: the
        // solver's single point earns the whole POINT pool -
        // Phase 13 (ADR-089): 14,384 - 5 x 1,440 = 7,184 in a
        // fully-PoW epoch).
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        s.advance_epoch(3, 300).unwrap();
        assert_eq!(s.balance(&solver_addr), Amount(1_000 + 7_184));
        s.advance_epoch(4, 400).unwrap();
        // Epoch 4: burn is effective. One verified claim charges
        // 500 from the solver's balance.
        verify_one_known_answer(&mut s, &creator, &solver, &verifier, b"burn-4");
        assert_eq!(s.balance(&solver_addr), Amount(1_000 + 7_184 - 500));
        assert_eq!(s.burns.mining, Amount(500));
        // A claimant holding less than 500 cannot verify: the
        // burn is the cost of the solution, never capped down
        // to the balance (audit fix E-04). The claim stays
        // Submitted, no point is awarded, nothing is burned,
        // and the verifier's nonce is not consumed.
        let poor = key(0x44);
        let poor_addr = addr_of(&poor);
        s.accounts.insert(
            poor_addr,
            Account {
                balance: Amount(300),
                nonce: 0,
            },
        );
        let creator_addr = addr_of(&creator);
        let verifier_addr = addr_of(&verifier);
        let spec = known_answer_task(b"burn-4-poor");
        let task_id = TaskRecord::derive_id(&creator_addr, s.nonce(&creator_addr), &spec);
        s.apply_signed_transaction(
            &vcr_tx(
                creator_addr,
                s.nonce(&creator_addr),
                VcrOp::TaskCreate { spec },
                &creator,
            ),
            DEV_CHAIN_ID,
        )
        .unwrap();
        let claim_id = ClaimRecord::derive_id(&task_id, &poor_addr, b"burn-4-poor");
        s.apply_signed_transaction(
            &vcr_tx(
                poor_addr,
                s.nonce(&poor_addr),
                VcrOp::ClaimSubmit {
                    task_id,
                    evidence: b"burn-4-poor".to_vec(),
                },
                &poor,
            ),
            DEV_CHAIN_ID,
        )
        .unwrap();
        let root_before = s.state_root();
        let verifier_nonce = s.nonce(&verifier_addr);
        assert_eq!(
            s.apply_signed_transaction(
                &vcr_tx(
                    verifier_addr,
                    verifier_nonce,
                    VcrOp::ClaimVerify { claim_id },
                    &verifier,
                ),
                DEV_CHAIN_ID,
            ),
            Err(StateError::ClaimantCannotPayBurn {
                balance: 300,
                needed: 500,
            })
        );
        assert_eq!(s.state_root(), root_before);
        assert_eq!(s.nonce(&verifier_addr), verifier_nonce);
        assert_eq!(s.points(&poor_addr), 0);
        assert_eq!(s.balance(&poor_addr), Amount(300));
        assert_eq!(s.burns.mining, Amount(500));
        assert_eq!(s.claims[&claim_id].status, ClaimStatus::Submitted);
        // Fund the claimant to exactly the burn: the same
        // claim now verifies, charges the full 500, and earns
        // its point.
        s.accounts.get_mut(&poor_addr).unwrap().balance = Amount(500);
        s.apply_signed_transaction(
            &vcr_tx(
                verifier_addr,
                s.nonce(&verifier_addr),
                VcrOp::ClaimVerify { claim_id },
                &verifier,
            ),
            DEV_CHAIN_ID,
        )
        .unwrap();
        assert_eq!(s.balance(&poor_addr), Amount(0));
        assert_eq!(s.burns.mining, Amount(500 + 500));
        assert_eq!(s.points(&poor_addr), 1);
    }
}
