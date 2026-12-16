//! Stake-Weighted BFT engine (Phase 2).
//!
//! A Tendermint-style round machine: proposal → prevote → precommit
//! → finality, with voting power equal to bonded stake. The engine
//! is a per-node state machine; it holds no keys and reads no wall
//! clock. All time inputs (`now`, block timestamps) are explicit
//! parameters, so the engine is deterministic given its inputs.
//!
//! Rules enforced here (see PROTOCOL_SPEC.md §7, ADR-010–ADR-014):
//! - **Proposer**: the stake-weighted roulette (ADR-011) picks one
//!   proposer per (height, round); only that proposer's block is
//!   accepted for the round. Phase 13 (contract §5): in PoW mining
//!   mode the designated-proposer check is SKIPPED — any proposer
//!   with a valid PoW solution (correct DAA target + RandomX
//!   verification, checked on receipt) is accepted, all rounds;
//!   in PoS mode the rule above is unchanged, and a block carrying
//!   PoW fields is rejected as a mode mismatch.
//! - **Proposal validity**: the proposer must match, the block must
//!   apply to the node's local state (`State::apply_block` on a
//!   scratch copy), and the timestamp must pass the median-time-past
//!   rule (ADR-010). The first valid proposal for a round wins; a
//!   second, different proposal from the same proposer is ignored.
//! - **Votes**: prevote, then precommit, per height and round. A
//!   vote names a block hash or nil. Votes are signed
//!   (`SignedVote`); the engine verifies signatures and set
//!   membership before counting anything.
//! - **Finality**: strictly more than two-thirds of the voting
//!   power in precommits for one block hash. The quorum counts only
//!   votes from validators with no observed double-sign evidence
//!   (ADR-013).
//! - **Lock rule** (ADR-014): a node that precommits a block is
//!   locked on it. In a later round it prevotes only its locked
//!   block, unless a prevote quorum (polka) for another block exists
//!   in a round strictly higher than its lock round. This is what
//!   prevents two conflicting blocks from finalizing at one height
//!   when a precommit quorum was observed by only some nodes.
//! - **Equivocation**: a validator signing two conflicting votes
//!   for the same (height, round, type) produces slashable
//!   evidence. Its votes are excluded from all quorum counts for
//!   that height from the moment the evidence is observed, and the
//!   evidence is reported for slashing (ADR-012). The evidence
//!   rides with a proposal and the slash is applied by every node
//!   from the finalized block that carries it (ADR-015), so the
//!   slash is deterministic across honest nodes: a slash observed
//!   locally and applied locally would diverge the validator sets
//!   (the equivocator never slashes itself) and break proposer
//!   agreement. The slash takes effect at the height boundary
//!   where the evidence-carrying block finalizes, never mid-height,
//!   so in-flight blocks' state roots stay valid. Phase 5
//!   (ADR-027): evidence against a validator who has left the
//!   bonded set stays actionable while the unbonding stake is
//!   still locked and within the evidence window; the slash then
//!   hits the locked unbonding stake instead of bonded stake.
//!   Phase 10 (ADR-052): the evidence log is pruned — evidence
//!   that has been applied and is older than
//!   [`EVIDENCE_PRUNE_AFTER_HEIGHTS`] heights is dropped, while
//!   unapplied evidence is never dropped. Pruning is local
//!   bookkeeping: the log is not part of the state and does not
//!   affect the state root.
//! - **Externally observed evidence** (Phase 10, ADR-053): a node
//!   may record double-sign evidence it observed without going
//!   through `on_vote` — e.g. a batch pre-scan that finds two
//!   conflicting signed votes in one inbox batch marks the voter
//!   equivocated *before* any vote in the batch is tallied, so
//!   the first vote of the pair cannot complete a quorum that
//!   counts the equivocator. See [`Engine::record_evidence`].
//! - **Round jumps**: a valid proposal for a higher round moves the
//!   engine to that round (Tendermint-style). Votes for other
//!   rounds are rejected. This is what lets a partitioned minority
//!   rejoin the majority's round after healing.
//! - **Downtime is not slashable**: there is no code path that
//!   slashes for absence (ADR-012).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use sicash_core::{Address, Block, BlockContext, BlockError, BlockHeader, Hash, State};
use sicash_pow::{epoch_for_height, PowVerifier};

use crate::time::{is_too_far_in_future, validate_timestamp, TimestampError};
use crate::transition::{evaluate_transition_from_thresholds, TransitionState};
use crate::validator_set::ValidatorSet;
use crate::vote::{verify_double_sign_evidence, SignedVote, VoteSignatureError};
use crate::{quorum_threshold, votes_conflict, DoubleSignEvidence, Proposal, Vote, VoteType};

/// Evidence older than this many heights, once it has been
/// applied (its slash landed from a finalized block), is pruned
/// from the engine's evidence log (ADR-052, Q-16(b)).
///
/// Why 100: an honest proposer normally includes observed
/// evidence within a few heights of observing it (the sim shows
/// a slash landing within ~6 heights even when the equivocator
/// itself proposes first), so 100 heights is more than an order
/// of magnitude of margin over any plausible inclusion delay —
/// including a long partition, a slow proposer rotation, or a
/// node that was offline and re-syncs. It is small enough that
/// the log stays bounded: at most the evidence observed in the
/// last ~100 heights plus whatever is still unapplied. The value
/// is a local policy constant, not a consensus rule: the log is
/// not part of the state, carrying evidence is a proposer-local
/// choice, and application is idempotent per key, so two nodes
/// pruning on different schedules still agree on every block and
/// every state root. A production node may tune it; the tests pin
/// the behavior, not the number.
pub const EVIDENCE_PRUNE_AFTER_HEIGHTS: u64 = 100;

/// Maximum fully-validated proposals retained per height in
/// `Engine::seen_proposals` (ADR-123). The cache exists so a
/// block that reached a precommit quorum can always be
/// finalized — and a lock on it can always retain its body —
/// even when the per-round proposal slot no longer holds it.
/// 64 distinct valid blocks at one height is far beyond any
/// honest split (one per validator per round, and rounds
/// converge in a handful); the cap only bounds memory against
/// a Byzantine proposer flooding distinct valid blocks. The
/// pending-finality hash, the locked hash, and the retained
/// tie-break winner are exempt from the cap (see
/// `Engine::cache_proposal`): those are exactly the hashes
/// finalization may need.
pub const MAX_SEEN_PROPOSALS: usize = 64;

/// A value this node is locked on (Tendermint lock rule, ADR-014).
///
/// Part F wedge fix: the lock used to remember only the hash, so a
/// node locked on a value it no longer proposed could never deliver
/// that value again — its vote stayed pinned to a hash no proposal
/// carried, and the height livelocked (bootstrap locked on
/// `3b98..f171`, prevoting it 1,072x while proposing new blocks).
/// The lock now retains the BLOCK itself (when held at lock time),
/// so the node can re-propose its locked value in later rounds.
/// `block` is `None` only when the lock was taken on a polka for a
/// hash whose proposal this node did not hold (possible: a polka is
/// a tally, not a proposal); the node then falls back to today's
/// behaviour (propose mined blocks) and the fix degrades to the
/// status quo instead of wedging anything new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedValue {
    /// The locked block hash.
    pub block_hash: Hash,
    /// The round in which the lock was taken.
    pub round: u32,
    /// The locked block itself, when held at lock time.
    pub block: Option<Block>,
}

/// A block finalized by this node: the block plus the precommit
/// quorum that finalized it (the finality proof, usable by a
/// syncing node — see [`verify_finality_proof`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalizedBlock {
    pub block: Block,
    /// The precommits that reached quorum for this block's hash.
    pub precommits: Vec<SignedVote>,
    /// The double-sign evidence this block's proposal carried
    /// (ADR-015). A node that applies this block applies the
    /// slashes for this evidence, identically to every other node
    /// that applies the block.
    pub evidence: Vec<DoubleSignEvidence>,
}

/// Proposal validation failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalError {
    /// The height is already finalized.
    AlreadyFinalized,
    /// The proposal is for a different height.
    WrongHeight { expected: u64, got: u64 },
    /// The proposal is for a different round (and not a higher
    /// round the engine can jump to — a jump requires a *valid*
    /// proposal, so this is returned for invalid higher-round
    /// proposals too).
    WrongRound { expected: u32, got: u32 },
    /// The sender is not the designated proposer for this round.
    WrongProposer { expected: Address, got: Address },
    /// The block is for a different chain.
    WrongChainId { expected: u64, got: u64 },
    /// The block was produced under a different protocol version
    /// (B3, ADR-056). Version rule is exact equality.
    WrongProtocolVersion { expected: u32, got: u32 },
    /// The block height does not match the consensus height.
    WrongBlockHeight { expected: u64, got: u64 },
    /// The block does not follow the parent block.
    WrongPrevHash { expected: Hash, got: Hash },
    /// The block timestamp fails the median-time-past rule.
    Timestamp(TimestampError),
    /// The block does not apply to the node's local state.
    InvalidBlock(BlockError),
    /// Attached double-sign evidence is not actionable: a vote
    /// does not verify, the two votes do not conflict, the
    /// evidence is about a future height, or the voter is not in
    /// the current validator set (ADR-015).
    InvalidEvidence(&'static str),
    /// A different proposal was already accepted for this round;
    /// the first valid proposal wins.
    DuplicateProposal { existing: Hash },
    /// The block's PoW solution is invalid for this height: the
    /// header target is not the expected DAA target, the RandomX
    /// hash does not meet the target, or the node never supplied
    /// an expected target for this height (Phase 13, contract
    /// §5). The `&'static str` names the cause for the node log.
    BadPow(&'static str),
    /// The block carries PoW fields (a non-zero nonce or a
    /// non-max target) at a PoS height (Phase 13, contract §5):
    /// a mode mismatch between the block and the chain.
    ModeMismatch(&'static str),
    /// The block timestamp is more than
    /// [`MAX_FUTURE_DRIFT_SECS`](crate::time::MAX_FUTURE_DRIFT_SECS)
    /// ahead of this node's local clock (C9): a live proposal is
    /// refused at admission so a far-future block can never be
    /// accepted, prevoted, or recorded as a tie-break candidate.
    /// Finalized blocks are exempt (see `adopt_finalized`):
    /// finality does not depend on any one node's clock.
    TooFarInFuture { timestamp: u64, now: u64 },
    /// The finality proof handed to `adopt_finalized` does not
    /// verify for the block (C4): adoption verifies the proof
    /// itself instead of trusting the caller to have done so.
    BadFinalityProof(FinalityProofError),
}

impl std::fmt::Display for ProposalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProposalError::AlreadyFinalized => write!(f, "height already finalized"),
            ProposalError::WrongHeight { expected, got } => {
                write!(f, "proposal height {got}, expected {expected}")
            }
            ProposalError::WrongRound { expected, got } => {
                write!(f, "proposal round {got}, expected {expected}")
            }
            ProposalError::WrongProposer { expected, got } => {
                write!(
                    f,
                    "proposer {got} is not the designated proposer {expected}"
                )
            }
            ProposalError::WrongChainId { expected, got } => {
                write!(f, "block chain id {got}, expected {expected}")
            }
            ProposalError::WrongProtocolVersion { expected, got } => {
                write!(f, "block protocol version {got}, expected {expected}")
            }
            ProposalError::WrongBlockHeight { expected, got } => {
                write!(f, "block height {got}, expected {expected}")
            }
            ProposalError::WrongPrevHash { expected, got } => {
                write!(f, "block prev-hash {got}, expected {expected}")
            }
            ProposalError::Timestamp(e) => write!(f, "timestamp: {e}"),
            ProposalError::InvalidBlock(e) => write!(f, "block does not apply: {e}"),
            ProposalError::InvalidEvidence(msg) => write!(f, "invalid evidence: {msg}"),
            ProposalError::DuplicateProposal { existing } => write!(
                f,
                "a different proposal ({existing}) was already accepted for this round"
            ),
            ProposalError::BadPow(reason) => write!(f, "invalid PoW solution: {reason}"),
            ProposalError::ModeMismatch(reason) => write!(f, "mode mismatch: {reason}"),
            ProposalError::TooFarInFuture { timestamp, now } => write!(
                f,
                "block timestamp {timestamp} is too far ahead of the local clock {now}"
            ),
            ProposalError::BadFinalityProof(e) => {
                write!(f, "finality proof does not verify: {e}")
            }
        }
    }
}

impl std::error::Error for ProposalError {}

/// The outcome of handling a proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalOutcome {
    /// The proposal was accepted (or was already accepted: same
    /// block hash, idempotent).
    Accepted,
    /// The proposal was rejected.
    Rejected(ProposalError),
}

/// Why a vote was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoteRejectReason {
    /// The height is already finalized.
    AlreadyFinalized,
    /// The vote's signature does not verify.
    BadSignature(VoteSignatureError),
    /// The voter is not in the current validator set.
    UnknownVoter,
    /// The vote is for a different height.
    WrongHeight { expected: u64, got: u64 },
    /// The vote is for a different round.
    WrongRound { expected: u32, got: u32 },
}

impl std::fmt::Display for VoteRejectReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VoteRejectReason::AlreadyFinalized => write!(f, "height already finalized"),
            VoteRejectReason::BadSignature(e) => write!(f, "bad vote signature: {e}"),
            VoteRejectReason::UnknownVoter => write!(f, "voter is not in the validator set"),
            VoteRejectReason::WrongHeight { expected, got } => {
                write!(f, "vote height {got}, expected {expected}")
            }
            VoteRejectReason::WrongRound { expected, got } => {
                write!(f, "vote round {got}, expected {expected}")
            }
        }
    }
}

impl std::error::Error for VoteRejectReason {}

/// The outcome of handling a vote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoteOutcome {
    /// The vote was recorded.
    Accepted,
    /// An identical vote from this voter was already recorded; the
    /// tally is unchanged (duplicates never double-count power).
    Duplicate,
    /// The vote conflicts with an earlier vote from the same voter:
    /// slashable double-sign evidence. The voter is now
    /// equivocated and its votes are excluded from all quorum
    /// counts for this height.
    DoubleSign(DoubleSignEvidence),
    /// The vote is for a future round at the same height: it was
    /// signature-valid and from a current validator, so it is
    /// buffered (ADR-111) instead of rejected, and replayed when
    /// the engine reaches that round. A buffered vote that
    /// triggers a round jump is reported as `Accepted` (it was
    /// replayed into the live tally by the jump).
    Buffered,
    /// The vote was rejected.
    Rejected(VoteRejectReason),
}

/// Vote logging (Part E investigation, code-analysis §4).
///
/// Prevotes/precommits were logged nowhere, so every inference
/// about a split came from proposal collisions + quorum
/// arithmetic. The lines below are minimal, local-only
/// `eprintln!` (matching the existing node-side style), no wire
/// changes, no consensus-rule changes. The formatters are pure
/// functions so tests pin the exact strings the live logs will
/// carry; the call sites only `eprintln!` them.
///
/// Truncation: hash `9f3c..77e1` (first 4 + last 4 hex chars),
/// voter `abcd..12` (first 4 + last 2) — enough to distinguish
/// the two live blocks; full hashes are in the existing
/// proposal-rejection lines.

/// Truncate a block hash for log lines: first 4 hex chars,
/// `..`, last 4 hex chars.
pub fn short_hash(hash: &Hash) -> String {
    let hex = hash.to_hex();
    format!("{}..{}", &hex[..4], &hex[hex.len() - 4..])
}

/// Truncate a voter address for log lines: first 4 hex chars,
/// `..`, last 2 hex chars.
pub fn short_address(addr: &Address) -> String {
    let hex = addr.to_hex();
    format!("{}..{}", &hex[..4], &hex[hex.len() - 2..])
}

/// A vote choice as it appears in log lines: `hash:9f3c..77e1`
/// or `nil`.
pub fn fmt_vote_choice(choice: &Option<Hash>) -> String {
    match choice {
        Some(hash) => format!("hash:{}", short_hash(hash)),
        None => "nil".to_string(),
    }
}

/// One tally entry as it appears in log lines:
/// `9f3c..77e1:1230` or `nil:0`.
pub fn fmt_tally_entry(choice: &Option<Hash>, power: u128) -> String {
    match choice {
        Some(hash) => format!("{}:{power}", short_hash(hash)),
        None => format!("nil:{power}"),
    }
}

/// The `VoteRejectReason` variant name, for log lines
/// (`WrongRound`, not the human-readable `Display`).
fn reject_reason_name(reason: &VoteRejectReason) -> &'static str {
    match reason {
        VoteRejectReason::AlreadyFinalized => "AlreadyFinalized",
        VoteRejectReason::BadSignature(_) => "BadSignature",
        VoteRejectReason::UnknownVoter => "UnknownVoter",
        VoteRejectReason::WrongHeight { .. } => "WrongHeight",
        VoteRejectReason::WrongRound { .. } => "WrongRound",
    }
}

/// The shared head of a vote log line:
/// `vote cast=prevote height=0 round=0 voter=abcd..12
/// choice=hash:9f3c..77e1` (verb `cast` / `recv` / `timeout`).
fn vote_line_head(verb: &str, vote: &Vote) -> String {
    let type_name = match vote.vote_type {
        VoteType::Prevote => "prevote",
        VoteType::Precommit => "precommit",
    };
    format!(
        "vote {verb}={type_name} height={} round={} voter={} choice={}",
        vote.height,
        vote.round,
        short_address(&vote.voter),
        fmt_vote_choice(&vote.block_hash)
    )
}

/// `vote cast=prevote height=0 round=0 voter=abcd..12
/// choice=hash:9f3c..77e1 locked=false` — §4 L1. `locked` is
/// whether the node is prevoting its locked value.
fn vote_cast_prevote_line(vote: &Vote, locked: bool) -> String {
    format!("{} locked={locked}", vote_line_head("cast", vote))
}

/// `vote cast=precommit height=0 round=0 voter=abcd..12
/// choice=hash:9f3c..77e1 lock_set=true finalized=false` —
/// §4 L2.
fn vote_cast_precommit_line(vote: &Vote, lock_set: bool, finalized: bool) -> String {
    format!(
        "{} lock_set={lock_set} finalized={finalized}",
        vote_line_head("cast", vote)
    )
}

/// `vote timeout=precommit height=0 round=0 voter=abcd..12
/// choice=nil` — §4 L3.
fn vote_timeout_line(vote: &Vote) -> String {
    vote_line_head("timeout", vote)
}

/// Finality-proof verification failures (for [`verify_finality_proof`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinalityProofError {
    /// A precommit's signature does not verify.
    BadSignature(VoteSignatureError),
    /// A precommit comes from an address outside the set.
    UnknownVoter,
    /// A precommit is for a height other than the block's
    /// height (C4): the proof must bind the votes to the block
    /// they finalize.
    WrongHeight { expected: u64, got: u64 },
    /// The precommits are not all for the same height and round.
    MixedHeightOrRound,
    /// A precommit is not a precommit (or not for this block).
    WrongVote,
    /// The precommits do not reach quorum.
    NoQuorum { have: u128, need: u128 },
}

impl std::fmt::Display for FinalityProofError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FinalityProofError::BadSignature(e) => write!(f, "bad precommit signature: {e}"),
            FinalityProofError::UnknownVoter => {
                write!(f, "a precommit comes from outside the validator set")
            }
            FinalityProofError::WrongHeight { expected, got } => {
                write!(f, "a precommit is for height {got}, not the block height {expected}")
            }
            FinalityProofError::MixedHeightOrRound => {
                write!(f, "precommits are not all for the same height and round")
            }
            FinalityProofError::WrongVote => {
                write!(f, "a precommit is not a precommit for this block")
            }
            FinalityProofError::NoQuorum { have, need } => {
                write!(f, "precommit power {have} does not reach quorum {need}")
            }
        }
    }
}

impl std::error::Error for FinalityProofError {}

/// Verify a finality proof independently: a set of precommits for
/// `block` that reaches quorum in `validators`. Used by a node
/// syncing a finalized block it did not vote on (partition healing,
/// late join). The proof does not detect equivocation — a verifier
/// that also holds conflicting votes should exclude the
/// equivocator's power itself (ADR-013).
pub fn verify_finality_proof(
    chain_id: u64,
    validators: &ValidatorSet,
    block: &Block,
    precommits: &[SignedVote],
) -> Result<(), FinalityProofError> {
    if precommits.is_empty() {
        return Err(FinalityProofError::NoQuorum {
            have: 0,
            need: quorum_threshold(validators.total_power()),
        });
    }
    // The proof binds the votes to THIS block's height (C4):
    // a quorum signed at any other height — even one naming
    // this block's hash — is not a proof for this block.
    let height = block.header.height;
    let round = precommits[0].vote.round;
    let mut power: u128 = 0;
    let mut seen = BTreeSet::new();
    for sv in precommits {
        sv.verify(chain_id)
            .map_err(FinalityProofError::BadSignature)?;
        if !validators.contains(&sv.vote.voter) {
            return Err(FinalityProofError::UnknownVoter);
        }
        if sv.vote.height != height {
            return Err(FinalityProofError::WrongHeight {
                expected: height,
                got: sv.vote.height,
            });
        }
        if sv.vote.round != round {
            return Err(FinalityProofError::MixedHeightOrRound);
        }
        if sv.vote.vote_type != VoteType::Precommit || sv.vote.block_hash != Some(block.hash()) {
            return Err(FinalityProofError::WrongVote);
        }
        // One vote per voter: duplicates do not add power.
        // Saturating (C8), matching `total_power`.
        if seen.insert(sv.vote.voter) {
            power = power.saturating_add(validators.power_of(&sv.vote.voter));
        }
    }
    let need = quorum_threshold(validators.total_power());
    if power >= need {
        Ok(())
    } else {
        Err(FinalityProofError::NoQuorum { have: power, need })
    }
}

/// A precommit quorum observed for a block hash, recorded at the
/// round it was first observed (ADR-109).
///
/// The proof is single-round by construction — the votes that
/// reached quorum in one round — so `verify_finality_proof`
/// accepts exactly what it accepted before. No consensus rule
/// changes: only WHERE the finalized block's proof comes from.
#[derive(Clone, Debug)]
struct QuorumProof {
    /// The round whose precommits reached quorum for the hash.
    round: u32,
    /// The precommits for the hash from that round (signed
    /// votes; the node's own vote may still be an unsigned
    /// placeholder here until `record_own_signed_vote` repairs
    /// it — same repair as for `FinalizedBlock::precommits`).
    precommits: Vec<SignedVote>,
}

/// The Stake-Weighted BFT engine: one node's round machine for one
/// height at a time. Created per height with the validator set
/// snapshotted from state; advanced with [`Engine::advance_height`].
pub struct Engine {
    chain_id: u64,
    my_address: Address,
    height: u64,
    round: u32,
    validators: ValidatorSet,
    proposal: Option<Proposal>,
    locked: Option<LockedValue>,
    /// The valid value (Tendermint's validValue/validRound,
    /// ADR-125): the block hash that most recently reached a
    /// prevote quorum (polka) in this node's local,
    /// equivocation-excluded tally, with the round of that
    /// polka. Updated at the single points where prevote
    /// tallies mutate (`insert_current_round_vote`,
    /// `insert_past_round_prevote` — ADR-127 retained
    /// evidence, so a polka observed late still records
    /// with its true round — `record_own_vote`, and
    /// `record_own_signed_vote`) via
    /// `refresh_valid_value`; retained across rounds, cleared
    /// by [`Engine::advance_height`]. ADR-014 deliberately
    /// deferred the valid value, and the deferral livelocked
    /// live Part K height 891 (2026-12-15): a polka formed,
    /// one node's precommit was burned by `precommit_timeout`
    /// before the polka was visible in its tally, and with no
    /// record of the polka the unlocked node prevoted nil
    /// against the locked majority for 118 rounds. The valid
    /// value is derived ONLY from local tallies — never from
    /// any proposer-claimed round — and it only ever steers
    /// prevotes and re-proposals; finality still requires a
    /// current-round precommit quorum.
    valid_value: Option<(Hash, u32)>,
    prevotes: BTreeMap<u32, BTreeMap<Address, SignedVote>>,
    precommits: BTreeMap<u32, BTreeMap<Address, SignedVote>>,
    equivocated: BTreeSet<Address>,
    evidence: Vec<DoubleSignEvidence>,
    /// Keys of double-sign evidence already applied as slashes
    /// from finalized blocks (ADR-015). The caller applies the
    /// slashes and then advances the height; advancing is the
    /// commitment point (see [`Engine::advance_height`]), so the
    /// engine records the applied keys itself from the last
    /// finalized block's evidence. The set is the at-most-once
    /// guard for pruning decisions: an evidence key is pruned
    /// from the log only once it is in this set. It is kept
    /// permanently and deliberately never pruned — dropping a key
    /// would let a Byzantine proposer re-carry the same evidence
    /// in a later block and slash the same offense a second time
    /// (ADR-052). Each entry is one small tuple, versus two full
    /// signed votes per log entry, so the log — the dominant
    /// memory — is what pruning bounds.
    applied_evidence: BTreeSet<(Address, u64, u32, VoteType)>,
    /// Evidence carried by the most recent finalized block, held
    /// until the caller advances past the height (which is the
    /// signal that the block — and its slashes — were applied).
    last_finalized_evidence: Vec<DoubleSignEvidence>,
    finalized: Option<FinalizedBlock>,
    pending_finality: Option<Hash>,
    /// Precommit-quorum proofs recorded at first observation,
    /// keyed by block hash (ADR-109). A quorum observed at round
    /// R for a hash is stored with the round and the vote set, so
    /// a block that finalizes later via `pending_finality` still
    /// carries the proof that actually reached quorum — instead
    /// of an empty proof built from the finalize round's
    /// precommits (live Part G height 917). Per-height state:
    /// cleared by [`Engine::advance_height`].
    quorum_proofs: BTreeMap<Hash, QuorumProof>,
    parent_hash: Hash,
    parent_height: Option<u64>,
    /// Timestamps of the last ≤ 11 finalized blocks, oldest first
    /// (the median-time-past window, ADR-010).
    recent_timestamps: VecDeque<u64>,
    /// The node's local clock (explicit input: the engine never
    /// reads a wall clock). Used only by the Layer 2 prevote
    /// policy.
    now: u64,
    /// The expected DAA target for the current height (Phase 13,
    /// contract §4): set by the node via
    /// [`Engine::set_expected_pow_target`] from
    /// `block_daa::pow_target_for_height`, computed over
    /// finalized history (genesis timestamp = the height-0
    /// header's timestamp; parent = the tip header). `None`
    /// until set — height 0 defaults to the max target (the
    /// height-0 rule, contract §4), any later height with no
    /// target set rejects PoW proposals (fail closed: the engine
    /// never invents a target). Cleared by
    /// [`Engine::advance_height`]: the target is per-height, so
    /// the node must supply it fresh after every advance,
    /// including at `open()`.
    expected_pow_target: Option<[u8; 32]>,
    /// Cached light RandomX verifier, keyed by seed epoch
    /// (Phase 13): building a verifier costs seconds to tens of
    /// seconds of RandomX cache init on this VM (~30-48 s under
    /// load, ~6.7 s CPU quiet — NOT ~1 s as the RandomX docs
    /// suggest; see ADR-094), so the engine keeps one per seed
    /// epoch and reuses it across proposals at heights in the
    /// same epoch.
    /// `None` until the first PoW validation. The cache is
    /// deliberately NOT cleared by `advance_height` (a seed
    /// epoch spans 2,048 heights).
    pow_verifier: Option<(u64, PowVerifier)>,
    /// The frozen tie-break winner's proposal, retained across
    /// rounds by the node (Part F wedge fix, complement): when a
    /// winner is frozen and this node stands down, it prevotes
    /// the winner from this retained copy even in a round where
    /// the winner's re-proposal never arrives (live round 1227:
    /// no proposal in-round, the loser prevoted nil and the
    /// freeze voided). Set ONLY by the node, and only while a
    /// winner is frozen for this height; the engine never
    /// consults it for the first-seen decision (`on_proposal`
    /// is untouched), only as a prevote fallback when it holds
    /// no proposal this round. Cleared on height advance.
    prevote_fallback: Option<Proposal>,
    /// Every proposal at this height that passed full evidence
    /// + block validation, keyed by block hash (ADR-123).
    /// Per-height state: cleared by [`Engine::advance_height`],
    /// deliberately NOT cleared per round — surviving rounds is
    /// the point. Before ADR-123 the only retained bodies were
    /// the current round's slot (`proposal`, cleared by
    /// `advance_round`) and the node's `prevote_fallback`; a
    /// competing valid proposal rejected as `DuplicateProposal`
    /// had its body discarded unvalidated, so when the
    /// tie-break winner was precommitted in a later round than
    /// it was proposed, every node locked with `block: None`
    /// and `finalize_by_hash` starved on `pending_finality`
    /// despite unanimous quorum precommits (live Part J height
    /// 9413). Lock retention and finalization now resolve the
    /// body from slot → this cache → `prevote_fallback`. Only
    /// proposals that passed BOTH validations are ever inserted
    /// (see `cache_proposal`); finality still requires a
    /// precommit quorum for the hash. Capped at
    /// [`MAX_SEEN_PROPOSALS`] with priority exemptions.
    seen_proposals: BTreeMap<Hash, Proposal>,
    /// Future-round votes buffered while this node is behind
    /// (ADR-111): signature-valid votes from current validators
    /// for the same height at a round above the engine's own,
    /// keyed by (round, voter, vote type). At most one vote per
    /// key — a second, conflicting vote from the same voter is
    /// double-sign evidence (same path as a live conflict).
    /// Replayed when the engine reaches the vote's round (via
    /// `jump_to_round` or `advance_round`); a prevote the
    /// engine jumps past is retained as past-round evidence
    /// (ADR-127), other left-behind votes are dropped; the
    /// buffer is cleared on height advance.
    /// Bounded: only rounds up to `own + MAX_ROUND_JUMP` are
    /// buffered (see `on_vote_inner`).
    buffered_votes: BTreeMap<(u32, Address, VoteType), SignedVote>,
    prevoted_round: Option<u32>,
    precommitted_round: Option<u32>,
}

/// Maximum round jump from a vote or proposal (ADR-111): a vote
/// for a round more than this far above the engine's own is
/// rejected as `WrongRound`, never buffered — the same cap
/// `propose_round` uses in the node, so one Byzantine voter can
/// drag the round forward at most 64 rounds. Round numbers
/// carry no safety, only liveness, so the cost of a jump is a
/// faster round number, never a wrong block.
pub const MAX_ROUND_JUMP: u32 = 64;

/// Maximum rounds behind the current round from which
/// prevote evidence is still admitted (ADR-127). A prevote
/// for a round in `[current - MAX_PAST_ROUND_EVIDENCE,
/// current)` is inserted into that round's retained tally
/// and refreshes the valid value, instead of being
/// rejected `WrongRound`; a proposal in the same window
/// is fully validated and cached (ADR-123 cache) without
/// touching the slot or the round. The window mirrors
/// `MAX_ROUND_JUMP`: the engine already tolerates 64
/// rounds of forward divergence by buffering, so 64
/// rounds of backward evidence retention is the symmetric
/// bound — it caps the late-admission surface at 65
/// rounds × validators votes per height, and honest
/// divergence beyond it is partition/sync territory, not
/// evidence territory (live Part K height 1864 diverged
/// by a handful of rounds). Past-round PRECOMMITS are
/// never admitted: finality still requires a
/// current-round precommit quorum.
pub const MAX_PAST_ROUND_EVIDENCE: u32 = 64;

/// Maximum round jump from a FULLY VALIDATED proposal
/// (ADR-124). The 64-round cap above is right for votes —
/// they are cheap to forge in bulk — but wrong for
/// proposals: a proposal that passes full validation
/// (evidence + block, including the PoW solution in PoW
/// mode or the designated-proposer rule in PoS mode) has
/// already paid the cost the cap exists to impose, and
/// rejecting it strands a restarted engine whose peers
/// advanced more than 64 rounds while it was down (live
/// Part K stall at height 531, 2026-12-14: round gap 149,
/// every valid proposal rejected, no finalization for
/// 30+ minutes). The bound that remains is an absolute
/// sanity ceiling: no honest restart gap approaches a
/// million rounds (~23 days of continuous round churn),
/// and the ceiling keeps a Byzantine proposer from
/// dragging engines to `u32::MAX`, where rounds can no
/// longer advance.
pub const MAX_VALIDATED_ROUND_JUMP: u32 = 1_000_000;

impl Engine {
    /// A new engine for `height` with the given validator set. The
    /// parent is the last finalized block (`None` height for the
    /// genesis block, whose prev-hash is zero).
    pub fn new(
        chain_id: u64,
        my_address: Address,
        height: u64,
        validators: ValidatorSet,
        parent_hash: Hash,
        parent_height: Option<u64>,
        now: u64,
    ) -> Self {
        Self {
            chain_id,
            my_address,
            height,
            round: 0,
            validators,
            proposal: None,
            locked: None,
            valid_value: None,
            prevotes: BTreeMap::new(),
            precommits: BTreeMap::new(),
            equivocated: BTreeSet::new(),
            evidence: Vec::new(),
            applied_evidence: BTreeSet::new(),
            last_finalized_evidence: Vec::new(),
            finalized: None,
            pending_finality: None,
            quorum_proofs: BTreeMap::new(),
            parent_hash,
            parent_height,
            recent_timestamps: VecDeque::new(),
            now,
            expected_pow_target: None,
            pow_verifier: None,
            prevote_fallback: None,
            seen_proposals: BTreeMap::new(),
            buffered_votes: BTreeMap::new(),
            prevoted_round: None,
            precommitted_round: None,
        }
    }

    /// The consensus mode for a proposal at `height`, from the
    /// pre-block `state` (Phase 13, contract §1, W2 brief item
    /// 1): the previous persisted state is `Pos` iff
    /// `state.transition_height` is `Some`, else `PowMining`;
    /// then [`evaluate_transition_from_thresholds`] with the
    /// state's total bonded stake, `height`, and the STATE's own
    /// thresholds (`transition_stake_threshold` /
    /// `transition_height_threshold`, genesis-plumbed).
    /// `Transitioned` = this height is the first PoS height.
    ///
    /// The thresholds come from the state, NOT the decided
    /// consensus constants (S = 100,000, H = 43,200): a state
    /// whose genesis thresholds differ (a test chain — e.g. the
    /// Phase 13 testnet's S = 100 / H = 200) fires here exactly
    /// where it fires in core (`State::transition_fires_at`)
    /// and where the node derives the mode
    /// (`mode_at_height` in sicash-node) — one derivation,
    /// three call sites. Deriving from the constants instead
    /// was the pre-integration divergence: at D ≈ 1 a PoS
    /// block's nonce-0 / max-target header verifies as a PoW
    /// solution by accident, so the chain only stalls after
    /// the transition once difficulty rises above 1.
    pub fn mode_for_height(state: &State, height: u64) -> TransitionState {
        let previous = match state.transition_height {
            Some(_) => TransitionState::Pos,
            None => TransitionState::PowMining,
        };
        evaluate_transition_from_thresholds(
            previous,
            state.total_bonded_stake().0,
            height,
            state.transition_stake_threshold as u128,
            state.transition_height_threshold,
        )
    }

    /// Supply the expected DAA target for the current height
    /// (Phase 13, contract §4 — the DAA-target plumbing, W2's
    /// choice: a setter on the engine). The node computes it
    /// with the ONE shared function
    /// `block_daa::pow_target_for_height(genesis_timestamp,
    /// parent_header)` from finalized history and sets it when
    /// the height advances (and at `open()`). The engine never
    /// invents its own target: without a set target, PoW
    /// proposals at heights above 0 are rejected (see
    /// [`Engine::expected_pow_target`]); height 0 always uses
    /// the max target and needs no setter.
    ///
    /// ```text
    /// // HOOK (Phase 13): the LWMA fallback trigger is
    /// // undecided — ASERT only, no switching. The trigger
    /// // lives where the target is CHOSEN, in
    /// // `block_daa::pow_target_for_height`, not here: this
    /// // setter only receives the chosen target.
    /// ```
    pub fn set_expected_pow_target(&mut self, target: [u8; 32]) {
        self.expected_pow_target = Some(target);
    }

    /// The expected DAA target set for the current height, if
    /// any (`None` until the node sets one, or after
    /// [`Engine::advance_height`] clears it).
    pub fn expected_pow_target(&self) -> Option<[u8; 32]> {
        self.expected_pow_target
    }

    /// The light RandomX verifier for `height`'s seed epoch,
    /// built lazily and cached per epoch (Phase 13): cache init
    /// costs seconds to tens of seconds on this VM (see ADR-094),
    /// a single verification hash ~130 ms, so a fresh verifier
    /// per proposal would make proposal handling seconds-slow. A verifier is bound to one seed
    /// epoch ([`epoch_for_height`]); crossing an epoch boundary
    /// rebuilds it.
    /// Build (if not already built) the light RandomX verifier
    /// for `height`'s seed epoch, on the caller's thread. The
    /// node calls this at open(), before the consensus loop
    /// starts: the verifier's cache init is slow, and building
    /// it lazily inside the first proposal validation blocks
    /// the loop mid-round (rounds desync, first proposal lands
    /// stale). A no-op when the verifier for this epoch is
    /// already built.
    pub fn warm_pow_verifier(&mut self, height: u64) -> Result<(), ProposalError> {
        self.pow_verifier_for(height).map(|_| ())
    }

    fn pow_verifier_for(&mut self, height: u64) -> Result<&PowVerifier, ProposalError> {
        let epoch = epoch_for_height(height);
        if self
            .pow_verifier
            .as_ref()
            .map_or(true, |(cached_epoch, _)| *cached_epoch != epoch)
        {
            let verifier = PowVerifier::for_height(height)
                .map_err(|_| ProposalError::BadPow("RandomX verifier setup failed"))?;
            self.pow_verifier = Some((epoch, verifier));
        }
        Ok(&self.pow_verifier.as_ref().unwrap().1)
    }

    /// Current height / round.
    pub fn height(&self) -> u64 {
        self.height
    }

    /// Current round.
    pub fn round(&self) -> u32 {
        self.round
    }

    /// The validator set for this height.
    pub fn validators(&self) -> &ValidatorSet {
        &self.validators
    }

    /// The designated proposer for a round (ADR-011).
    pub fn proposer_for(&self, round: u32) -> Option<Address> {
        self.validators
            .proposer_for(self.chain_id, self.height, round)
    }

    /// The finalized block, if this height is finalized.
    pub fn finalized(&self) -> Option<&FinalizedBlock> {
        self.finalized.as_ref()
    }

    /// Take the finalized block out of the engine (the node applies
    /// it to its state, then advances the engine with
    /// `advance_height`). Returns `None` when nothing is finalized.
    pub fn take_finalized(&mut self) -> Option<FinalizedBlock> {
        self.finalized.take()
    }

    /// Whether the engine currently holds a proposal for this
    /// round (whoever proposed it). The node uses it for the
    /// §4 L5 race line: a proposal held at propose time is the
    /// peer's, since our own proposal for this round is gated by
    /// `proposed_round` on the node side.
    pub fn has_proposal(&self) -> bool {
        self.proposal.is_some()
    }

    /// The proposal held for this round, if any. The node reads
    /// it at round end to retain a frozen tie-break winner's
    /// block across rounds (Part F fix, complement).
    pub fn proposal(&self) -> Option<&Proposal> {
        self.proposal.as_ref()
    }

    /// The locked block, when the node is locked. The node
    /// re-proposes this block while locked (Part F wedge fix,
    /// primary). Resolves the body from the lock's retained
    /// block, else from the validated-proposal cache /
    /// prevote fallback by locked hash (ADR-123): a lock taken
    /// in a round after the block was proposed retains no body
    /// of its own, but the body was validated and cached when
    /// the proposal arrived. `None` when unlocked, or when the
    /// locked hash's body was never validated by this node
    /// (a polka is a tally, not a proposal — the node then
    /// falls back to proposing mined blocks, as before).
    pub fn locked_block(&self) -> Option<&Block> {
        let locked = self.locked.as_ref()?;
        if let Some(block) = &locked.block {
            return Some(block);
        }
        self.resolve_proposal(locked.block_hash)
            .map(|p| &p.block)
    }

    /// The valid value (ADR-125): the block hash that most
    /// recently reached a prevote quorum in this node's
    /// local tally, with the round of that polka. `None`
    /// until a polka is observed at this height. Derived
    /// only from local equivocation-excluded tallies, never
    /// from a proposer claim.
    pub fn valid_value(&self) -> Option<(Hash, u32)> {
        self.valid_value
    }

    /// The valid value's block body, when this node holds it
    /// locally validated (slot, ADR-123 cache, or tie-break
    /// fallback — see `resolve_proposal`). `None` when no
    /// polka was observed, or when the polka'd block's
    /// proposal never reached this node: a polka is a tally,
    /// not a proposal, and the node never prevotes or
    /// re-proposes a hash it cannot resolve to a validated
    /// body.
    pub fn valid_value_block(&self) -> Option<&Block> {
        let (hash, _) = self.valid_value?;
        self.resolve_proposal(hash).map(|p| &p.block)
    }

    /// The valid value's hash when it may be prevoted right
    /// now (ADR-125): a polka was observed AND the block's
    /// body is locally validated AND its timestamp passes
    /// the Layer 2 future-drift policy against the local
    /// clock (the same check the slot-candidate prevote
    /// applies). `None` otherwise — in particular, a polka
    /// for a hash whose body this node does not hold is
    /// never prevoted.
    pub fn prevotable_valid_value(&self) -> Option<Hash> {
        let block = self.valid_value_block()?;
        if is_too_far_in_future(block.header.timestamp, self.now) {
            return None;
        }
        Some(block.hash())
    }

    /// The block this node should re-propose while the
    /// height is undecided (ADR-125 proposer duty, extending
    /// the Part F locked re-proposal): the valid value's
    /// block when it is prevotable and dominates the lock —
    /// no lock held, the lock is on the same block, or the
    /// polka round is strictly above the lock round (the
    /// same strict comparison the prevote unlock rule uses)
    /// — and otherwise the locked block. `None` when neither
    /// a prevotable valid value nor a locked block is held.
    /// The node re-proposes this block promptly instead of a
    /// freshly mined one, so the value the network already
    /// polka'd becomes a live proposal again in every round.
    pub fn repropose_block(&self) -> Option<&Block> {
        if let Some(hash) = self.prevotable_valid_value() {
            let (_, valid_round) = self.valid_value.expect("prevotable implies set");
            let dominates = match &self.locked {
                None => true,
                Some(locked) => {
                    hash == locked.block_hash || valid_round > locked.round
                }
            };
            if dominates {
                return self.valid_value_block();
            }
        }
        self.locked_block()
    }

    /// Proposals this node holds for the current height that
    /// a newly connected peer needs to realign (ADR-128
    /// catch-up gossip): the current round's slot proposal,
    /// plus the locally validated proposals behind the lock,
    /// the valid value, and the prevote fallback (the frozen
    /// tie-break winner's retained block), deduplicated by
    /// block hash, slot first. Every returned proposal passed
    /// full validation on this node (slot, ADR-123 cache, or
    /// fallback — see `resolve_proposal`); a locked or
    /// polka'd hash whose body was never validated locally
    /// resolves to nothing and is omitted — this node cannot
    /// hand a peer a body it does not hold. All entries are
    /// for the current height by construction (the slot, the
    /// cache, the fallback, the lock, and the valid value are
    /// per-height state, cleared on height advance), so the
    /// bundle can never leak a past height's traffic.
    pub fn catch_up_proposals(&self) -> Vec<Proposal> {
        let mut hashes: Vec<Hash> = Vec::new();
        if let Some(p) = &self.proposal {
            hashes.push(p.block.hash());
        }
        if let Some(locked) = &self.locked {
            if !hashes.contains(&locked.block_hash) {
                hashes.push(locked.block_hash);
            }
        }
        if let Some((hash, _)) = self.valid_value {
            if !hashes.contains(&hash) {
                hashes.push(hash);
            }
        }
        if let Some(p) = &self.prevote_fallback {
            let hash = p.block.hash();
            if !hashes.contains(&hash) {
                hashes.push(hash);
            }
        }
        hashes
            .iter()
            .filter_map(|h| self.resolve_proposal(*h).cloned())
            .collect()
    }

    /// This node's own signed votes for the current round
    /// (ADR-128 catch-up gossip): the prevote and the
    /// precommit, when cast, byte-identical to their original
    /// broadcasts. Only votes this node originated are ever
    /// re-sent — re-sending peers' votes would be gossip
    /// amplification, and a reconnecting peer reconstructs
    /// the same tallies from the own-votes in every peer's
    /// catch-up bundle. Past rounds' own votes are not
    /// included: the bundle's proposals realign the peer's
    /// round first (ADR-124 jump / ADR-127 cache), after
    /// which current-round votes tally normally.
    pub fn catch_up_votes(&self) -> Vec<SignedVote> {
        let mut out = Vec::new();
        for vote_type in [VoteType::Prevote, VoteType::Precommit] {
            if let Some(sv) = self.held_vote(&self.my_address, self.height, self.round, vote_type)
            {
                out.push(sv.clone());
            }
        }
        out
    }

    /// Set the prevote fallback to `proposal` (Part F fix,
    /// complement): the frozen tie-break winner's block, retained
    /// by the node from an earlier round. Only called by the node
    /// while a winner is frozen for this height; a no-op re-set
    /// of the same hash does not re-clone. The fallback is used
    /// ONLY as a prevote source when the engine holds no proposal
    /// this round — never for the first-seen decision.
    pub fn set_prevote_fallback(&mut self, proposal: &Proposal) {
        if self
            .prevote_fallback
            .as_ref()
            .map_or(false, |p| p.block.hash() == proposal.block.hash())
        {
            return;
        }
        self.prevote_fallback = Some(proposal.clone());
    }

    /// Clear the prevote fallback. The node calls this whenever
    /// no winner is frozen, the winner changes, or the retained
    /// block is no longer the winner.
    pub fn clear_prevote_fallback(&mut self) {
        self.prevote_fallback = None;
    }

    /// Prevote power tally for `round` (§4 L7): (choice, power)
    /// pairs, block hashes ascending, with the nil entry always
    /// present (power 0 when no nil prevote was cast), so the
    /// round-end line is diffable across nodes and rounds.
    pub fn prevote_tally(&self, round: u32) -> Vec<(Option<Hash>, u128)> {
        let mut tally = self.tally(round, VoteType::Prevote);
        let nil_power = tally.remove(&None).unwrap_or(0);
        let mut out: Vec<(Option<Hash>, u128)> = tally.into_iter().collect();
        out.push((None, nil_power));
        out
    }

    /// The choice (block hash, or nil) that holds a prevote
    /// quorum in `round`, if any (§4 L7 `polka=`).
    pub fn prevote_polka(&self, round: u32) -> Option<Option<Hash>> {
        let need = quorum_threshold(self.validators.total_power());
        self.tally(round, VoteType::Prevote)
            .into_iter()
            .find(|(_, power)| *power >= need)
            .map(|(choice, _)| choice)
    }

    /// Double-sign evidence observed at this height (and earlier
    /// heights, if the engine was carried over — the caller
    /// applies slashes and tracks what it already applied).
    pub fn evidence(&self) -> &[DoubleSignEvidence] {
        &self.evidence
    }

    /// Number of evidence keys recorded as applied (slashed from
    /// a finalized block). Exposed for the resource-bounds test:
    /// it grows with every distinct evidence ever applied, while
    /// the log itself stays bounded (ADR-052).
    pub fn applied_evidence_len(&self) -> usize {
        self.applied_evidence.len()
    }

    /// Drop evidence that has been applied and is older than
    /// [`EVIDENCE_PRUNE_AFTER_HEIGHTS`] heights (ADR-052,
    /// Q-16(b)). Evidence that has NOT been applied is NEVER
    /// dropped, however old: it may still be carried by a future
    /// honest proposer, and dropping it would silently strand a
    /// slashable offense. Called automatically from
    /// [`advance_height`]; also public so a node may prune
    /// explicitly (e.g. on a timer) without advancing.
    ///
    /// Pruning is local bookkeeping, not a consensus rule: the
    /// log is not part of the state and does not affect the state
    /// root, carrying evidence is a proposer-local choice, and
    /// application is idempotent per key. Two nodes with
    /// different pruning schedules still agree on every block and
    /// every state root. The rule is deterministic given the
    /// node's own finalized history (same history → same log),
    /// so it is reproducible, just not consensus-critical.
    pub fn prune_evidence(&mut self) {
        // Keep evidence whose offense height is within the last N
        // heights (offense at `h` is dropped once the current
        // height exceeds `h + N`), plus all unapplied evidence.
        let horizon = self.height.saturating_sub(EVIDENCE_PRUNE_AFTER_HEIGHTS);
        self.evidence.retain(|ev| {
            !self.applied_evidence.contains(&ev.key()) || ev.first.vote.height >= horizon
        });
    }

    /// The vote this engine already holds from `voter` for
    /// (`height`, `round`, `vote_type`), if any. Held votes are
    /// always for the current height, so any other height returns
    /// `None`. Used by the node's batch pre-scan (ADR-053) to
    /// detect a double-sign against an already-seen vote before
    /// any vote in the batch is applied.
    pub fn held_vote(
        &self,
        voter: &Address,
        height: u64,
        round: u32,
        vote_type: VoteType,
    ) -> Option<&SignedVote> {
        if height != self.height {
            return None;
        }
        let table = match vote_type {
            VoteType::Prevote => self.prevotes.get(&round),
            VoteType::Precommit => self.precommits.get(&round),
        };
        table.and_then(|votes| votes.get(voter))
    }

    /// Record double-sign evidence observed outside `on_vote`
    /// (ADR-053, Q-15): the caller holds two signed conflicting
    /// votes for one voter — e.g. a batch pre-scan found the pair
    /// in one inbox batch — and reports them here so the voter is
    /// marked equivocated *before* any vote in the batch is
    /// tallied. Returns `true` when the evidence was valid and
    /// recorded (or was already recorded); `false` when it does
    /// not verify or is about a future height. A `false` return
    /// is not an error: the caller just falls through to normal
    /// per-vote handling, which rejects the votes the same way
    /// `on_vote` always has. Evidence is deduplicated by key, so
    /// reporting the same violation twice adds no second log
    /// entry.
    ///
    /// Evidence about an *earlier* height is logged but does not
    /// mark the voter: the exclusion is per-height (ADR-013), so
    /// a past offense does not exclude the voter's votes at this
    /// height — but the evidence stays actionable for slashing
    /// (a proposer may carry evidence about any earlier height),
    /// so it belongs in the log. This is what a future
    /// evidence-gossip message (both votes bundled) would use: a
    /// node that advanced past the offense height can no longer
    /// build the evidence from its own (cleared) vote tables, so
    /// it can only learn it as a reported pair (ADR-053).
    pub fn record_evidence(&mut self, ev: &DoubleSignEvidence) -> bool {
        if verify_double_sign_evidence(self.chain_id, &ev.first, &ev.second).is_err() {
            return false;
        }
        if ev.first.vote.height > self.height {
            return false;
        }
        let voter = ev.first.vote.voter;
        if ev.first.vote.height == self.height && self.validators.contains(&voter) {
            self.equivocated.insert(voter);
        }
        if !self.evidence.iter().any(|e| e.key() == ev.key()) {
            self.evidence.push(ev.clone());
        }
        true
    }

    /// Update the node's local clock (explicit input).
    pub fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    /// Power tally for one (round, vote type): block hash (or nil)
    /// → voting power, counting only votes from validators with no
    /// observed double-sign evidence (ADR-013).
    fn tally(&self, round: u32, vote_type: VoteType) -> BTreeMap<Option<Hash>, u128> {
        let mut tally: BTreeMap<Option<Hash>, u128> = BTreeMap::new();
        let votes = match vote_type {
            VoteType::Prevote => self.prevotes.get(&round),
            VoteType::Precommit => self.precommits.get(&round),
        };
        if let Some(votes) = votes {
            for (voter, sv) in votes {
                if self.equivocated.contains(voter) {
                    continue;
                }
                let power = self.validators.power_of(voter);
                // Saturating (C8), matching `total_power`.
                let entry = tally.entry(sv.vote.block_hash).or_insert(0);
                *entry = entry.saturating_add(power);
            }
        }
        tally
    }

    /// True when `hash` (or nil) has a quorum of the given vote
    /// type in `round`, counting only non-equivocating voters.
    fn has_quorum(&self, round: u32, vote_type: VoteType, hash: Option<Hash>) -> bool {
        let have = self
            .tally(round, vote_type)
            .get(&hash)
            .copied()
            .unwrap_or(0);
        have >= quorum_threshold(self.validators.total_power())
    }

    /// Format one incoming-vote log line (§4 L4). On accept /
    /// duplicate / double-sign the running tally for that
    /// (round, type, choice) is included as `have/need`; on a
    /// buffered future-round vote the tally does not apply yet
    /// (the vote sits in the buffer, not the tally); on
    /// rejection the reason, with expected/got for round/height
    /// mismatches — the `WrongRound` case is what shows votes
    /// dying to round offsets.
    fn vote_recv_line(&self, vote: &Vote, outcome: &VoteOutcome) -> String {
        let head = vote_line_head("recv", vote);
        match outcome {
            VoteOutcome::Buffered => {
                format!("{head} outcome=buffered")
            }
            VoteOutcome::Accepted | VoteOutcome::Duplicate | VoteOutcome::DoubleSign(_) => {
                let have = self
                    .tally(vote.round, vote.vote_type)
                    .get(&vote.block_hash)
                    .copied()
                    .unwrap_or(0);
                let need = quorum_threshold(self.validators.total_power());
                let outcome_name = match outcome {
                    VoteOutcome::Accepted => "accepted",
                    VoteOutcome::Duplicate => "duplicate",
                    VoteOutcome::DoubleSign(_) => "doublesign",
                    VoteOutcome::Buffered => unreachable!(),
                    VoteOutcome::Rejected(_) => unreachable!(),
                };
                format!("{head} outcome={outcome_name} tally={have}/{need}")
            }
            VoteOutcome::Rejected(reason) => {
                let mut line = format!(
                    "{head} outcome=rejected reason={}",
                    reject_reason_name(reason)
                );
                match reason {
                    VoteRejectReason::WrongHeight { expected, got } => {
                        line.push_str(&format!(" expected={expected} got={got}"));
                    }
                    VoteRejectReason::WrongRound { expected, got } => {
                        line.push_str(&format!(" expected={expected} got={got}"));
                    }
                    _ => {}
                }
                line
            }
        }
    }

    /// True when a prevote quorum (polka) for `hash` exists in any
    /// round strictly between `low_exclusive` and `high_exclusive`.
    /// Used by the lock rule (ADR-014).
    fn has_polka_between(&self, hash: Hash, low_exclusive: u32, high_exclusive: u32) -> bool {
        let mut round = low_exclusive.saturating_add(1);
        while round < high_exclusive {
            if self.has_quorum(round, VoteType::Prevote, Some(hash)) {
                return true;
            }
            round = round.saturating_add(1);
        }
        false
    }

    /// Refresh the valid value after a prevote-tally mutation
    /// at `round` (ADR-125): if the round's equivocation-
    /// excluded tally now holds a polka for a block, record
    /// `(hash, round)` as the valid value, keeping the
    /// maximum polka round. A nil polka never sets the valid
    /// value (it is a quorum for no block). Called from every
    /// point where a prevote tally mutates —
    /// `insert_current_round_vote` (live votes and buffered
    /// replay, including the C6 own-vote restore path),
    /// `insert_past_round_prevote` (ADR-127: retained
    /// past-round evidence — the round need not be the
    /// current one; a polka completed late records with
    /// its true, past round, and the max-round keeping
    /// means an older polka can never displace a newer
    /// valid value), `record_own_vote`, and
    /// `record_own_signed_vote` — so
    /// no polka can become visible locally without being
    /// recorded. Equivocation detection only ever removes
    /// counted power, so it cannot create a polka and needs
    /// no refresh; a polka recorded here is not retracted if
    /// a voter is later detected equivocating (the raw votes
    /// existed, and finality still requires a current-round
    /// precommit quorum in the excluded tally — the same
    /// basis Tendermint's validValue rests on).
    fn refresh_valid_value(&mut self, round: u32) {
        if let Some(Some(hash)) = self.prevote_polka(round) {
            let keep_max = self
                .valid_value
                .map_or(true, |(_, valid_round)| round >= valid_round);
            if keep_max {
                self.valid_value = Some((hash, round));
            }
        }
    }

    /// Validate a proposal's attached double-sign evidence
    /// (ADR-015, ADR-027). Every evidence must be cryptographically
    /// valid (both votes verify and conflict), about this height or
    /// an earlier one, and about a voter whose evidence is
    /// actionable: in the current bonded set, or holding locked
    /// unbonding stake within the evidence window
    /// (`ValidatorSet::evidence_admissible`). The checks are
    /// deterministic given the height and the set, so every honest
    /// node agrees on whether a proposal's evidence is actionable.
    /// Evidence about a validator whose stake has already been
    /// returned, or whose window has expired, is rejected — there
    /// is nothing left to slash, and spendable balances are never
    /// slashed (ADR-023).
    fn validate_evidence(
        &self,
        evidence: &[DoubleSignEvidence],
        height: u64,
    ) -> Result<(), ProposalError> {
        for ev in evidence {
            verify_double_sign_evidence(self.chain_id, &ev.first, &ev.second)
                .map_err(|_| ProposalError::InvalidEvidence("votes do not verify or conflict"))?;
            if ev.first.vote.height > height {
                return Err(ProposalError::InvalidEvidence(
                    "evidence is about a future height",
                ));
            }
            if !self.validators.evidence_admissible(&ev.first.vote.voter) {
                return Err(ProposalError::InvalidEvidence(
                    "evidence voter is not in the validator set and holds no slashable unbonding stake",
                ));
            }
        }
        Ok(())
    }

    /// True when double-sign evidence is actionable for a
    /// proposer to carry (Phase 5, ADR-027): the voter is in the
    /// bonded set or holds locked unbonding stake within the
    /// evidence window. Membership/window only — the evidence in
    /// the engine's log was already cryptographically verified
    /// when observed, so this does not re-verify signatures.
    /// The sim harness and the real node filter their carried
    /// evidence through this, so they never propose evidence
    /// every receiver would reject.
    pub fn evidence_actionable(&self, ev: &DoubleSignEvidence) -> bool {
        ev.first.vote.height <= self.height
            && self.validators.evidence_admissible(&ev.first.vote.voter)
    }

    /// Validate a proposal's block against the node's local state
    /// and the timestamp rule. Shared by `on_proposal` for the
    /// current round and for round jumps, and by
    /// `adopt_finalized` for sync (with `check_pow = false` —
    /// see that function's comment for why sync trusts
    /// finality for the RandomX work).
    ///
    /// Phase 13 (contract §5): in PoW mode (`mode.is_pow_
    /// mining()`), the block's PoW solution is verified on
    /// receipt — (a) `header.target` must equal the expected
    /// DAA target for this height (supplied by the node; the
    /// engine never invents one), and (b) the light verifier
    /// (`PowVerifier`, fast; full mode is never used for
    /// validation) must accept `encode_without_nonce() ||
    /// nonce`. In PoS mode a block carrying PoW fields (a
    /// non-zero nonce or a non-max target) is a mode mismatch.
    /// The check runs BEFORE `apply_block`, so an unverified
    /// proposal never reaches the state.
    fn validate_proposal_block(
        &mut self,
        proposal: &Proposal,
        state: &State,
        mode: TransitionState,
        check_pow: bool,
    ) -> Result<(), ProposalError> {
        if proposal.block.header.chain_id != self.chain_id {
            return Err(ProposalError::WrongChainId {
                expected: self.chain_id,
                got: proposal.block.header.chain_id,
            });
        }
        // B3 (ADR-056): the block must speak this binary's
        // protocol version. Checked next to the chain-id check:
        // a foreign-version block is ignored, never applied.
        if proposal.block.header.protocol_version != sicash_core::PROTOCOL_VERSION {
            return Err(ProposalError::WrongProtocolVersion {
                expected: sicash_core::PROTOCOL_VERSION,
                got: proposal.block.header.protocol_version,
            });
        }
        if proposal.block.header.height != self.height {
            return Err(ProposalError::WrongBlockHeight {
                expected: self.height,
                got: proposal.block.header.height,
            });
        }
        if proposal.block.header.prev_hash != self.parent_hash {
            return Err(ProposalError::WrongPrevHash {
                expected: self.parent_hash,
                got: proposal.block.header.prev_hash,
            });
        }
        // No check that the block header's proposer matches the
        // proposal's proposer: a round's proposer may *re-propose*
        // a block built by an earlier round's proposer (the valid
        // value, ADR-014). The block header records who built the
        // block; the proposal records who is (re-)proposing it in
        // this round, and only the round's designated proposer may
        // do that (checked in `on_proposal`) — except in PoW mode
        // (Phase 13, contract §5), where ANY proposer with a
        // valid PoW solution is acceptable.
        // Phase 13 (contract §5): PoW validity / PoS mode
        // mismatch, checked on receipt (see the fn docs). In PoW
        // mode the designated-proposer check in `on_proposal`
        // is skipped, so this is the gate that keeps an
        // arbitrary proposer honest: without a valid solution
        // the block is rejected here.
        if check_pow {
            if mode.is_pow_mining() {
                let expected = match self.expected_pow_target {
                    Some(target) => target,
                    // Height 0 always uses the max target
                    // (contract §4): no setter needed.
                    None if proposal.block.header.height == 0 => [0xFF; 32],
                    None => {
                        return Err(ProposalError::BadPow(
                            "no expected PoW target set by the node for this height",
                        ));
                    }
                };
                if proposal.block.header.target != expected {
                    return Err(ProposalError::BadPow(
                        "header target is not the expected DAA target",
                    ));
                }
                let valid = {
                    let verifier = self.pow_verifier_for(proposal.block.header.height)?;
                    verifier
                        .verify(
                            &proposal.block.header.encode_without_nonce(),
                            proposal.block.header.nonce,
                            &proposal.block.header.target,
                        )
                        .map_err(|_| {
                            ProposalError::BadPow("RandomX verification failed")
                        })?
                };
                if !valid {
                    return Err(ProposalError::BadPow(
                        "RandomX hash does not meet the target",
                    ));
                }
            } else {
                if proposal.block.header.nonce != 0 {
                    return Err(ProposalError::ModeMismatch(
                        "PoW nonce on a PoS-height block",
                    ));
                }
                if proposal.block.header.target != [0xFF; 32] {
                    return Err(ProposalError::ModeMismatch(
                        "non-max PoW target on a PoS-height block",
                    ));
                }
            }
        }
        // C9: live proposal admission enforces the Layer 2
        // future bound. A block stamped more than
        // MAX_FUTURE_DRIFT_SECS ahead of the local clock is
        // refused here — in `on_proposal` and in
        // `check_proposal_valid` alike (both pass
        // `check_pow = true`) — so it can never be accepted,
        // prevoted, or recorded as a tie-break candidate. This
        // closes the freeze-on-an-unprevotable-winner stall:
        // previously such a block was a trusted candidate that
        // every honest node prevoted nil, so its freeze could
        // never form a polka. The adopt/sync path
        // (`check_pow = false`) is exempt: a block that already
        // finalized elsewhere validates regardless of this
        // node's clock — finality never depends on one clock.
        if check_pow && is_too_far_in_future(proposal.block.header.timestamp, self.now) {
            return Err(ProposalError::TooFarInFuture {
                timestamp: proposal.block.header.timestamp,
                now: self.now,
            });
        }
        // Layer 1 timestamp rule (ADR-010): strictly greater than
        // the median-time-past of the last 11 finalized blocks.
        let ancestors: Vec<u64> = self.recent_timestamps.iter().copied().collect();
        validate_timestamp(proposal.block.header.timestamp, &ancestors)
            .map_err(ProposalError::Timestamp)?;
        // The block must apply to the local state (signatures,
        // nonces, balances, roots — ADR-008, on a scratch copy).
        let mut scratch = state.clone();
        let ctx = BlockContext {
            chain_id: self.chain_id,
            prev_height: self.parent_height,
            prev_hash: self.parent_hash,
        };
        scratch
            .apply_block(&proposal.block, &ctx)
            .map_err(ProposalError::InvalidBlock)?;
        Ok(())
    }

    /// Handle a proposal. The first valid proposal for a round
    /// wins; a valid proposal for a *higher* round moves the engine
    /// to that round first. A proposal for a lower round within
    /// the evidence window is validated and cached without
    /// competing (ADR-127, outcome still `WrongRound`); below
    /// the window, from the wrong proposer, or with an invalid
    /// block, it is rejected outright.
    ///
    /// Phase 13 (contract §5): in PoW mode at this height the
    /// designated-proposer check is SKIPPED (all rounds — a
    /// mined proposal is acceptable at whatever round the engine
    /// is on); acceptance is gated on the PoW validity check in
    /// `validate_proposal_block` instead. In PoS mode the
    /// designated-proposer rule is unchanged.
    pub fn on_proposal(&mut self, proposal: Proposal, state: &State) -> ProposalOutcome {
        if self.finalized.is_some() {
            return ProposalOutcome::Rejected(ProposalError::AlreadyFinalized);
        }
        if proposal.height != self.height {
            return ProposalOutcome::Rejected(ProposalError::WrongHeight {
                expected: self.height,
                got: proposal.height,
            });
        }
        if proposal.round < self.round {
            // ADR-127: a past-round proposal within the
            // evidence window is validated and cached
            // WITHOUT touching the slot or the round, so a
            // valid value learned from past-round prevote
            // evidence can resolve its body locally (the
            // no-body guard would otherwise block the
            // prevote forever — live Part K height 1864,
            // where the ahead node's copy of the polka'd
            // block died here unvalidated). The outcome
            // stays WrongRound, exactly as before this
            // path existed: like ADR-123's
            // DuplicateProposal, the body is retained but
            // the proposal does not compete for the
            // current round, is not a tie-break candidate,
            // and moves nothing. Validation is the full
            // live-admission validation (designated
            // proposer for the proposal's own round in
            // PoS mode, evidence, block incl. PoW and the
            // C9 future bound), so only bodies a
            // current-round proposal would have needed
            // ever enter the cache.
            if proposal.round
                < self.round.saturating_sub(MAX_PAST_ROUND_EVIDENCE)
            {
                return ProposalOutcome::Rejected(ProposalError::WrongRound {
                    expected: self.round,
                    got: proposal.round,
                });
            }
            let mode = Self::mode_for_height(state, proposal.height);
            if mode.is_pos()
                && self.proposer_for(proposal.round) != Some(proposal.proposer)
            {
                return ProposalOutcome::Rejected(ProposalError::WrongProposer {
                    expected: self
                        .proposer_for(proposal.round)
                        .unwrap_or(Address([0u8; 32])),
                    got: proposal.proposer,
                });
            }
            if let Err(e) = self.validate_evidence(&proposal.evidence, proposal.height) {
                return ProposalOutcome::Rejected(e);
            }
            if let Err(e) = self.validate_proposal_block(&proposal, state, mode, true) {
                return ProposalOutcome::Rejected(e);
            }
            self.cache_proposal(&proposal);
            // A precommit quorum for this hash may already
            // be pending on exactly this body (ADR-123).
            self.maybe_finalize_pending();
            return ProposalOutcome::Rejected(ProposalError::WrongRound {
                expected: self.round,
                got: proposal.round,
            });
        }
        // ADR-124: the pre-validation ceiling is
        // MAX_VALIDATED_ROUND_JUMP, not the 64-round vote
        // cap. The jump path below fully validates the
        // proposal (designated proposer in PoS mode,
        // evidence, block incl. PoW) before jumping, so a
        // far-round proposal that reaches the jump has paid
        // the validation cost the 64 cap was proxying for.
        // Rejecting it at 64 stranded restarted engines
        // whose peers had advanced further (Part K height
        // 531). The million-round ceiling still stops a
        // drag to u32::MAX.
        if proposal.round > self.round.saturating_add(MAX_VALIDATED_ROUND_JUMP) {
            return ProposalOutcome::Rejected(ProposalError::WrongRound {
                expected: self.round,
                got: proposal.round,
            });
        }
        // Phase 13: the mode for this height, from the pre-block
        // state (see `mode_for_height`). It decides both the
        // proposer rule and the PoW/mode-mismatch checks below.
        let mode = Self::mode_for_height(state, proposal.height);
        if proposal.round > self.round {
            // Round jump: only a proposal from the designated
            // proposer for that round, with a valid block, moves
            // the engine — except in PoW mode, where ANY proposer
            // with a valid PoW solution may move it. An invalid
            // higher-round proposal is rejected and the engine
            // stays where it is.
            if mode.is_pos()
                && self.proposer_for(proposal.round) != Some(proposal.proposer)
            {
                return ProposalOutcome::Rejected(ProposalError::WrongProposer {
                    expected: self
                        .proposer_for(proposal.round)
                        .unwrap_or(Address([0u8; 32])),
                    got: proposal.proposer,
                });
            }
            if let Err(e) = self.validate_evidence(&proposal.evidence, proposal.height) {
                return ProposalOutcome::Rejected(e);
            }
            if let Err(e) = self.validate_proposal_block(&proposal, state, mode, true) {
                return ProposalOutcome::Rejected(e);
            }
            // ADR-123: retain the validated body for the whole
            // height, not just this round's slot.
            self.cache_proposal(&proposal);
            self.jump_to_round(proposal.round);
            self.proposal = Some(proposal);
            self.maybe_finalize_pending();
            return ProposalOutcome::Accepted;
        }
        // Current round. In PoS mode the designated-proposer
        // rule is unchanged; in PoW mode it is skipped (the PoW
        // validity check in `validate_proposal_block` is the
        // gate instead).
        if mode.is_pos() && self.proposer_for(self.round) != Some(proposal.proposer) {
            return ProposalOutcome::Rejected(ProposalError::WrongProposer {
                expected: self.proposer_for(self.round).unwrap_or(Address([0u8; 32])),
                got: proposal.proposer,
            });
        }
        // ADR-123: validate BEFORE the slot decision, and cache
        // every proposal that passes. The old order returned
        // `DuplicateProposal` for a competing proposal without
        // validating it and discarded its body; when that
        // competitor later won the tie-break and reached a
        // precommit quorum, no node held its body, every lock
        // was orphaned (`block: None`), and finalization
        // starved on `pending_finality` (live Part J height
        // 9413). Validation first costs one block validation
        // per competing proposal (split rounds only — the same
        // validation the node used to run afterwards through
        // `check_proposal_valid` for tie-break candidates).
        if let Err(e) = self.validate_evidence(&proposal.evidence, proposal.height) {
            return ProposalOutcome::Rejected(e);
        }
        if let Err(e) = self.validate_proposal_block(&proposal, state, mode, true) {
            return ProposalOutcome::Rejected(e);
        }
        self.cache_proposal(&proposal);
        if let Some(existing) = &self.proposal {
            if existing.block.hash() == proposal.block.hash() {
                return ProposalOutcome::Accepted; // Idempotent.
            }
            let existing = existing.block.hash();
            // The competing body stays cached (ADR-123). If a
            // precommit quorum for it was already observed, the
            // pending finality resolves from the cache now
            // instead of waiting for a re-proposal that an
            // orphaned lock could never make.
            self.maybe_finalize_pending();
            return ProposalOutcome::Rejected(ProposalError::DuplicateProposal { existing });
        }
        self.proposal = Some(proposal);
        self.maybe_finalize_pending();
        ProposalOutcome::Accepted
    }

    /// Retain a fully-validated proposal's body for the rest of
    /// this height (ADR-123). Callers must have run BOTH
    /// `validate_evidence` and `validate_proposal_block`
    /// successfully — only validated bodies may ever be
    /// finalized from the cache, and finality still requires a
    /// precommit quorum for the hash. First validated copy
    /// wins: a re-proposal of the same block (e.g. a locked
    /// re-proposal carrying different evidence) does not
    /// replace the cached copy, matching the first-seen rule
    /// the slot already applied. Cap: insert while the cache
    /// holds fewer than [`MAX_SEEN_PROPOSALS`] entries; at the
    /// cap, still insert the hashes finalization may need —
    /// the pending-finality hash, the locked hash, and the
    /// retained tie-break winner (`prevote_fallback`) — and
    /// skip caching anything else (the proposal's outcome is
    /// unaffected either way).
    fn cache_proposal(&mut self, proposal: &Proposal) {
        let hash = proposal.block.hash();
        if self.seen_proposals.contains_key(&hash) {
            return;
        }
        let priority = self.pending_finality == Some(hash)
            || self
                .locked
                .as_ref()
                .map_or(false, |l| l.block_hash == hash)
            // ADR-125: the valid value's body is one
            // finalization may need (it is the block the
            // network already polka'd) — cache it even at
            // the cap, like the locked hash.
            || self
                .valid_value
                .map_or(false, |(valid_hash, _)| valid_hash == hash)
            || self
                .prevote_fallback
                .as_ref()
                .map_or(false, |p| p.block.hash() == hash);
        if self.seen_proposals.len() < MAX_SEEN_PROPOSALS || priority {
            self.seen_proposals.insert(hash, proposal.clone());
        }
    }

    /// Resolve a validated proposal by block hash (ADR-123):
    /// the current round's slot first (preserving the evidence
    /// choice finalization always made when the slot matched),
    /// then the per-height validated cache, then the retained
    /// tie-break winner. Every source holds only proposals
    /// that passed full validation on this node.
    fn resolve_proposal(&self, hash: Hash) -> Option<&Proposal> {
        if let Some(p) = &self.proposal {
            if p.block.hash() == hash {
                return Some(p);
            }
        }
        if let Some(p) = self.seen_proposals.get(&hash) {
            return Some(p);
        }
        self.prevote_fallback
            .as_ref()
            .filter(|p| p.block.hash() == hash)
    }

    /// The validated block body for `hash`, if this node holds
    /// it in any retained form (ADR-123 lock retention).
    fn resolve_block_body(&self, hash: Hash) -> Option<Block> {
        self.resolve_proposal(hash).map(|p| p.block.clone())
    }

    /// Validate a proposal WITHOUT touching any round or proposal
    /// state (no first-seen side effect, no round jump): the same
    /// height / round / proposer / evidence / block checks
    /// `on_proposal` runs, in the same order, minus the
    /// first-seen decision itself.
    ///
    /// ADR-107 (tie-break): the tie-break may only trust a
    /// competitor that is actually valid — otherwise any peer
    /// could freeze the tie-break on a garbage hash (one
    /// tiny-hash invalid proposal per round) and stall the
    /// height while standing the honest nodes down. The node
    /// therefore re-validates a duplicate-rejected competitor
    /// through here before recording it as a tie-break
    /// candidate. (Since ADR-123 `on_proposal` itself validates
    /// before the slot decision, so a `DuplicateProposal`
    /// rejection already implies validity; this re-check is
    /// retained as the node's independent confirmation and
    /// stays a pure check — it never caches, never touches the
    /// slot, and acceptance still goes through `on_proposal`
    /// alone, so this changes no consensus rule and no vote
    /// path.)
    pub fn check_proposal_valid(
        &mut self,
        proposal: &Proposal,
        state: &State,
    ) -> Result<(), ProposalError> {
        if proposal.height != self.height {
            return Err(ProposalError::WrongHeight {
                expected: self.height,
                got: proposal.height,
            });
        }
        if proposal.round < self.round {
            return Err(ProposalError::WrongRound {
                expected: self.round,
                got: proposal.round,
            });
        }
        // ADR-124: the same validated-jump ceiling
        // `on_proposal` enforces — a proposal that passes
        // the full validation below is a trusted candidate
        // at any round up to the ceiling.
        if proposal.round > self.round.saturating_add(MAX_VALIDATED_ROUND_JUMP) {
            return Err(ProposalError::WrongRound {
                expected: self.round,
                got: proposal.round,
            });
        }
        let mode = Self::mode_for_height(state, proposal.height);
        if mode.is_pos()
            && self.proposer_for(proposal.round) != Some(proposal.proposer)
        {
            return Err(ProposalError::WrongProposer {
                expected: self
                    .proposer_for(proposal.round)
                    .unwrap_or(Address([0u8; 32])),
                got: proposal.proposer,
            });
        }
        self.validate_evidence(&proposal.evidence, proposal.height)?;
        self.validate_proposal_block(proposal, state, mode, true)
    }

    /// Resume the round counter from the persisted
    /// last-signed vote after a restart (ADR-124). The
    /// node's restart guard refuses any vote behind the
    /// persisted (height, round) order — correct for
    /// double-sign safety — but a fresh engine starts at
    /// round 0, so without this the node cannot vote at
    /// all until its round counter climbs past the
    /// persisted round on timeouts alone (live Part K
    /// stall at height 531: persisted rounds ~394-512,
    /// ~15 minutes of vote blackout after a coordinated
    /// restart). Resuming the counter at the persisted
    /// round makes the next castable vote exactly the
    /// next legal one. Startup only: the engine must not
    /// have cast or received votes yet. The caller records
    /// the persisted vote right after (tally + lock
    /// restore) via `record_own_signed_vote`.
    pub fn resume_at_round(&mut self, round: u32) {
        debug_assert!(
            self.prevotes.is_empty()
                && self.precommits.is_empty()
                && self.proposal.is_none()
                && self.finalized.is_none(),
            "resume_at_round is a startup-only operation"
        );
        if round > self.round {
            self.round = round;
        }
    }

    /// Move to a higher round, clearing per-round proposal and
    /// vote flags. Locks, vote history (needed for the polka
    /// checks), equivocation marks, and evidence are kept.
    /// Buffered votes for the new round are replayed into the
    /// live tally (ADR-111); buffered prevotes for rounds
    /// left behind are retained as past-round evidence
    /// (ADR-127), other left-behind votes are dropped.
    fn jump_to_round(&mut self, round: u32) {
        debug_assert!(round > self.round);
        debug_assert!(
            round <= self.round.saturating_add(MAX_VALIDATED_ROUND_JUMP),
            "every jump path enforces the MAX_VALIDATED_ROUND_JUMP ceiling (ADR-124)"
        );
        self.round = round;
        self.proposal = None;
        self.prevoted_round = None;
        self.precommitted_round = None;
        self.replay_buffered_votes();
    }

    /// This node's prevote for the current round, if it has one to
    /// cast. Returns `None` when the node should wait (no proposal
    /// yet and not locked). At most one prevote per round: a second
    /// call returns `None`. The caller signs and broadcasts the
    /// returned vote; the vote is recorded in the tally immediately.
    pub fn take_prevote(&mut self) -> Option<Vote> {
        if self.finalized.is_some() || self.prevoted_round == Some(self.round) {
            return None;
        }
        // C6: an own prevote already in the tally (received via
        // gossip after a restart) means this node already signed
        // one for this round — never cast a second.
        if self.own_vote_held(VoteType::Prevote) {
            self.mark_own_voted(VoteType::Prevote);
            return None;
        }
        let choice = self.prevote_choice()?;
        self.prevoted_round = Some(self.round);
        // Record the node's own vote immediately, as if
        // self-delivered, so the tally includes it.
        let vote = Vote {
            voter: self.my_address,
            height: self.height,
            round: self.round,
            vote_type: VoteType::Prevote,
            block_hash: choice,
        };
        self.record_own_vote(&vote);
        // §4 L1: the node's own prevote, with whether it is
        // prevoting the locked value.
        let locked = self
            .locked
            .as_ref()
            .map_or(false, |l| Some(l.block_hash) == choice);
        eprintln!("{}", vote_cast_prevote_line(&vote, locked));
        Some(vote)
    }

    /// The prevote this node would cast, without recording it.
    /// Lock rule (ADR-014) + valid value (ADR-125) + Layer 2
    /// future-drift policy (ADR-010):
    /// - Locked on L (lock round lr): prevote L, unless the
    ///   valid value V is prevotable with a polka round
    ///   strictly above lr (then prevote V — the unlock), or
    ///   a polka for the proposed block exists in a round
    ///   strictly above lr (the pre-ADR-125 slot-candidate
    ///   exception, kept so behaviour is identical or
    ///   stronger: a slotted candidate with a polka in
    ///   (lr, now) is normally the valid value already, and
    ///   the exception still covers the corner where the
    ///   valid value's body is not held but the candidate's
    ///   is). A polka at round == lr never unlocks.
    /// - Not locked, valid value prevotable: prevote it,
    ///   whether the slot is empty or holds a different
    ///   block. The network already polka'd this value once;
    ///   prevoting it again is what lets a later round form
    ///   the precommit quorum the polka round missed (live
    ///   Part K height 891: without this, an unlocked node
    ///   whose precommit was burned by a timeout prevoted
    ///   nil against the locked majority for 118 rounds).
    /// - Not locked, no prevotable valid value: prevote the
    ///   proposal, unless its timestamp is more than 120s
    ///   ahead of the local clock (then nil), or there is no
    ///   proposal yet (then wait — `None`).
    /// - Not locked, no proposal, but a prevote fallback is set
    ///   (Part F fix, complement: the frozen tie-break winner's
    ///   block retained from an earlier round): prevote the
    ///   fallback, subject to the same future-timestamp rule.
    ///   Without this, a stood-down loser prevotes nil in any
    ///   round the winner's re-proposal misses (live round 1227),
    ///   even though it holds the winner's block.
    fn prevote_choice(&self) -> Option<Option<Hash>> {
        let candidate = self.proposal.as_ref().map(|p| p.block.hash());
        if let Some(locked) = &self.locked {
            if candidate == Some(locked.block_hash) {
                return Some(Some(locked.block_hash));
            }
            // ADR-125 unlock: a prevotable valid value whose
            // polka round is strictly above the lock round
            // releases the lock. The strict comparison is the
            // safety rule — a polka at the lock round itself
            // (vr == lr) must never unlock.
            if let Some(valid) = self.prevotable_valid_value() {
                let (_, valid_round) =
                    self.valid_value.expect("prevotable implies set");
                if valid != locked.block_hash && valid_round > locked.round {
                    return Some(Some(valid));
                }
            }
            if let Some(c) = candidate {
                if self.has_polka_between(c, locked.round, self.round) {
                    return Some(Some(c));
                }
            }
            return Some(Some(locked.block_hash));
        }
        // ADR-125: an unlocked node prevotes the valid value
        // over any slot candidate or fallback. The body must
        // resolve locally and pass the future-timestamp
        // check (`prevotable_valid_value`) — a hash known
        // only from the tally is never prevoted.
        if let Some(valid) = self.prevotable_valid_value() {
            return Some(Some(valid));
        }
        match candidate {
            None => match &self.prevote_fallback {
                None => None, // No proposal yet: wait.
                Some(p) => {
                    if is_too_far_in_future(p.block.header.timestamp, self.now) {
                        Some(None) // Layer 2 policy: refuse to prevote it.
                    } else {
                        Some(Some(p.block.hash()))
                    }
                }
            },
            Some(c) => {
                let ts = self.proposal.as_ref().unwrap().block.header.timestamp;
                if is_too_far_in_future(ts, self.now) {
                    Some(None) // Layer 2 policy: refuse to prevote it.
                } else {
                    Some(Some(c))
                }
            }
        }
    }

    /// Force a prevote (round timeout): prevote the locked
    /// value if locked; else the valid value when it is
    /// prevotable (ADR-125 — an unlocked node that holds a
    /// polka'd block must not burn its prevote on nil just
    /// because the round timed out before a re-proposal
    /// arrived; that nil was half of the height-891 split);
    /// else nil. Returns `None` when the node already
    /// prevoted this round.
    pub fn prevote_timeout(&mut self) -> Option<Vote> {
        if self.finalized.is_some() || self.prevoted_round == Some(self.round) {
            return None;
        }
        // C6: same recast guard as `take_prevote`.
        if self.own_vote_held(VoteType::Prevote) {
            self.mark_own_voted(VoteType::Prevote);
            return None;
        }
        let choice = match &self.locked {
            Some(locked) => Some(locked.block_hash),
            None => self.prevotable_valid_value(),
        };
        self.prevoted_round = Some(self.round);
        let vote = Vote {
            voter: self.my_address,
            height: self.height,
            round: self.round,
            vote_type: VoteType::Prevote,
            block_hash: choice,
        };
        self.record_own_vote(&vote);
        // §4 L3: forced (timeout) prevote — distinguishes
        // "waited, then nil/locked" from "polka-driven".
        eprintln!("{}", vote_timeout_line(&vote));
        Some(vote)
    }

    /// True when the tally already holds this node's own vote
    /// for the current round and `vote_type` — cast by this
    /// engine, or received back over gossip after a restart
    /// (C6). Either way the node has already signed a vote for
    /// this (round, type) and must never cast a second one.
    fn own_vote_held(&self, vote_type: VoteType) -> bool {
        let table = match vote_type {
            VoteType::Prevote => self.prevotes.get(&self.round),
            VoteType::Precommit => self.precommits.get(&self.round),
        };
        table.map_or(false, |votes| votes.contains_key(&self.my_address))
    }

    /// Mark this node's own vote for the current round as cast
    /// (C6): the in-memory half of the never-double-sign guard.
    /// Called when an own vote is observed in the tally by any
    /// path, so `take_prevote` / `take_precommit` (and their
    /// timeout forms) refuse to recast even when the RAM flags
    /// were lost to a restart and the vote arrived via gossip.
    fn mark_own_voted(&mut self, vote_type: VoteType) {
        match vote_type {
            VoteType::Prevote => self.prevoted_round = Some(self.round),
            VoteType::Precommit => self.precommitted_round = Some(self.round),
        }
    }

    /// Restore the lock implied by an own precommit for `hash`
    /// observed in the tally (C6): the same lock `take_precommit`
    /// sets when casting, retaining the block when the proposal
    /// for it is held (Part F fix).
    fn restore_own_lock(&mut self, hash: Hash) {
        // ADR-123: same body resolution as `take_precommit`
        // (slot → validated cache → tie-break fallback), so a
        // lock restored after a restart is not orphaned when
        // the block was proposed in an earlier round.
        let block = self.resolve_block_body(hash);
        self.locked = Some(LockedValue {
            block_hash: hash,
            round: self.round,
            block,
        });
    }

    /// Record the node's own vote in the tally (unsigned; the
    /// caller signs and broadcasts it separately). Own votes are
    /// never double-signs: the engine casts at most one vote per
    /// (round, type).
    fn record_own_vote(&mut self, vote: &Vote) {
        let table = match vote.vote_type {
            VoteType::Prevote => &mut self.prevotes,
            VoteType::Precommit => &mut self.precommits,
        };
        // C6: never overwrite a held own vote. If the tally
        // already holds this voter's vote for the round (cast
        // before a restart and received back via gossip, or a
        // real signed vote repaired by
        // `record_own_signed_vote`), that first vote stands —
        // overwriting it with a new placeholder would hide a
        // conflict and let the caller broadcast a second,
        // conflicting signed vote.
        let round_votes = table.entry(vote.round).or_default();
        if round_votes.contains_key(&vote.voter) {
            return;
        }
        // The caller must have supplied a signature for broadcast;
        // the tally only needs the vote body, so a placeholder
        // signed vote is stored. Signature verification is not
        // applied to own votes (they were never received over the
        // wire).
        let placeholder = SignedVote {
            vote: vote.clone(),
            signature: [0u8; 64],
            public_key: [0u8; 32],
        };
        round_votes.insert(vote.voter, placeholder);
        // ADR-125: the node's own prevote counts in the tally
        // the moment it is recorded — if it completes a
        // polka, the valid value must record it now.
        if vote.vote_type == VoteType::Prevote {
            self.refresh_valid_value(vote.round);
        }
    }

    /// Record the node's own vote, signed, in the tally. The
    /// engine first records an unsigned placeholder when the vote
    /// is cast (`take_prevote` / `take_precommit`); the node calls
    /// this right after signing so the tally — and any finality
    /// proof built from it — holds real signatures, never
    /// placeholders.
    ///
    /// The repair matters: `take_precommit` finalizes as soon as
    /// the node's own vote completes the quorum (Phase 3
    /// correction), while the tally still holds the placeholder —
    /// so the proof snapshot built there carries a zero-key
    /// placeholder. Without the repair below, every peer's
    /// `verify_finality_proof` on that block fails with a signer
    /// mismatch (the zero key derives to a12a00c4…), the block can
    /// never be adopted by sync, and a lagging node stalls behind
    /// it (seen in the Phase 3 local testnet, 27/11: Phase C
    /// stalled at height 15/16 with exactly this error). The
    /// signed vote replaces the placeholder in the finalized
    /// proof as well as in the tally.
    pub fn record_own_signed_vote(&mut self, vote: SignedVote) {
        // C6 in-memory consistency guard: this API repairs the
        // placeholder for a vote THIS node cast. Anything else
        // is refused (ignored, no state change):
        // - a vote from another voter (a caller bug must not
        //   rewrite another validator's tally entry or proof),
        // - a vote for another height,
        // - a vote whose signature does not verify,
        // - a vote conflicting with the own vote already held
        //   for the same (height, round, type) — the first
        //   signed vote stands; overwriting it would hide a
        //   double-sign and rewrite finalized proofs.
        // Disk persistence of the last-signed vote across
        // restarts is the node layer's half of this guard.
        if vote.vote.voter != self.my_address
            || vote.vote.height != self.height
            || vote.verify(self.chain_id).is_err()
        {
            eprintln!(
                "record_own_signed_vote refused: not a verifiable own vote for height {}",
                self.height
            );
            return;
        }
        let held_conflict = {
            let table = match vote.vote.vote_type {
                VoteType::Prevote => self.prevotes.get(&vote.vote.round),
                VoteType::Precommit => self.precommits.get(&vote.vote.round),
            };
            table
                .and_then(|votes| votes.get(&vote.vote.voter))
                .map_or(false, |existing| {
                    votes_conflict(&existing.vote, &vote.vote)
                })
        };
        if held_conflict {
            eprintln!(
                "record_own_signed_vote refused: conflicting own vote already held at height {} round {}",
                vote.vote.height, vote.vote.round
            );
            return;
        }
        if vote.vote.round == self.round {
            let table = match vote.vote.vote_type {
                VoteType::Prevote => &mut self.prevotes,
                VoteType::Precommit => &mut self.precommits,
            };
            table
                .entry(vote.vote.round)
                .or_default()
                .insert(vote.vote.voter, vote.clone());
            self.mark_own_voted(vote.vote.vote_type);
            // ADR-125: a signed own prevote landing in the
            // tally (the C6 restore path included) is a
            // tally mutation like any other — refresh the
            // valid value so a polka it completes is kept.
            if vote.vote.vote_type == VoteType::Prevote {
                self.refresh_valid_value(vote.vote.round);
            }
        }
        if let Some(fin) = self.finalized.as_mut() {
            for sv in fin.precommits.iter_mut() {
                if sv.vote.voter == vote.vote.voter
                    && sv.vote.height == vote.vote.height
                    && sv.vote.round == vote.vote.round
                    && sv.vote.vote_type == vote.vote.vote_type
                    && sv.vote.block_hash == vote.vote.block_hash
                {
                    *sv = vote.clone();
                }
            }
        }
        // ADR-109: the same signed vote may sit in a recorded
        // quorum proof (snapshot taken while the tally still held
        // the placeholder). Repair it there too, or a block
        // finalized via `pending_finality` carries a zero-key
        // placeholder no peer can verify.
        for proof in self.quorum_proofs.values_mut() {
            for sv in proof.precommits.iter_mut() {
                if sv.vote.voter == vote.vote.voter
                    && sv.vote.height == vote.vote.height
                    && sv.vote.round == vote.vote.round
                    && sv.vote.vote_type == vote.vote.vote_type
                    && sv.vote.block_hash == vote.vote.block_hash
                {
                    *sv = vote.clone();
                }
            }
        }
    }

    /// This node's precommit for the current round, if it has one
    /// to cast. A precommit requires a prevote quorum (polka) for
    /// a block in this round, or a polka for nil. At most one
    /// precommit per round.
    pub fn take_precommit(&mut self) -> Option<Vote> {
        if self.finalized.is_some() || self.precommitted_round == Some(self.round) {
            return None;
        }
        // C6: same recast guard as `take_prevote`.
        if self.own_vote_held(VoteType::Precommit) {
            self.mark_own_voted(VoteType::Precommit);
            return None;
        }
        let choice = self.precommit_choice()?;
        self.precommitted_round = Some(self.round);
        if let Some(hash) = choice {
            // Part F fix: retain the locked BLOCK, not just its
            // hash. ADR-123: resolve the body from the slot, the
            // validated-proposal cache, or the retained
            // tie-break winner — not the slot alone. The slot
            // holds only the current round's proposal and is
            // cleared every round, so a polka for a block
            // proposed in an earlier round (the tie-break
            // winner, live Part J height 9413) used to lock with
            // `block: None` on every node, including the
            // winner's proposer, and the locked value could
            // never be re-proposed or finalized. A polka for a
            // hash whose proposal this node never validated
            // still leaves `block: None` (`locked_block` then
            // also resolves through the cache), and the node
            // falls back to today's behaviour.
            let block = self.resolve_block_body(hash);
            self.locked = Some(LockedValue {
                block_hash: hash,
                round: self.round,
                block,
            });
        }
        let vote = Vote {
            voter: self.my_address,
            height: self.height,
            round: self.round,
            vote_type: VoteType::Precommit,
            block_hash: choice,
        };
        self.record_own_vote(&vote);
        // Phase 3 correction: the node's own precommit can be the
        // vote that completes the quorum (with 3 equal validators
        // the quorum is 201 of 300, so the last voter to precommit
        // is decisive — its own vote is needed). The Phase 2 engine
        // only finalized on *incoming* votes, so that node would
        // never finalize until something else arrived. Finalizing
        // here is the same rule `on_vote` applies: the tally,
        // including the node's own vote, reached quorum for this
        // block. When the proposal is not held, `finalize_by_hash`
        // only records pending finality, exactly as on the
        // incoming-vote path.
        if let Some(hash) = choice {
            if self.has_quorum(self.round, VoteType::Precommit, Some(hash)) {
                self.finalize_by_hash(hash);
            }
        }
        // §4 L2: the node's own precommit — whether it set the
        // lock, and whether it finalized on its own vote
        // (Phase 3 rule).
        let lock_set = choice.is_some();
        let finalized = self.finalized.is_some();
        eprintln!(
            "{}",
            vote_cast_precommit_line(&vote, lock_set, finalized)
        );
        Some(vote)
    }

    /// The precommit this node would cast, without recording it:
    /// the block with a prevote quorum in this round, else nil if
    /// nil has a prevote quorum, else wait (`None`).
    fn precommit_choice(&self) -> Option<Option<Hash>> {
        let tally = self.tally(self.round, VoteType::Prevote);
        let need = quorum_threshold(self.validators.total_power());
        for (hash, power) in &tally {
            if *power >= need {
                return Some(*hash);
            }
        }
        None
    }

    /// Force a nil precommit (round timeout). Returns `None` when
    /// the node already precommitted this round.
    pub fn precommit_timeout(&mut self) -> Option<Vote> {
        if self.finalized.is_some() || self.precommitted_round == Some(self.round) {
            return None;
        }
        // C6: same recast guard as `take_prevote`.
        if self.own_vote_held(VoteType::Precommit) {
            self.mark_own_voted(VoteType::Precommit);
            return None;
        }
        self.precommitted_round = Some(self.round);
        let vote = Vote {
            voter: self.my_address,
            height: self.height,
            round: self.round,
            vote_type: VoteType::Precommit,
            block_hash: None,
        };
        self.record_own_vote(&vote);
        // §4 L3: forced (timeout) precommit — always nil.
        eprintln!("{}", vote_timeout_line(&vote));
        Some(vote)
    }

    /// Handle an incoming signed vote. Verifies the signature and
    /// set membership, records the vote (deduplicating by voter),
    /// detects double-signs, and checks whether a quorum was
    /// reached. A vote for a different height is rejected;
    /// a future-round vote is buffered (ADR-111); a
    /// past-round PREVOTE within the evidence window is
    /// retained as polka evidence (ADR-127); any other
    /// round mismatch is rejected (round jumps happen on
    /// proposals and buffered-power, not on single votes).
    pub fn on_vote(&mut self, vote: SignedVote) -> VoteOutcome {
        // §4 L4 (the key one): every incoming vote is logged
        // with its outcome and the running tally, so a lost race
        // can be told apart from a lost vote. The wrapper keeps
        // the existing logic untouched in `on_vote_inner`.
        let logged = vote.clone();
        let outcome = self.on_vote_inner(vote);
        eprintln!("{}", self.vote_recv_line(&logged.vote, &outcome));
        outcome
    }

    fn on_vote_inner(&mut self, vote: SignedVote) -> VoteOutcome {
        if self.finalized.is_some() {
            return VoteOutcome::Rejected(VoteRejectReason::AlreadyFinalized);
        }
        if let Err(e) = vote.verify(self.chain_id) {
            return VoteOutcome::Rejected(VoteRejectReason::BadSignature(e));
        }
        if !self.validators.contains(&vote.vote.voter) {
            return VoteOutcome::Rejected(VoteRejectReason::UnknownVoter);
        }
        if vote.vote.height != self.height {
            return VoteOutcome::Rejected(VoteRejectReason::WrongHeight {
                expected: self.height,
                got: vote.vote.height,
            });
        }
        if vote.vote.round > self.round {
            // ADR-111: a signature-valid vote for a future round
            // is round-sync information, not garbage — buffer
            // it (and jump when a third of power is there)
            // instead of dropping it as WrongRound.
            return self.buffer_future_vote(vote);
        }
        if vote.vote.round < self.round {
            // ADR-127: a past-round prevote within the
            // evidence window is polka evidence, not
            // garbage. A node running ahead in rounds used
            // to reject these as WrongRound, so its tally
            // never showed polkas slower nodes observed,
            // valid_value was never recorded, and it
            // nil-prevoted against a locked majority
            // (live Part K height 1864). Past-round
            // precommits stay rejected: finality requires
            // a current-round precommit quorum.
            if vote.vote.vote_type == VoteType::Prevote
                && vote.vote.round
                    >= self.round.saturating_sub(MAX_PAST_ROUND_EVIDENCE)
            {
                return self.insert_past_round_prevote(vote);
            }
            return VoteOutcome::Rejected(VoteRejectReason::WrongRound {
                expected: self.round,
                got: vote.vote.round,
            });
        }
        self.insert_current_round_vote(vote)
    }

    /// Record a PREVOTE for a past round of the current
    /// height as retained polka evidence (ADR-127). The
    /// vote joins that round's tally — the per-round
    /// tables are kept for the whole height, so the tally
    /// is the same one `has_polka_between` and the
    /// round-end log already read — and refreshes the
    /// valid value, so a polka this node was too far ahead
    /// to observe live is still recorded with its true
    /// round. Dedup and double-sign handling match the
    /// live path exactly (a conflicting past-round prevote
    /// is the same evidence, and the voter is excluded
    /// height-wide, ADR-013). Deliberately NOT done here:
    /// no current-round tally or precommit decision is
    /// touched, no finalization is triggered, and the
    /// own-voted flags are not marked (they are
    /// current-round state; a past-round vote says
    /// nothing about whether this node has voted in the
    /// current round). The caller must have verified the
    /// signature, membership, height, and window already
    /// (`on_vote_inner`, or buffer time for replayed
    /// votes).
    fn insert_past_round_prevote(&mut self, vote: SignedVote) -> VoteOutcome {
        debug_assert!(vote.vote.round < self.round);
        debug_assert_eq!(vote.vote.vote_type, VoteType::Prevote);
        debug_assert!(
            vote.vote.round >= self.round.saturating_sub(MAX_PAST_ROUND_EVIDENCE),
            "past-round evidence admission enforces the ADR-127 window"
        );
        let round_votes = self.prevotes.entry(vote.vote.round).or_default();
        if let Some(existing) = round_votes.get(&vote.vote.voter) {
            if votes_conflict(&existing.vote, &vote.vote) {
                let evidence = DoubleSignEvidence {
                    first: existing.clone(),
                    second: vote,
                };
                self.equivocated.insert(evidence.first.vote.voter);
                if !self.evidence.iter().any(|e| e.key() == evidence.key()) {
                    self.evidence.push(evidence.clone());
                }
                return VoteOutcome::DoubleSign(evidence);
            }
            return VoteOutcome::Duplicate;
        }
        round_votes.insert(vote.vote.voter, vote.clone());
        // ADR-127: the retained tally just mutated — if
        // this vote completed a polka in its round, record
        // it as the valid value with that round.
        self.refresh_valid_value(vote.vote.round);
        VoteOutcome::Accepted
    }

    /// Record a vote for the CURRENT round in the tally
    /// (deduplicating by voter, detecting double-signs, and
    /// finalizing on a precommit quorum). The caller must have
    /// verified the signature, the voter's membership, and the
    /// height/round already. Shared by `on_vote_inner` (live
    /// votes) and `replay_buffered_votes` (buffered votes whose
    /// round has arrived — verified at buffer time, so no
    /// re-verification is needed here).
    fn insert_current_round_vote(&mut self, vote: SignedVote) -> VoteOutcome {
        debug_assert_eq!(vote.vote.round, self.round);
        // C6: an own vote observed in the tally — including one
        // received back via gossip after a restart, or replayed
        // from the future-round buffer — marks the round as
        // voted, so the engine can never cast a second,
        // conflicting vote for it.
        if vote.vote.voter == self.my_address {
            self.mark_own_voted(vote.vote.vote_type);
        }
        let own_precommit_hash = if vote.vote.voter == self.my_address
            && vote.vote.vote_type == VoteType::Precommit
        {
            vote.vote.block_hash
        } else {
            None
        };
        let table = match vote.vote.vote_type {
            VoteType::Prevote => &mut self.prevotes,
            VoteType::Precommit => &mut self.precommits,
        };
        let round_votes = table.entry(vote.vote.round).or_default();
        if let Some(existing) = round_votes.get(&vote.vote.voter) {
            if votes_conflict(&existing.vote, &vote.vote) {
                // Double-sign: the voter is equivocated, its votes
                // are excluded from all quorum counts for this
                // height from now on, and the evidence is recorded
                // for slashing (ADR-012, ADR-013). One log entry
                // per evidence key (ADR-052): a third conflicting
                // vote from the same voter is the same violation,
                // and re-logging it would let one offender bloat
                // the log without bound.
                let evidence = DoubleSignEvidence {
                    first: existing.clone(),
                    second: vote,
                };
                self.equivocated.insert(evidence.first.vote.voter);
                if !self.evidence.iter().any(|e| e.key() == evidence.key()) {
                    self.evidence.push(evidence.clone());
                }
                return VoteOutcome::DoubleSign(evidence);
            }
            // C6: an own precommit already held (e.g. cast
            // before a restart) restores the lock it implies.
            if let Some(hash) = own_precommit_hash {
                self.restore_own_lock(hash);
            }
            return VoteOutcome::Duplicate;
        }
        round_votes.insert(vote.vote.voter, vote.clone());
        // ADR-125: the prevote tally just mutated — record
        // the polka if this vote completed one, so the valid
        // value survives into later rounds even when this
        // round's precommit was already burned by a timeout.
        if vote.vote.vote_type == VoteType::Prevote {
            self.refresh_valid_value(vote.vote.round);
        }
        // C6: an own precommit for a block implies this node
        // locked on it when the vote was cast (see
        // `take_precommit`). Restoring the lock when the vote
        // is observed after a restart keeps the node prevoting
        // its locked value instead of a competing block.
        if let Some(hash) = own_precommit_hash {
            self.restore_own_lock(hash);
        }
        // A precommit quorum finalizes the block (if we have the
        // proposal for it; otherwise remember the hash and finalize
        // when the proposal arrives).
        if vote.vote.vote_type == VoteType::Precommit {
            if let Some(hash) = vote.vote.block_hash {
                if self.has_quorum(self.round, VoteType::Precommit, Some(hash)) {
                    self.finalize_by_hash(hash);
                }
            }
        }
        VoteOutcome::Accepted
    }

    /// Voting power buffered at (`round`, `vote_type`) —
    /// distinct voters only (the map holds one vote per voter),
    /// excluding equivocated voters (their votes never count
    /// toward quorum, ADR-013).
    fn buffered_power(&self, round: u32, vote_type: VoteType) -> u128 {
        self.buffered_votes
            .iter()
            .filter(|((r, voter, t), _)| {
                *r == round && *t == vote_type && !self.equivocated.contains(voter)
            })
            .map(|((_, voter, _), _)| self.validators.power_of(voter))
            .fold(0u128, |acc, p| acc.saturating_add(p))
    }

    /// True when the buffered votes at `round` reach at least
    /// one-third of total voting power for either vote type
    /// (ADR-111): the Tendermint +1/3 round-jump rule, exact
    /// (`3 * power >= total`, no division floor) so a single
    /// validator holding exactly a third still triggers it.
    fn buffered_reaches_third(&self, round: u32) -> bool {
        let total = self.validators.total_power();
        if total == 0 {
            return false;
        }
        self.buffered_power(round, VoteType::Prevote)
            .saturating_mul(3)
            >= total
            || self.buffered_power(round, VoteType::Precommit)
                .saturating_mul(3)
                >= total
    }

    /// Buffer a signature-valid vote for a future round at this
    /// height (ADR-111). A conflicting buffered vote from the
    /// same voter is double-sign evidence, exactly as on the
    /// live path. When the buffered votes at that round reach
    /// one-third of voting power, jump to the round (bounded at
    /// `own + MAX_ROUND_JUMP`, enforced above) and replay the
    /// buffered votes for it — the triggering vote was replayed
    /// into the live tally, so the jump reports `Accepted`.
    /// Otherwise the vote stays buffered and the outcome is
    /// `Buffered`.
    fn buffer_future_vote(&mut self, vote: SignedVote) -> VoteOutcome {
        let round = vote.vote.round;
        if round > self.round.saturating_add(MAX_ROUND_JUMP) {
            return VoteOutcome::Rejected(VoteRejectReason::WrongRound {
                expected: self.round,
                got: round,
            });
        }
        let key = (round, vote.vote.voter, vote.vote.vote_type);
        if let Some(existing) = self.buffered_votes.get(&key) {
            if votes_conflict(&existing.vote, &vote.vote) {
                let evidence = DoubleSignEvidence {
                    first: existing.clone(),
                    second: vote,
                };
                self.equivocated.insert(evidence.first.vote.voter);
                if !self.evidence.iter().any(|e| e.key() == evidence.key()) {
                    self.evidence.push(evidence.clone());
                }
                return VoteOutcome::DoubleSign(evidence);
            }
            return VoteOutcome::Duplicate;
        }
        self.buffered_votes.insert(key, vote);
        if self.buffered_reaches_third(round) {
            self.jump_to_round(round);
            return VoteOutcome::Accepted;
        }
        VoteOutcome::Buffered
    }

    /// Replay buffered votes whose round has arrived into
    /// the live tally (ADR-111), retain buffered prevotes
    /// the engine jumped past as past-round evidence
    /// (ADR-127), and drop the rest. Called after every
    /// round change (`jump_to_round`, `advance_round`): a
    /// vote whose round has arrived is a live vote now; a
    /// prevote for a round the engine jumped past is the
    /// same polka evidence a late arrival would be, and
    /// dropping it lost the polka exactly as the
    /// WrongRound rejection did (ADR-127). Buffered
    /// precommits for left-behind rounds are still
    /// dropped — finality requires a current-round
    /// precommit quorum.
    fn replay_buffered_votes(&mut self) {
        let round = self.round;
        let floor = round.saturating_sub(MAX_PAST_ROUND_EVIDENCE);
        let mut due: Vec<SignedVote> = Vec::new();
        let mut past_due: Vec<SignedVote> = Vec::new();
        for ((r, _, t), sv) in &self.buffered_votes {
            if *r == round {
                due.push(sv.clone());
            } else if *r < round && *t == VoteType::Prevote && *r >= floor {
                past_due.push(sv.clone());
            }
        }
        self.buffered_votes.retain(|(r, _, _), _| *r > round);
        for sv in past_due {
            let _ = self.insert_past_round_prevote(sv);
        }
        for sv in due {
            let _ = self.insert_current_round_vote(sv);
        }
    }

    /// Finalize the block with `hash` if a validated proposal
    /// for it is held (slot, cache, or tie-break fallback —
    /// ADR-123); otherwise remember the hash as pending
    /// finality.
    /// The precommits for `hash` recorded in `round`'s tally.
    /// Unsigned placeholders for the node's own vote are included
    /// as recorded — the caller signs and repairs them via
    /// `record_own_signed_vote`.
    fn precommits_for_hash(&self, round: u32, hash: Hash) -> Vec<SignedVote> {
        self.precommits
            .get(&round)
            .map(|votes| {
                votes
                    .values()
                    .filter(|sv| sv.vote.block_hash == Some(hash))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn finalize_by_hash(&mut self, hash: Hash) {
        if self.finalized.is_some() {
            return;
        }
        // ADR-109: record the quorum proof the FIRST time a
        // precommit quorum for this hash is observed in the
        // current round. A later finalization (via
        // `pending_finality`, proposal arrived late) must use
        // this proof — the finalize round's own precommits for
        // the hash may be empty.
        if !self.quorum_proofs.contains_key(&hash)
            && self.has_quorum(self.round, VoteType::Precommit, Some(hash))
        {
            let precommits = self.precommits_for_hash(self.round, hash);
            self.quorum_proofs.insert(
                hash,
                QuorumProof {
                    round: self.round,
                    precommits,
                },
            );
        }
        // ADR-123: resolve the proposal to finalize from the
        // slot, the validated-proposal cache, or the retained
        // tie-break winner — not the slot alone. The slot is
        // cleared every round, so a quorum for a block proposed
        // in an earlier round used to leave `pending_finality`
        // set forever: the body existed nowhere (every lock was
        // orphaned too), so nobody could re-propose it (live
        // Part J height 9413). Every resolution source holds
        // only fully-validated proposals, and this function is
        // only called after a precommit quorum for `hash` was
        // observed, so the safety rule is unchanged: validated
        // body + quorum, or no finality.
        let resolved = self
            .resolve_proposal(hash)
            .map(|p| (p.block.clone(), p.evidence.clone()));
        if let Some((block, evidence)) = resolved {
            // ADR-109: prefer the recorded quorum proof; only
            // fall back to the current round's precommits when
            // no proof was recorded (same as the old behavior).
            let precommits = match self.quorum_proofs.get(&hash) {
                Some(proof) => {
                    debug_assert!(
                        proof.precommits.iter().all(|sv| sv.vote.round == proof.round),
                        "recorded quorum proof must be single-round"
                    );
                    proof.precommits.clone()
                }
                None => self.precommits_for_hash(self.round, hash),
            };
            // The finalized block carries the proposal's
            // evidence (ADR-015): every node that applies this
            // block applies the same slashes from it. The
            // evidence is also held for `advance_height`,
            // which records it as applied once the caller has
            // applied the block (ADR-052).
            self.last_finalized_evidence = evidence.clone();
            self.finalized = Some(FinalizedBlock {
                block,
                precommits,
                evidence,
            });
            self.pending_finality = None;
            return;
        }
        self.pending_finality = Some(hash);
    }

    /// If a precommit quorum was already observed for a hash and
    /// the proposal for it has now arrived, finalize it.
    fn maybe_finalize_pending(&mut self) {
        if let Some(hash) = self.pending_finality {
            self.finalize_by_hash(hash);
        }
    }

    /// Adopt a finalized block received out-of-band (sync): verify
    /// the finality proof, validate the block (chain, height,
    /// parent, timestamp, state application) without the
    /// round/proposer checks, and mark it finalized. The proof is
    /// verified HERE (C4), against this engine's validator set —
    /// a caller that forgets to verify, or verifies against the
    /// wrong set or height, can no longer produce fake finality;
    /// caller-side verification (see [`verify_finality_proof`])
    /// remains harmless. The precommits are stored with the
    /// finalized block as its proof. The
    /// evidence is validated like a proposal's (ADR-015) — the
    /// finality proof covers the block hash, not the evidence, so
    /// a sync source must not be able to attach forged evidence —
    /// and stored with the finalized block so the caller applies
    /// the same slashes as every other node that applied it.
    pub fn adopt_finalized(
        &mut self,
        block: &Block,
        state: &State,
        precommits: Vec<SignedVote>,
        evidence: &[DoubleSignEvidence],
    ) -> Result<(), ProposalError> {
        if self.finalized.is_some() {
            return Err(ProposalError::AlreadyFinalized);
        }
        if block.header.height != self.height {
            return Err(ProposalError::WrongHeight {
                expected: self.height,
                got: block.header.height,
            });
        }
        // C4: verify the finality proof itself before trusting
        // anything else about the block — an empty, garbage, or
        // wrong-height proof rejects the adoption.
        verify_finality_proof(self.chain_id, &self.validators, block, &precommits)
            .map_err(ProposalError::BadFinalityProof)?;
        let proposal = Proposal {
            height: block.header.height,
            round: 0,
            proposer: block.header.proposer,
            block: block.clone(),
            evidence: vec![],
        };
        // Phase 13 (contract §5): PoW is NOT re-verified here
        // (`check_pow = false`). A finalized block carries a 2/3
        // finality proof from validators who verified the
        // proposal — including its RandomX solution — before
        // precommitting, so the proof is the trust anchor for
        // the work itself. The state transition IS still
        // re-checked deterministically by `apply_block` inside
        // `validate_proposal_block` (a bad state root still
        // rejects the block): only the RandomX work is trusted
        // via finality, never the state. Do NOT "fix" this by
        // re-verifying RandomX here: it would pay a RandomX
        // cache init per synced block for no additional safety,
        // and a block that fails re-verification after
        // finalizing elsewhere would split the chain on sync
        // instead of healing it.
        let mode = Self::mode_for_height(state, block.header.height);
        self.validate_proposal_block(&proposal, state, mode, false)?;
        self.validate_evidence(evidence, block.header.height)?;
        // As in `finalize_by_hash`: held for `advance_height`,
        // which records it as applied once the caller has applied
        // the block (ADR-052).
        self.last_finalized_evidence = evidence.to_vec();
        self.finalized = Some(FinalizedBlock {
            block: block.clone(),
            precommits,
            evidence: evidence.to_vec(),
        });
        self.pending_finality = None;
        Ok(())
    }

    /// True when every validator in the set has cast both a
    /// prevote and a precommit for `round` (ADR-112). An
    /// equivocated voter counts as voted: its first vote stays
    /// in the table (its later conflicting vote is evidence, not
    /// a tally change), so the round's outcome cannot change
    /// after this returns true.
    pub fn all_voted(&self, round: u32) -> bool {
        if self.validators.validators.is_empty() {
            return false;
        }
        let prevotes = self.prevotes.get(&round);
        let precommits = self.precommits.get(&round);
        self.validators.validators.iter().all(|v| {
            prevotes.map_or(false, |m| m.contains_key(&v.address))
                && precommits.map_or(false, |m| m.contains_key(&v.address))
        })
    }

    /// True when a nil prevote-polka has formed in `round` and
    /// every validator has precommitted in `round` (ADR-112).
    /// A validator may precommit without having prevoted (it
    /// precommits on seeing the polka, or by timeout), so this
    /// can hold while `all_voted` does not. The round's outcome
    /// is still fixed: no new precommit can arrive (everyone
    /// already precommitted once), so a late prevote cannot
    /// create a finalizable block polka.
    pub fn nil_polka_all_precommitted(&self, round: u32) -> bool {
        if self.prevote_polka(round) != Some(None) {
            return false;
        }
        if self.validators.validators.is_empty() {
            return false;
        }
        match self.precommits.get(&round) {
            None => false,
            Some(m) => self
                .validators
                .validators
                .iter()
                .all(|v| m.contains_key(&v.address)),
        }
    }

    /// True when this round's outcome is fully determined and no
    /// further honest vote can change it (ADR-112): either every
    /// validator has cast both a prevote and a precommit, or a
    /// nil prevote-polka has formed and every validator has
    /// precommitted. In both cases the round cannot finalize
    /// anymore (a block precommit quorum would already have
    /// finalized on arrival), so the node may end the round
    /// early instead of waiting out the timeout.
    pub fn round_votes_complete(&self) -> bool {
        let round = self.round;
        self.all_voted(round) || self.nil_polka_all_precommitted(round)
    }

    /// Move to the next round of the same height. Locks, vote
    /// history, equivocation marks, and evidence are kept; the
    /// per-round proposal and vote flags are cleared. Buffered
    /// votes for the new round are replayed into the live tally
    /// (ADR-111); buffered prevotes for rounds left behind
    /// are retained as past-round evidence (ADR-127), other
    /// left-behind votes are dropped.
    ///
    /// At `u32::MAX` this is a no-op (C2, terminal-safe): the
    /// round cannot move, so the proposal and the voted flags
    /// must NOT be cleared — clearing them would let the node
    /// cast a second, conflicting vote at the same
    /// (height, round, type), manufacturing double-sign
    /// evidence against itself. The C2 jump cap makes reaching
    /// `u32::MAX` practically unreachable; this guard keeps the
    /// state machine safe even if it is reached.
    pub fn advance_round(&mut self) {
        if self.round == u32::MAX {
            return;
        }
        self.round = self.round.saturating_add(1);
        self.proposal = None;
        self.prevoted_round = None;
        self.precommitted_round = None;
        self.replay_buffered_votes();
    }

    /// Move to the next height with a new validator set (rebuilt
    /// from state by the caller) and the finalized block as the new
    /// parent. The finalized block's timestamp enters the
    /// median-time-past window. Per-height vote state is cleared;
    /// the evidence log is kept as the node's audit trail.
    ///
    /// Advancing is the commitment point for evidence (ADR-052):
    /// the caller must have applied the finalized block — and the
    /// slashes for the evidence it carried — before advancing, so
    /// that evidence is recorded as applied here. Applied
    /// evidence older than [`EVIDENCE_PRUNE_AFTER_HEIGHTS`]
    /// heights is then pruned from the log (unapplied evidence is
    /// never pruned).
    pub fn advance_height(&mut self, validators: ValidatorSet, parent: &BlockHeader) {
        for ev in std::mem::take(&mut self.last_finalized_evidence) {
            self.applied_evidence.insert(ev.key());
        }
        // Phase 13: the expected PoW target is per-height — clear
        // it so a stale target from the previous height can never
        // validate a block at the new height. The node must supply
        // the fresh target (`set_expected_pow_target`, computed
        // with `block_daa::pow_target_for_height` over finalized
        // history) after every advance, including at `open()`.
        // The cached RandomX verifier is NOT cleared (it is
        // keyed by seed epoch, which spans 2,048 heights).
        self.expected_pow_target = None;
        self.height = parent.height + 1;
        self.round = 0;
        self.validators = validators;
        self.proposal = None;
        self.locked = None;
        // ADR-125: the valid value is per-height state — a
        // polka at the old height says nothing about the
        // new one.
        self.valid_value = None;
        // The prevote fallback belongs to the old height's frozen
        // winner: clear it with the lock (Part F fix).
        self.prevote_fallback = None;
        self.prevotes = BTreeMap::new();
        self.precommits = BTreeMap::new();
        // ADR-111: future-round votes belong to the old height —
        // a vote buffered for a round of the old height is stale
        // at the new height (wrong height, never replayable).
        self.buffered_votes = BTreeMap::new();
        self.equivocated = BTreeSet::new();
        self.finalized = None;
        self.pending_finality = None;
        // ADR-109: quorum proofs are per-height, like the tallies.
        self.quorum_proofs = BTreeMap::new();
        // ADR-123: validated-proposal bodies are per-height
        // too — a body validated against the old height's state
        // must never finalize at the new height.
        self.seen_proposals = BTreeMap::new();
        self.parent_hash = parent.hash();
        self.parent_height = Some(parent.height);
        self.recent_timestamps.push_back(parent.timestamp);
        while self.recent_timestamps.len() > crate::time::MTP_WINDOW {
            self.recent_timestamps.pop_front();
        }
        self.prevoted_round = None;
        self.precommitted_round = None;
        // Applied-and-old evidence leaves the log; unapplied
        // evidence never does (ADR-052, Q-16(b)).
        self.prune_evidence();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_core::{Address, Amount, Block, BlockHeader, Genesis, State, DEV_CHAIN_ID};

    use crate::validator_set::ValidatorSet;
    use crate::vote::SignedVote;

    const NOW: u64 = 1_800_000_000;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn addr_of(seed: u8) -> Address {
        Address::from_pubkey(&key(seed).verifying_key().to_bytes())
    }

    /// A state with four funded, bonded validators (seeds 0x11,
    /// 0x22, 0x33, 0x44), 100 stake each, plus the validator set
    /// built from it.
    fn four_validator_state() -> (State, ValidatorSet, Vec<SigningKey>) {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let mut keys = Vec::new();
        for seed in [0x11u8, 0x22, 0x33, 0x44] {
            let k = key(seed);
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            genesis.initial_balances.insert(addr, Amount(10_000));
            keys.push(k);
        }
        let mut state = genesis.into_state();
        for k in &keys {
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            state.bond(&addr, &pk, Amount(100)).unwrap();
        }
        let set = ValidatorSet::from_state(&state);
        (state, set, keys)
    }

    fn engine_for(set: ValidatorSet, me: Address) -> Engine {
        Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW)
    }

    /// Build a valid empty block for `height` from `state`,
    /// proposed by `proposer` at `timestamp`.
    ///
    /// Phase 13: the builder mirrors `State::apply_block`
    /// exactly (ADR-088 lesson) — evaluate the transition from
    /// the pre-block state, advance to the block's epoch, then
    /// credit the PoW block reward (5 in PoW mode, 0 in PoS
    /// mode) — so the header's state root is the root
    /// `apply_block` computes. The reward credit requires the
    /// proposer's REAL pubkey (`Address::from_pubkey(pubkey)
    /// == proposer`); a zero pubkey only works in PoS mode,
    /// where the credit is a no-op. The block is BFT-style
    /// (nonce 0, max target): in PoW mode it verifies as a
    /// solution only against the max target (see
    /// `test_target_4bit` / `mine_block` for mined blocks).
    fn build_block(
        state: &State,
        height: u64,
        prev_hash: Hash,
        proposer: Address,
        proposer_pubkey: [u8; 32],
        ts: u64,
    ) -> Block {
        let mut scratch = state.clone();
        scratch.evaluate_transition_for_height(height);
        scratch
            .advance_to_height(height)
            .expect("test block epoch advance must succeed");
        let reward = scratch.block_reward_for_height(height);
        scratch
            .credit_block_reward(&proposer, &proposer_pubkey, Amount(reward as u128))
            .expect("test block reward credit must succeed");
        Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height,
                prev_hash,
                tx_root: Block::compute_tx_root(&[]),
                state_root: scratch.state_root(),
                timestamp: ts,
                proposer,
                proposer_pubkey,
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        }
    }

    /// The pubkey of the validator at `address` in `keys`
    /// (test helper: the reward credit in `build_block` needs
    /// the proposer's real pubkey).
    fn pubkey_of(keys: &[SigningKey], address: Address) -> [u8; 32] {
        keys.iter()
            .map(|k| k.verifying_key().to_bytes())
            .find(|pk| Address::from_pubkey(pk) == address)
            .expect("proposer must be one of the test keys")
    }

    /// A loose test target: 4 leading zero bits (`2^252`), so a
    /// solution is expected after ~16 RandomX hashes. Deliberately
    /// tiny (a light-mode hash costs ~130 ms in release, more in
    /// debug) — the target is a test parameter, not a protocol
    /// value. An engine validating against this target must have
    /// it set via `set_expected_pow_target`.
    fn test_target_4bit() -> [u8; 32] {
        let mut t = [0u8; 32];
        t[0] = 0x10;
        t
    }

    /// Mine `block` (built by `build_block` with
    /// `target = test_target_4bit()`) with the light miner for
    /// `height` and return it with the winning nonce set. The
    /// header bytes are fixed before mining (only the nonce
    /// varies), so the state root stays valid.
    fn mine_block(block: Block, height: u64) -> Block {
        use sicash_pow::PowMiner;
        let miner = PowMiner::for_height_light(height).expect("test miner must build");
        mine_block_with(block, &miner, 0)
    }

    /// Mine `block` with an explicit miner from `start_nonce`.
    /// The caller chooses the miner: the height's own miner for
    /// a valid solution, another epoch's miner for a
    /// wrong-seed solution.
    fn mine_block_with(
        block: Block,
        miner: &sicash_pow::PowMiner,
        start_nonce: u64,
    ) -> Block {
        let solution = miner
            .mine(
                &block.header.encode_without_nonce(),
                &test_target_4bit(),
                start_nonce,
                100_000,
            )
            .expect("test mining must not error")
            .expect("4-bit target should solve within 100k iterations");
        let mut mined = block;
        mined.header.nonce = solution.nonce;
        mined
    }

    fn proposal(block: Block, round: u32) -> Proposal {
        Proposal {
            height: block.header.height,
            round,
            proposer: block.header.proposer,
            block,
            evidence: vec![],
        }
    }

    fn signed_vote(
        chain_id: u64,
        key: &SigningKey,
        height: u64,
        round: u32,
        vote_type: VoteType,
        hash: Option<Hash>,
    ) -> SignedVote {
        let vote = Vote {
            voter: Address::from_pubkey(&key.verifying_key().to_bytes()),
            height,
            round,
            vote_type,
            block_hash: hash,
        };
        SignedVote::sign(chain_id, vote, key)
    }

    #[test]
    fn empty_validator_set_never_finalizes() {
        let set = ValidatorSet {
            validators: vec![],
            epoch: 0,
            unbonding: BTreeMap::new(),
            bonded_locked: BTreeSet::new(),
        };
        let mut engine = engine_for(set, addr_of(0x11));
        assert_eq!(engine.proposer_for(0), None);
        // No proposer, no votes to count, no finality.
        assert!(engine.take_prevote().is_none());
        assert!(engine.take_precommit().is_none());
        assert!(engine.finalized().is_none());
    }

    #[test]
    fn proposal_from_wrong_proposer_rejected() {
        // PoS mode (the designated-proposer rule is a PoS-mode
        // rule — in PoW mode ANY proposer with a valid solution
        // is accepted, see the Phase 13 tests below — so the
        // state is already transitioned at height 0).
        let (mut state, set, keys) = four_validator_state();
        state.transition_height = Some(0);
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        // The block itself is valid and built by the designated
        // proposer, but the *proposal* names a different validator
        // as the round's proposer: rejected.
        let other = keys
            .iter()
            .map(|k| Address::from_pubkey(&k.verifying_key().to_bytes()))
            .find(|a| *a != proposer)
            .unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let wrong = Proposal {
            height: 0,
            round: 0,
            proposer: other,
            block,
            evidence: vec![],
        };
        let outcome = engine.on_proposal(wrong, &state);
        assert!(matches!(
            outcome,
            ProposalOutcome::Rejected(ProposalError::WrongProposer { .. })
        ));
        assert!(engine.proposal.is_none());
    }

    #[test]
    fn proposal_with_invalid_block_rejected_and_state_untouched() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        // A block whose state root is wrong cannot apply.
        let mut block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        block.header.state_root = Hash([0xEE; 32]);
        let before = state.encode();
        let outcome = engine.on_proposal(proposal(block, 0), &state);
        assert!(matches!(
            outcome,
            ProposalOutcome::Rejected(ProposalError::InvalidBlock(_))
        ));
        assert_eq!(state.encode(), before);
        assert!(engine.proposal.is_none());
    }

    #[test]
    fn proposal_with_wrong_protocol_version_rejected() {
        // B3 (ADR-056): a block whose header carries a protocol
        // version other than PROTOCOL_VERSION is rejected next to
        // the chain-id check, before any state is touched. Both a
        // version from before versioning (0) and a future version
        // (2) are rejected; the canonical version is accepted.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        let before = state.encode();
        for wrong in [0u32, 2u32, u32::MAX] {
            let mut block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
            block.header.protocol_version = wrong;
            let outcome = engine.on_proposal(proposal(block, 0), &state);
            assert!(
                matches!(
                    outcome,
                    ProposalOutcome::Rejected(ProposalError::WrongProtocolVersion {
                        expected: sicash_core::PROTOCOL_VERSION,
                        got
                    }) if got == wrong
                ),
                "version {wrong} was not rejected as WrongProtocolVersion: {outcome:?}"
            );
        }
        assert_eq!(state.encode(), before);
        assert!(engine.proposal.is_none());
        // The canonical version is accepted.
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        assert_eq!(
            engine.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
    }

    /// Helper: double-sign evidence for `keys[1]` at height 0,
    /// round 0 (prevote, two different hashes).
    fn double_sign_evidence() -> DoubleSignEvidence {
        let k = key(0x22);
        DoubleSignEvidence {
            first: signed_vote(
                DEV_CHAIN_ID,
                &k,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
            second: signed_vote(
                DEV_CHAIN_ID,
                &k,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xCD; 32])),
            ),
        }
    }

    #[test]
    fn proposal_with_valid_evidence_accepted_and_carried_to_finality() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let hash = block.hash();
        let mut prop = proposal(block, 0);
        prop.evidence = vec![double_sign_evidence()];
        assert_eq!(engine.on_proposal(prop, &state), ProposalOutcome::Accepted);
        // Finalize with a precommit quorum (3 of 4 validators).
        for k in &keys[0..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, Some(hash));
            let _ = engine.on_vote(sv);
        }
        let fin = engine.finalized().expect("quorum finalizes");
        assert_eq!(fin.evidence.len(), 1);
        assert_eq!(fin.evidence[0].first.vote.voter, addr_of(0x22));
        // The engine carries the evidence; it does not slash
        // itself — the caller applies the slash from the finalized
        // block (ADR-015), so every node applies the same slash.
    }

    /// Helper: double-sign evidence for `seed` at `height`
    /// (round 0, prevote, two different hashes).
    fn double_sign_evidence_for(seed: u8, height: u64) -> DoubleSignEvidence {
        let k = key(seed);
        DoubleSignEvidence {
            first: signed_vote(
                DEV_CHAIN_ID,
                &k,
                height,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
            second: signed_vote(
                DEV_CHAIN_ID,
                &k,
                height,
                0,
                VoteType::Prevote,
                Some(Hash([0xCD; 32])),
            ),
        }
    }

    /// Helper: advance the engine to `target_height` with
    /// fabricated parent headers (the state — and therefore the
    /// validator set — is unchanged, so the set is rebuilt from
    /// the same state each time).
    fn advance_to(engine: &mut Engine, state: &State, target_height: u64) {
        while engine.height() < target_height {
            let h = engine.height();
            let parent = BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: h,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[]),
                state_root: Hash::zero(),
                timestamp: NOW + h,
                proposer: addr_of(0x11),
                proposer_pubkey: [0u8; 32],
                nonce: 0,
                target: [0xFF; 32],
            };
            let set = ValidatorSet::from_state(state);
            engine.advance_height(set, &parent);
            // Phase 13: `advance_height` clears the expected PoW
            // target; the test blocks carry the max target, so
            // re-set it (the fabricated parents are on-target,
            // D = 1, so the max target is the correct DAA target
            // for these heights).
            engine.set_expected_pow_target([0xFF; 32]);
        }
    }

    #[test]
    fn record_evidence_marks_equivocator_before_tally() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        // Invalid evidence (same hash twice) is refused and logs
        // nothing.
        let k = key(0x22);
        let not_conflicting = DoubleSignEvidence {
            first: signed_vote(
                DEV_CHAIN_ID,
                &k,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
            second: signed_vote(
                DEV_CHAIN_ID,
                &k,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
        };
        let mut engine = engine_for(set.clone(), me);
        assert!(!engine.record_evidence(&not_conflicting));
        assert!(engine.evidence().is_empty());
        // Evidence about a FUTURE height is refused.
        assert!(!engine.record_evidence(&double_sign_evidence_for(0x22, 5)));
        assert!(engine.evidence().is_empty());
        // Valid evidence marks the voter and logs exactly once,
        // even when reported twice.
        let ev = double_sign_evidence();
        assert!(engine.record_evidence(&ev));
        assert!(engine.record_evidence(&ev));
        assert_eq!(engine.evidence().len(), 1);
        // The marked voter's votes no longer count: prevotes from
        // the equivocator (0x22) plus two honest validators are
        // 200/400 counted power, below the 267 quorum — so no
        // polka, so no precommit. Without the mark the same three
        // prevotes would be 300 and would precommit (control
        // engine below).
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let hash = block.hash();
        assert_eq!(
            engine.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
        for k in &keys[0..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash));
            let _ = engine.on_vote(sv);
        }
        assert!(
            engine.take_precommit().is_none(),
            "the equivocator's prevote must not count toward the polka"
        );
        // Control: the same votes without the mark DO precommit.
        let mut control = engine_for(set, me);
        let proposer = control.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let hash = block.hash();
        assert_eq!(
            control.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
        for k in &keys[0..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash));
            let _ = control.on_vote(sv);
        }
        assert!(
            control.take_precommit().is_some(),
            "without the mark, 300/400 clears the 267 quorum"
        );
    }

    #[test]
    fn record_evidence_for_past_height_logs_without_marking() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        // Advance to height 1 (fabricated parent header at
        // height 0 — rebuilt identically below to build the
        // height-1 block).
        advance_to(&mut engine, &state, 1);
        assert_eq!(engine.height(), 1);
        // Evidence about height 0 is logged (it stays actionable
        // for slashing) but does not mark the voter at height 1:
        // exclusion is per-height (ADR-013).
        let ev = double_sign_evidence_for(0x22, 0);
        assert!(engine.record_evidence(&ev));
        assert_eq!(engine.evidence().len(), 1);
        assert_eq!(engine.evidence()[0].key(), ev.key());
        // The voter still counts at height 1: three prevotes
        // including its own clear the 267 quorum.
        let parent = BlockHeader {
            protocol_version: sicash_core::PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height: 0,
            prev_hash: Hash::zero(),
            tx_root: Block::compute_tx_root(&[]),
            state_root: Hash::zero(),
            timestamp: NOW,
            proposer: addr_of(0x11),
            // Fabricated parent (only its hash is used): zero.
            proposer_pubkey: [0u8; 32],
            nonce: 0,
            target: [0xFF; 32],
        };
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 1, parent.hash(), proposer, pubkey_of(&keys, proposer), NOW + 1);
        let hash = block.hash();
        assert_eq!(
            engine.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
        for k in &keys[0..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 1, 0, VoteType::Prevote, Some(hash));
            let _ = engine.on_vote(sv);
        }
        assert!(
            engine.take_precommit().is_some(),
            "a past-height offense must not exclude the voter's current-height votes"
        );
    }

    #[test]
    fn double_sign_logged_once_per_key() {
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let k = &keys[1];
        let v1 = signed_vote(
            DEV_CHAIN_ID,
            k,
            0,
            0,
            VoteType::Prevote,
            Some(Hash([0xAB; 32])),
        );
        let v2 = signed_vote(
            DEV_CHAIN_ID,
            k,
            0,
            0,
            VoteType::Prevote,
            Some(Hash([0xCD; 32])),
        );
        let v3 = signed_vote(
            DEV_CHAIN_ID,
            k,
            0,
            0,
            VoteType::Prevote,
            Some(Hash([0xEF; 32])),
        );
        assert_eq!(engine.on_vote(v1), VoteOutcome::Accepted);
        assert!(matches!(
            engine.on_vote(v2.clone()),
            VoteOutcome::DoubleSign(_)
        ));
        assert_eq!(engine.evidence().len(), 1);
        // The same conflicting vote again, and a third distinct
        // hash: the same violation, the same key — no second log
        // entry (ADR-052: one offender must not bloat the log).
        assert!(matches!(engine.on_vote(v2), VoteOutcome::DoubleSign(_)));
        assert!(matches!(engine.on_vote(v3), VoteOutcome::DoubleSign(_)));
        assert_eq!(engine.evidence().len(), 1);
    }

    #[test]
    fn evidence_pruning_drops_applied_old_keeps_unapplied_old() {
        let (state, set, _keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        // Two evidences observed at height 0; only the first is
        // ever applied (its slash lands from a finalized block).
        let applied_ev = double_sign_evidence_for(0x22, 0);
        let unapplied_ev = double_sign_evidence_for(0x33, 0);
        assert!(engine.record_evidence(&applied_ev));
        assert!(engine.record_evidence(&unapplied_ev));
        assert_eq!(engine.evidence().len(), 2);
        // Simulate the application: the finalized block carrying
        // the first evidence is applied, then the engine advances.
        // (`last_finalized_evidence` is what `finalize_by_hash`
        // stashes; the test sets it directly to drive the
        // commitment point without a full finalization.)
        engine.last_finalized_evidence = vec![applied_ev.clone()];
        advance_to(&mut engine, &state, EVIDENCE_PRUNE_AFTER_HEIGHTS + 1);
        assert_eq!(engine.applied_evidence_len(), 1);
        // The applied evidence is older than N heights: pruned.
        // The unapplied evidence is just as old: kept — the hard
        // rule (Q-16(b)) forbids dropping evidence that has not
        // yet been included in a finalized block.
        assert_eq!(engine.evidence().len(), 1);
        assert_eq!(engine.evidence()[0].key(), unapplied_ev.key());
        // Applied-but-recent evidence is kept: record a fresh
        // offense at the current height, apply it, advance one
        // height — it must survive (age 1 <= N).
        let recent_ev = double_sign_evidence_for(0x22, EVIDENCE_PRUNE_AFTER_HEIGHTS + 1);
        assert!(engine.record_evidence(&recent_ev));
        engine.last_finalized_evidence = vec![recent_ev.clone()];
        advance_to(&mut engine, &state, EVIDENCE_PRUNE_AFTER_HEIGHTS + 2);
        assert_eq!(engine.applied_evidence_len(), 2);
        assert!(
            engine.evidence().iter().any(|e| e.key() == recent_ev.key()),
            "applied-and-recent evidence must be kept"
        );
        // Advance past the horizon for the recent evidence too:
        // it is pruned now, while the never-applied height-0
        // evidence is STILL there.
        advance_to(&mut engine, &state, 2 * EVIDENCE_PRUNE_AFTER_HEIGHTS + 3);
        assert!(
            engine
                .evidence()
                .iter()
                .all(|e| e.key() == unapplied_ev.key()),
            "only the unapplied evidence may survive past the horizon: {:?}",
            engine.evidence()
        );
    }

    #[test]
    fn proposal_with_invalid_evidence_rejected() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);

        // (a) Two votes for the SAME hash do not conflict.
        let k = key(0x22);
        let not_conflicting = DoubleSignEvidence {
            first: signed_vote(
                DEV_CHAIN_ID,
                &k,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
            second: signed_vote(
                DEV_CHAIN_ID,
                &k,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
        };
        let mut prop = proposal(block.clone(), 0);
        prop.evidence = vec![not_conflicting];
        assert!(matches!(
            engine.on_proposal(prop, &state),
            ProposalOutcome::Rejected(ProposalError::InvalidEvidence(_))
        ));

        // (b) Evidence about a future height.
        let future = DoubleSignEvidence {
            first: signed_vote(
                DEV_CHAIN_ID,
                &k,
                1,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
            second: signed_vote(
                DEV_CHAIN_ID,
                &k,
                1,
                0,
                VoteType::Prevote,
                Some(Hash([0xCD; 32])),
            ),
        };
        let mut prop = proposal(block.clone(), 0);
        prop.evidence = vec![future];
        assert!(matches!(
            engine.on_proposal(prop, &state),
            ProposalOutcome::Rejected(ProposalError::InvalidEvidence(_))
        ));

        // (c) Evidence about a voter outside the set.
        let outsider = key(0x99);
        let outside = DoubleSignEvidence {
            first: signed_vote(
                DEV_CHAIN_ID,
                &outsider,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xAB; 32])),
            ),
            second: signed_vote(
                DEV_CHAIN_ID,
                &outsider,
                0,
                0,
                VoteType::Prevote,
                Some(Hash([0xCD; 32])),
            ),
        };
        let mut prop = proposal(block, 0);
        prop.evidence = vec![outside];
        assert!(matches!(
            engine.on_proposal(prop, &state),
            ProposalOutcome::Rejected(ProposalError::InvalidEvidence(_))
        ));
        let _ = keys;
    }

    #[test]
    fn proposal_with_unbonding_voter_evidence_accepted_within_window() {
        // Phase 5 (ADR-027): keys[1] double-signed at height 0
        // and then fully unbonded. Its stake is still locked
        // (matures at epoch 2) and epoch 0 is within the evidence
        // window, so a proposal carrying the evidence is accepted.
        let (mut state, _set, keys) = four_validator_state();
        let victim = addr_of(0x22);
        state.unbond(&victim, Amount(100)).unwrap();
        let set = ValidatorSet::from_state(&state);
        assert!(!set.contains(&victim));
        assert!(set.evidence_admissible(&victim));
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let mut prop = proposal(block, 0);
        prop.evidence = vec![double_sign_evidence()];
        assert!(engine.evidence_actionable(&prop.evidence[0]));
        assert_eq!(engine.on_proposal(prop, &state), ProposalOutcome::Accepted);
        let _ = keys;
    }

    #[test]
    fn proposal_with_unbonding_voter_evidence_rejected_after_window() {
        // Same setup, but the epochs have advanced past
        // complete_epoch (2) + window (2): at epoch 5 the
        // evidence is no longer actionable.
        let (mut state, _set, keys) = four_validator_state();
        let victim = addr_of(0x22);
        state.unbond(&victim, Amount(100)).unwrap();
        for epoch in 1..=5u64 {
            state.advance_epoch(epoch, epoch * 100).unwrap();
        }
        let set = ValidatorSet::from_state(&state);
        assert!(!set.evidence_admissible(&victim));
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let mut prop = proposal(block, 0);
        prop.evidence = vec![double_sign_evidence()];
        assert!(!engine.evidence_actionable(&prop.evidence[0]));
        assert!(matches!(
            engine.on_proposal(prop, &state),
            ProposalOutcome::Rejected(ProposalError::InvalidEvidence(_))
        ));
        let _ = keys;
    }

    #[test]
    fn proposal_with_returned_stake_evidence_rejected() {
        // The validator completed its unbond and took the stake
        // back: there is nothing left to slash, so the evidence
        // is not actionable even inside the epoch window.
        let (mut state, _set, keys) = four_validator_state();
        let victim = addr_of(0x22);
        state.unbond(&victim, Amount(100)).unwrap();
        state.advance_epoch(1, 100).unwrap();
        state.advance_epoch(2, 200).unwrap();
        state.complete_unbond(&victim).unwrap();
        let set = ValidatorSet::from_state(&state);
        assert!(set.unbonding.is_empty());
        assert!(!set.evidence_admissible(&victim));
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let mut prop = proposal(block, 0);
        prop.evidence = vec![double_sign_evidence()];
        assert!(matches!(
            engine.on_proposal(prop, &state),
            ProposalOutcome::Rejected(ProposalError::InvalidEvidence(_))
        ));
        let _ = keys;
    }

    #[test]
    fn proposal_timestamp_must_pass_mtp() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        // Genesis is exempt: any timestamp passes.
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), 1);
        assert_eq!(
            engine.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
        // Finalize it (directly, via a precommit quorum fed to the
        // engine) and advance: the next block must exceed the MTP
        // of the ancestors — here the single ancestor timestamp 1.
        // (Finalization is exercised fully in the sim tests; here
        // drive the engine minimally.)
        let mut engine2 = engine_for(ValidatorSet::from_state(&state), me);
        // Manually seed the recent-timestamps window through
        // advance_height with a fake parent header.
        let parent = BlockHeader {
            protocol_version: sicash_core::PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height: 0,
            prev_hash: Hash::zero(),
            tx_root: Block::compute_tx_root(&[]),
            state_root: state.state_root(),
            timestamp: 1000,
            proposer,
            proposer_pubkey: pubkey_of(&keys, proposer),
            nonce: 0,
            target: [0xFF; 32],
        };
        engine2.advance_height(ValidatorSet::from_state(&state), &parent);
        // Phase 13: `advance_height` clears the expected PoW
        // target; the height-1 test blocks carry the max target.
        engine2.set_expected_pow_target([0xFF; 32]);
        assert_eq!(engine2.height(), 1);
        // The designated proposer for height 1 differs from the
        // height-0 proposer (the roulette depends on height).
        let proposer1 = engine2.proposer_for(0).unwrap();
        // Candidate at exactly the MTP (1000) is rejected.
        let block = build_block(&state, 1, parent.hash(), proposer1, pubkey_of(&keys, proposer1), 1000);
        assert!(matches!(
            engine2.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Rejected(ProposalError::Timestamp(_))
        ));
        // MTP + 1 is accepted.
        let block = build_block(&state, 1, parent.hash(), proposer1, pubkey_of(&keys, proposer1), 1001);
        assert_eq!(
            engine2.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
    }

    #[test]
    fn duplicate_vote_does_not_double_count_power() {
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let hash = Hash([0xAB; 32]);
        let sv = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(hash));
        assert_eq!(engine.on_vote(sv.clone()), VoteOutcome::Accepted);
        assert_eq!(engine.on_vote(sv), VoteOutcome::Duplicate);
        // The tally counts the voter once: 100, not 200.
        assert_eq!(
            engine.tally(0, VoteType::Prevote).get(&Some(hash)),
            Some(&100)
        );
    }

    #[test]
    fn vote_log_ids_truncate_as_section4() {
        // §4: voter `abcd..12` (first 4 + last 2 hex), hash
        // `9f3c..77e1` (first 4 + last 4 hex).
        let mut hbytes = [0u8; 32];
        hbytes[0] = 0x9f;
        hbytes[1] = 0x3c;
        hbytes[30] = 0x77;
        hbytes[31] = 0xe1;
        let hash = Hash(hbytes);
        assert_eq!(short_hash(&hash), "9f3c..77e1");
        assert_eq!(fmt_vote_choice(&Some(hash)), "hash:9f3c..77e1");
        assert_eq!(fmt_vote_choice(&None), "nil");
        assert_eq!(fmt_tally_entry(&Some(hash), 1230), "9f3c..77e1:1230");
        assert_eq!(fmt_tally_entry(&None, 0), "nil:0");
        let mut abytes = [0u8; 32];
        abytes[0] = 0xab;
        abytes[1] = 0xcd;
        abytes[31] = 0x12;
        assert_eq!(short_address(&Address(abytes)), "abcd..12");
    }

    #[test]
    fn vote_cast_and_timeout_lines_match_section4() {
        // Exact strings, with fixed ids (not derived keys, so
        // the expectations are not tautological).
        let mut abytes = [0u8; 32];
        abytes[0] = 0xab;
        abytes[1] = 0xcd;
        abytes[31] = 0x12;
        let voter = Address(abytes);
        let mut hbytes = [0u8; 32];
        hbytes[0] = 0x9f;
        hbytes[1] = 0x3c;
        hbytes[30] = 0x77;
        hbytes[31] = 0xe1;
        let hash = Hash(hbytes);
        let mk = |vote_type: VoteType, block_hash: Option<Hash>| Vote {
            voter,
            height: 190,
            round: 42,
            vote_type,
            block_hash,
        };
        assert_eq!(
            vote_cast_prevote_line(&mk(VoteType::Prevote, Some(hash)), false),
            "vote cast=prevote height=190 round=42 voter=abcd..12 choice=hash:9f3c..77e1 locked=false"
        );
        assert_eq!(
            vote_cast_precommit_line(&mk(VoteType::Precommit, Some(hash)), true, false),
            "vote cast=precommit height=190 round=42 voter=abcd..12 choice=hash:9f3c..77e1 lock_set=true finalized=false"
        );
        assert_eq!(
            vote_timeout_line(&mk(VoteType::Precommit, None)),
            "vote timeout=precommit height=190 round=42 voter=abcd..12 choice=nil"
        );
    }

    #[test]
    fn vote_recv_lines_cover_all_outcomes_with_tally() {
        // Four validators at 100 each: total 400, quorum 267.
        // The log lines themselves go to stderr (cargo test
        // captures it per test), so these assertions pin the
        // exact strings the formatter produces for the outcomes
        // the live `on_vote` wrapper will log.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let hash = Hash([0xAB; 32]);
        // Accepted: one peer prevote, 100 of 267.
        let sv = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(hash));
        let outcome = engine.on_vote(sv.clone());
        assert_eq!(outcome, VoteOutcome::Accepted);
        let line = engine.vote_recv_line(&sv.vote, &outcome);
        assert!(
            line.starts_with("vote recv=prevote height=0 round=0 voter="),
            "{line}"
        );
        assert!(line.ends_with("outcome=accepted tally=100/267"), "{line}");
        // Duplicate: same vote again, tally unchanged.
        let outcome = engine.on_vote(sv.clone());
        assert_eq!(outcome, VoteOutcome::Duplicate);
        let line = engine.vote_recv_line(&sv.vote, &outcome);
        assert!(line.ends_with("outcome=duplicate tally=100/267"), "{line}");
        // Buffered: a signature-valid vote for a future round
        // within the +64 cap (round 5, one validator = 100 of
        // 400 < 1/3, so no jump) is buffered, not rejected
        // (ADR-111) — the log line carries no tally yet.
        let future = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 5, VoteType::Prevote, Some(hash));
        let outcome = engine.on_vote(future.clone());
        assert_eq!(outcome, VoteOutcome::Buffered);
        let line = engine.vote_recv_line(&future.vote, &outcome);
        assert!(line.ends_with("outcome=buffered"), "{line}");
        assert_eq!(engine.round(), 0, "buffering must not move the round");
        // Rejected WrongRound: a round past the +64 jump cap
        // (round 70 against engine round 0) is still rejected —
        // only rounds within the cap are buffered (ADR-111).
        let wrong = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 70, VoteType::Prevote, Some(hash));
        let outcome = engine.on_vote(wrong.clone());
        assert!(matches!(
            outcome,
            VoteOutcome::Rejected(VoteRejectReason::WrongRound {
                expected: 0,
                got: 70
            })
        ));
        let line = engine.vote_recv_line(&wrong.vote, &outcome);
        assert!(
            line.ends_with("outcome=rejected reason=WrongRound expected=0 got=70"),
            "{line}"
        );
        // DoubleSign: a conflicting vote from the same voter —
        // the voter is equivocated, so the tally for the new
        // choice is 0 (its first vote no longer counts either).
        let other = Hash([0xCD; 32]);
        let sv2 = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(other));
        let outcome = engine.on_vote(sv2.clone());
        assert!(matches!(outcome, VoteOutcome::DoubleSign(_)));
        let line = engine.vote_recv_line(&sv2.vote, &outcome);
        assert!(line.ends_with("outcome=doublesign tally=0/267"), "{line}");
    }

    #[test]
    fn vote_cast_paths_run_and_prevote_tally_snapshots() {
        // Drives take_prevote / prevote_timeout /
        // precommit_timeout through the new logging call sites
        // and checks the L7 accessors on the same engine: the
        // log lines go to stderr, so the assertions pin the
        // state the lines describe.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        assert!(!engine.has_proposal());
        // No proposal yet: take_prevote waits (and logs
        // nothing — there is no vote to log).
        assert!(engine.take_prevote().is_none());
        // One peer prevote for a hash, then our timeout prevote
        // (nil, unlocked): the snapshot orders hashes first,
        // nil last with its real power.
        let hash = Hash([0xAB; 32]);
        let sv = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(hash));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        let timeout = engine.prevote_timeout().expect("timeout prevote");
        assert_eq!(timeout.block_hash, None);
        assert_eq!(
            engine.prevote_tally(0),
            vec![(Some(hash), 100), (None, 100)]
        );
        assert_eq!(engine.prevote_polka(0), None);
        // Timeout precommit (nil) runs too; second calls are
        // no-ops (one vote per round per type).
        assert!(engine.precommit_timeout().is_some());
        assert!(engine.prevote_timeout().is_none());
        assert!(engine.precommit_timeout().is_none());
    }

    #[test]
    fn resume_at_round_restores_the_persisted_vote_position() {
        // ADR-124 (Part K height 531): a restarted engine
        // must resume at the persisted vote's round, not 0 —
        // the node's restart guard refuses votes behind the
        // persisted round, so round 0 means a vote blackout
        // until timeouts climb past it.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        assert_eq!(engine.round(), 0);
        // The persisted vote: our prevote at round 394.
        let hash = Hash([0xAB; 32]);
        let persisted = signed_vote(DEV_CHAIN_ID, &keys[0], 0, 394, VoteType::Prevote, Some(hash));
        engine.resume_at_round(394);
        assert_eq!(engine.round(), 394);
        engine.record_own_signed_vote(persisted);
        // The resumed vote is in the tally and the round is
        // marked prevoted: no second prevote this round.
        assert_eq!(
            engine.prevote_tally(394),
            vec![(Some(hash), 100), (None, 0)]
        );
        assert!(engine.take_prevote().is_none());
        // Next round votes normally again.
        engine.advance_round();
        assert_eq!(engine.round(), 395);
        let timeout = engine.prevote_timeout().expect("prevote after resume");
        assert_eq!(timeout.round, 395);
        // Resuming never moves the round backwards.
        let (_state, set, _keys) = four_validator_state();
        let mut engine = engine_for(set, me);
        engine.resume_at_round(0);
        assert_eq!(engine.round(), 0);
    }

    #[test]
    fn prevote_polka_reports_the_quorum_choice() {
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let hash = Hash([0xAB; 32]);
        // Three of four validators (300/400 ≥ 267) prevote the
        // hash: polka for the hash.
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.prevote_polka(0), Some(Some(hash)));
        // Nil polka on a fresh engine: three nil prevotes.
        let (_state, set, keys) = four_validator_state();
        let mut engine = engine_for(set, me);
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, None);
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.prevote_polka(0), Some(None));
        assert_eq!(engine.prevote_tally(0), vec![(None, 300)]);
    }

    #[test]
    fn vote_rejected_for_unknown_voter_bad_signature_and_wrong_round() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let hash = Hash([0xAB; 32]);
        // Unknown voter (never bonded).
        let outsider = key(0x99);
        let sv = signed_vote(DEV_CHAIN_ID, &outsider, 0, 0, VoteType::Prevote, Some(hash));
        assert!(matches!(
            engine.on_vote(sv),
            VoteOutcome::Rejected(VoteRejectReason::UnknownVoter)
        ));
        // Bad signature (tampered hash after signing).
        let mut sv = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(hash));
        sv.vote.block_hash = Some(Hash([0xCD; 32]));
        assert!(matches!(
            engine.on_vote(sv),
            VoteOutcome::Rejected(VoteRejectReason::BadSignature(_))
        ));
        // Wrong round: a future round past the +64 jump cap
        // (round 70 against engine round 0) is still rejected —
        // buffering only covers rounds within the cap (ADR-111).
        let sv = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 70, VoteType::Prevote, Some(hash));
        assert!(matches!(
            engine.on_vote(sv),
            VoteOutcome::Rejected(VoteRejectReason::WrongRound { .. })
        ));
        // Wrong height.
        let sv = signed_vote(DEV_CHAIN_ID, &keys[1], 3, 0, VoteType::Prevote, Some(hash));
        assert!(matches!(
            engine.on_vote(sv),
            VoteOutcome::Rejected(VoteRejectReason::WrongHeight { .. })
        ));
        let _ = state;
    }

    #[test]
    fn future_round_vote_is_buffered_and_replayed_on_advance() {
        // ADR-111 regression (height-1234 stall): a
        // signature-valid vote for a future round within the
        // +64 cap is BUFFERED, not dropped — and when the
        // engine reaches that round (here by timeout advance)
        // the vote is replayed into the live tally. On the old
        // code this vote was rejected WrongRound and lost, so
        // the laggard's tally never saw it.
        // Four validators at 100 each: one future vote is 100
        // of 400 < 1/3, so no jump — pure buffering.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let hash = Hash([0xAB; 32]);
        let future = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 1, VoteType::Prevote, Some(hash));
        assert_eq!(engine.on_vote(future.clone()), VoteOutcome::Buffered);
        assert_eq!(engine.round(), 0, "buffering must not move the round");
        assert_eq!(
            engine.prevote_tally(0),
            vec![(None, 0)],
            "a future-round vote must not count at the current round"
        );
        // The same future vote again: duplicate, not a second
        // buffered copy.
        assert_eq!(engine.on_vote(future), VoteOutcome::Duplicate);
        // A conflicting future vote from the same voter is
        // double-sign evidence, exactly as on the live path.
        let conflict =
            signed_vote(DEV_CHAIN_ID, &keys[1], 0, 1, VoteType::Prevote, Some(Hash([0xCD; 32])));
        assert!(matches!(
            engine.on_vote(conflict),
            VoteOutcome::DoubleSign(_)
        ));
        assert_eq!(engine.evidence().len(), 1);
        // Advance to round 1: the buffered vote replays. The
        // voter is now equivocated (its conflict above), so its
        // replayed vote is recorded in the round's table but
        // excluded from the tally (ADR-013) — the tally stays
        // empty, and resending the vote is a Duplicate, not a
        // fresh accept.
        engine.advance_round();
        assert_eq!(engine.round(), 1);
        assert_eq!(
            engine.prevote_tally(1),
            vec![(None, 0)],
            "an equivocated voter's replayed vote must not count"
        );
        let again = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 1, VoteType::Prevote, Some(hash));
        assert_eq!(engine.on_vote(again), VoteOutcome::Duplicate);
    }

    #[test]
    fn third_of_buffered_power_jumps_to_future_round() {
        // ADR-111 regression: when the buffered votes at a
        // future round reach >= 1/3 of voting power, the engine
        // jumps to that round and replays them — the Tendermint
        // +1/3 round-jump rule. Four validators at 100 each:
        // one vote (100 < 400/3) only buffers; the second
        // (200 >= 400/3) jumps.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let hash = Hash([0xAB; 32]);
        let v1 = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 3, VoteType::Prevote, Some(hash));
        assert_eq!(engine.on_vote(v1), VoteOutcome::Buffered);
        assert_eq!(engine.round(), 0);
        let v2 = signed_vote(DEV_CHAIN_ID, &keys[2], 0, 3, VoteType::Prevote, Some(hash));
        assert_eq!(engine.on_vote(v2), VoteOutcome::Accepted);
        assert_eq!(engine.round(), 3, "a third of power must jump the round");
        assert_eq!(
            engine.prevote_tally(3),
            vec![(Some(hash), 200), (None, 0)]
        );
        // A buffered PREVOTE for a round the jump SKIPPED
        // (round 2, buffered before the jump) is retained
        // as past-round evidence (ADR-127, superseding the
        // ADR-111 drop): it lands in round 2's tally, where
        // it can complete a round-2 polka, but it never
        // counts toward round 3's tally or decisions.
        let (_state2, set2, keys2) = four_validator_state();
        let mut engine2 = engine_for(set2, addr_of(0x11));
        let skipped =
            signed_vote(DEV_CHAIN_ID, &keys2[1], 0, 2, VoteType::Prevote, Some(hash));
        assert_eq!(engine2.on_vote(skipped), VoteOutcome::Buffered);
        let j1 = signed_vote(DEV_CHAIN_ID, &keys2[1], 0, 3, VoteType::Prevote, Some(hash));
        assert_eq!(engine2.on_vote(j1), VoteOutcome::Buffered);
        let j2 = signed_vote(DEV_CHAIN_ID, &keys2[2], 0, 3, VoteType::Prevote, Some(hash));
        assert_eq!(engine2.on_vote(j2), VoteOutcome::Accepted);
        assert_eq!(engine2.round(), 3);
        assert_eq!(
            engine2.prevote_tally(2),
            vec![(Some(hash), 100), (None, 0)],
            "a jumped-past buffered prevote is retained as round-2 evidence (ADR-127)"
        );
        assert_eq!(
            engine2.valid_value(),
            None,
            "100 of 400 is no polka: retained evidence alone sets no valid value"
        );
        assert_eq!(
            engine2.prevote_tally(3),
            vec![(Some(hash), 200), (None, 0)]
        );
    }

    #[test]
    fn buffered_votes_cleared_on_height_advance() {
        // ADR-111: the buffer is per-height. A vote buffered
        // for a round of height 0 must not replay into height
        // 1's tally after the height advances.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set.clone(), me);
        let hash = Hash([0xAB; 32]);
        let future = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 1, VoteType::Prevote, Some(hash));
        assert_eq!(engine.on_vote(future), VoteOutcome::Buffered);
        let parent = BlockHeader {
            protocol_version: sicash_core::PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height: 0,
            prev_hash: Hash::zero(),
            tx_root: Hash::zero(),
            state_root: Hash::zero(),
            timestamp: NOW,
            proposer: me,
            proposer_pubkey: [0u8; 32],
            nonce: 0,
            target: [0xFF; 32],
        };
        engine.advance_height(set, &parent);
        assert_eq!(engine.height(), 1);
        assert_eq!(engine.round(), 0);
        engine.advance_round();
        assert_eq!(engine.round(), 1);
        assert_eq!(
            engine.prevote_tally(1),
            vec![(None, 0)],
            "a height-0 buffered vote must not replay at height 1"
        );
    }

    #[test]
    fn advance_round_at_max_is_terminal_safe() {
        // C2: at round u32::MAX, advance_round must not clear
        // the voted flags or the proposal — clearing them would
        // let the node cast a second, conflicting vote at the
        // same (height, round, type). The jump cap makes MAX
        // unreachable through the public paths; this pins the
        // terminal guard directly.
        let (mut state, set, keys) = four_validator_state();
        state.transition_height = Some(0);
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        engine.round = u32::MAX;
        let proposer = engine.proposer_for(u32::MAX).unwrap();
        let block = build_block(
            &state,
            0,
            Hash::zero(),
            proposer,
            pubkey_of(&keys, proposer),
            NOW,
        );
        assert_eq!(
            engine.on_proposal(proposal(block, u32::MAX), &state),
            ProposalOutcome::Accepted
        );
        let vote = engine.take_prevote().expect("prevote at round MAX");
        assert_eq!(vote.round, u32::MAX);
        engine.advance_round();
        assert_eq!(engine.round(), u32::MAX);
        assert!(engine.has_proposal(), "proposal must survive at MAX");
        assert!(
            engine.take_prevote().is_none(),
            "no second prevote at the same (height, round, type)"
        );
        assert!(engine.prevote_timeout().is_none());
    }

    #[test]
    fn round_votes_complete_when_all_voted_nil() {
        // ADR-112 (audit B1): a round in which every validator
        // has prevoted and precommitted is decided — no later
        // honest vote can change the tally — so the node may end
        // it early instead of waiting out the timeout. Four
        // validators at 100 each (quorum 267): all four vote nil
        // here, so nothing finalizes and the round would
        // otherwise burn its full 2 s.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let nil = None;
        // Own nil prevote (timeout path), then the three peers'.
        assert!(engine.prevote_timeout().is_some());
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, nil);
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.prevote_polka(0), Some(None));
        // Own nil precommit (the nil polka lets the engine
        // precommit without waiting for the timeout).
        let pc = engine.take_precommit().expect("nil precommit");
        assert_eq!(pc.block_hash, None);
        assert!(!engine.all_voted(0), "peers have not precommitted yet");
        assert!(
            !engine.nil_polka_all_precommitted(0),
            "peers have not precommitted yet"
        );
        assert!(!engine.round_votes_complete());
        // Two peers precommit nil: still incomplete (third
        // peer missing).
        for k in &keys[1..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, nil);
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(!engine.round_votes_complete());
        // Third peer precommits nil: complete.
        let sv = signed_vote(DEV_CHAIN_ID, &keys[3], 0, 0, VoteType::Precommit, nil);
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        assert!(engine.all_voted(0));
        assert!(engine.nil_polka_all_precommitted(0));
        assert!(engine.round_votes_complete());
        assert!(engine.finalized().is_none(), "nil round finalizes nothing");
    }

    #[test]
    fn round_votes_complete_via_nil_polka_without_own_prevote() {
        // ADR-112, case (b): a validator may precommit without
        // having prevoted (it precommits on seeing the polka),
        // so `round_votes_complete` must NOT require every
        // validator to have prevoted — a nil polka plus every
        // validator precommitted is enough. Here the engine
        // never prevotes at all: the peers' nil prevotes form
        // the polka, the engine precommits nil on it, and the
        // peers' nil precommits complete the round.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let nil = None;
        assert!(engine.take_prevote().is_none(), "no proposal: must wait");
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, nil);
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.prevote_polka(0), Some(None));
        let pc = engine.take_precommit().expect("nil precommit");
        assert_eq!(pc.block_hash, None);
        assert!(!engine.all_voted(0), "own prevote is missing");
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, nil);
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(!engine.all_voted(0), "own prevote is still missing");
        assert!(engine.nil_polka_all_precommitted(0));
        assert!(engine.round_votes_complete());
    }

    #[test]
    fn round_votes_complete_false_while_split() {
        // ADR-112 negative: a split round (prevotes for two
        // different blocks, no polka, nobody precommitted) is
        // NOT complete — the node must still wait for the
        // timeout (or a polka), not advance early.
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let h1 = Hash([0xAB; 32]);
        let h2 = Hash([0xCD; 32]);
        let sv = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(h1));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        let sv = signed_vote(DEV_CHAIN_ID, &keys[2], 0, 0, VoteType::Prevote, Some(h2));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        assert_eq!(engine.prevote_polka(0), None);
        assert!(!engine.all_voted(0));
        assert!(!engine.nil_polka_all_precommitted(0));
        assert!(!engine.round_votes_complete());
    }

    #[test]
    fn double_sign_marks_voter_equivocated_and_excludes_its_power() {
        let (_state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let h1 = Hash([0x11; 32]);
        let h2 = Hash([0x22; 32]);
        let a = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(h1));
        let b = signed_vote(DEV_CHAIN_ID, &keys[1], 0, 0, VoteType::Prevote, Some(h2));
        assert_eq!(engine.on_vote(a), VoteOutcome::Accepted);
        let outcome = engine.on_vote(b);
        let evidence = match outcome {
            VoteOutcome::DoubleSign(ev) => ev,
            other => panic!("expected DoubleSign, got {other:?}"),
        };
        // The evidence verifies independently.
        assert_eq!(
            crate::vote::verify_double_sign_evidence(
                DEV_CHAIN_ID,
                &evidence.first,
                &evidence.second
            )
            .unwrap(),
            addr_of(0x22)
        );
        assert_eq!(engine.evidence().len(), 1);
        // The equivocator's power is excluded from the tally: the
        // only vote for h1 came from the equivocator, so h1 has no
        // counted power at all (no entry) and no quorum.
        assert_eq!(engine.tally(0, VoteType::Prevote).get(&Some(h1)), None);
        assert!(!engine.has_quorum(0, VoteType::Prevote, Some(h1)));
    }

    #[test]
    fn locked_node_prevotes_its_locked_block_not_a_new_proposal() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_a = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW);
        let hash_a = block_a.hash();
        assert_eq!(
            engine.on_proposal(proposal(block_a.clone(), 0), &state),
            ProposalOutcome::Accepted
        );
        // Drive a prevote quorum for A: three of four validators
        // (300/400) prevote A — the node precommits A and locks.
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash_a));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        // The node's own prevote for A.
        let mine = engine.take_prevote().expect("node prevotes its proposal");
        assert_eq!(mine.block_hash, Some(hash_a));
        // Now the precommit: a polka for A exists (400/400), so the
        // node precommits A and locks on it.
        let pre = engine.take_precommit().expect("node precommits on polka");
        assert_eq!(pre.block_hash, Some(hash_a));
        assert_eq!(
            engine.locked,
            Some(LockedValue {
                block_hash: hash_a,
                round: 0,
                block: Some(block_a.clone()),
            })
        );
        // Round 1: a different proposer proposes a different block
        // B. The locked node must prevote A, not B — there is no
        // polka for B in a round above the lock round.
        engine.advance_round();
        assert_eq!(engine.round(), 1);
        let proposer1 = engine.proposer_for(1).unwrap();
        let block_b = build_block(&state, 0, Hash::zero(), proposer1, pubkey_of(&keys, proposer1), NOW + 1);
        let hash_b = block_b.hash();
        assert_ne!(hash_b, hash_a);
        assert_eq!(
            engine.on_proposal(proposal(block_b, 1), &state),
            ProposalOutcome::Accepted
        );
        let prevote = engine.take_prevote().expect("locked node prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_a),
            "a locked node prevotes its locked block, not the new proposal"
        );
    }

    #[test]
    fn lock_releases_on_polka_in_a_higher_round() {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        // Lock on A in round 0 (as in the previous test).
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_a = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW);
        let hash_a = block_a.hash();
        engine.on_proposal(proposal(block_a, 0), &state);
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash_a));
            engine.on_vote(sv);
        }
        engine.take_prevote();
        engine.take_precommit();
        assert!(engine.locked.is_some());
        // Round 1: a polka for B forms (three prevotes for B).
        engine.advance_round();
        let block_b = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW + 1);
        let hash_b = block_b.hash();
        assert_ne!(hash_b, hash_a);
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Prevote, Some(hash_b));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.has_polka_between(hash_b, 0, 2));
        assert!(!engine.has_polka_between(hash_a, 0, 2));
        // Round 2: the designated proposer *re-proposes* block B
        // (the block keeps its original builder in the header; the
        // proposal names the round-2 proposer). The node is locked
        // on A, but the round-1 polka for B is above the lock round,
        // so it prevotes B — the lock releases.
        engine.advance_round();
        assert_eq!(engine.round(), 2);
        let proposer2 = engine.proposer_for(2).unwrap();
        let reproposal = Proposal {
            height: 0,
            round: 2,
            proposer: proposer2,
            block: block_b,
            evidence: vec![],
        };
        assert_eq!(
            engine.on_proposal(reproposal, &state),
            ProposalOutcome::Accepted
        );
        let prevote = engine.take_prevote().expect("locked node prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_b),
            "a polka in a round above the lock round releases the lock"
        );
    }

    /// ADR-125 test setup: the height-891 shape at round 0.
    /// The node prevotes X, its precommit is burned on nil by
    /// `precommit_timeout` BEFORE the polka is visible, then
    /// the polka for X forms in the tally. The node is
    /// unlocked, holds X's validated body, and its one-shot
    /// precommit for round 0 is spent. Returns the engine in
    /// that state (still round 0).
    fn burned_precommit_polka_engine() -> (State, Vec<SigningKey>, Engine, Hash) {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer0,
            pubkey_of(&keys, proposer0),
            NOW,
        );
        let hash_x = block_x.hash();
        assert_eq!(
            engine.on_proposal(proposal(block_x, 0), &state),
            ProposalOutcome::Accepted
        );
        let mine = engine.take_prevote().expect("node prevotes its proposal");
        assert_eq!(mine.block_hash, Some(hash_x));
        let burned = engine
            .precommit_timeout()
            .expect("timeout burns the precommit");
        assert_eq!(burned.block_hash, None, "burned precommit is nil");
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(
            engine.has_quorum(0, VoteType::Prevote, Some(hash_x)),
            "polka for X formed at round 0"
        );
        assert!(
            engine.take_precommit().is_none(),
            "the round-0 precommit is already spent"
        );
        assert!(engine.locked.is_none(), "no lock without a precommit for X");
        assert!(engine.finalized().is_none());
        (state, keys, engine, hash_x)
    }

    #[test]
    fn valid_value_prevoted_after_nil_precommit_burns_polka_round() {
        // ADR-125 regression (live Part K height 891): a polka
        // formed for X, but this node's precommit was burned
        // on nil before the polka was visible, so it never
        // locked. Next round, slot empty, it must prevote X
        // from the valid value — pre-ADR-125 it waited here
        // and prevoted nil on timeout, splitting against the
        // locked majority for 118 rounds.
        let (_state, keys, mut engine, hash_x) = burned_precommit_polka_engine();
        engine.advance_round();
        assert_eq!(engine.round(), 1);
        assert!(!engine.has_proposal(), "slot is empty in round 1");
        let prevote = engine
            .take_prevote()
            .expect("unlocked node prevotes the valid value");
        assert_eq!(
            prevote.block_hash,
            Some(hash_x),
            "valid value prevoted with an empty slot"
        );
        // The round-1 polka precommits X and finalizes with a
        // precommit quorum (own + two peers = 300 >= 267).
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let pre = engine
            .take_precommit()
            .expect("node precommits on the round-1 polka");
        assert_eq!(pre.block_hash, Some(hash_x));
        for k in &keys[1..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Precommit, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let fin = engine.finalized().expect("height finalizes on X");
        assert_eq!(fin.block.hash(), hash_x);
    }

    #[test]
    fn valid_value_dominates_competing_slot_proposal() {
        // ADR-125, 891 variant: the next round's slot holds a
        // competing block B. The unlocked node still prevotes
        // the valid value X — the network already polka'd X;
        // prevoting B would re-split the round.
        let (state, keys, mut engine, hash_x) = burned_precommit_polka_engine();
        engine.advance_round();
        let proposer1 = engine.proposer_for(1).unwrap();
        let block_b = build_block(
            &state,
            0,
            Hash::zero(),
            proposer1,
            pubkey_of(&keys, proposer1),
            NOW + 1,
        );
        let hash_b = block_b.hash();
        assert_ne!(hash_b, hash_x);
        assert_eq!(
            engine.on_proposal(proposal(block_b, 1), &state),
            ProposalOutcome::Accepted
        );
        let prevote = engine
            .take_prevote()
            .expect("unlocked node prevotes the valid value");
        assert_eq!(
            prevote.block_hash,
            Some(hash_x),
            "valid value dominates the competing slot proposal"
        );
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let pre = engine
            .take_precommit()
            .expect("node precommits on the round-1 polka");
        assert_eq!(pre.block_hash, Some(hash_x));
        for k in &keys[1..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Precommit, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let fin = engine.finalized().expect("height finalizes on X");
        assert_eq!(fin.block.hash(), hash_x);
    }

    #[test]
    fn valid_value_prevote_timeout_casts_valid_not_nil() {
        // ADR-125: the timeout path is half of the 891 split
        // (the unlocked node ran a round ahead and cast
        // timeout nils). With a prevotable valid value held,
        // `prevote_timeout` casts it instead of nil.
        let (_state, keys, mut engine, hash_x) = burned_precommit_polka_engine();
        engine.advance_round();
        let timeout = engine
            .prevote_timeout()
            .expect("timeout prevote is cast");
        assert_eq!(
            timeout.block_hash,
            Some(hash_x),
            "timeout prevote is the valid value, not nil"
        );
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let pre = engine
            .take_precommit()
            .expect("node precommits on the round-1 polka");
        assert_eq!(pre.block_hash, Some(hash_x));
        for k in &keys[1..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Precommit, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let fin = engine.finalized().expect("height finalizes on X");
        assert_eq!(fin.block.hash(), hash_x);
    }

    #[test]
    fn valid_value_unlock_requires_polka_round_strictly_above_lock_round() {
        // ADR-125 safety twin: locked on L at round 0. A polka
        // for X at round 0 (valid round == lock round) must
        // NOT unlock — the strict comparison is the safety
        // rule. A polka for X at round 1 (valid round > lock
        // round) unlocks. The vr == lr state cannot arise
        // from `take_precommit` (locking on L at round 0
        // requires L's own polka at round 0, and one tally
        // holds at most one quorum), so the lock is restored
        // through the C6 own-precommit path instead: the
        // node's own precommit for L, observed via gossip,
        // while X's round-0 polka stands in the tally.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_l = build_block(
            &state,
            0,
            Hash::zero(),
            proposer0,
            pubkey_of(&keys, proposer0),
            NOW,
        );
        let hash_l = block_l.hash();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer0,
            pubkey_of(&keys, proposer0),
            NOW + 1,
        );
        let hash_x = block_x.hash();
        assert_ne!(hash_x, hash_l);
        assert_eq!(
            engine.on_proposal(proposal(block_l, 0), &state),
            ProposalOutcome::Accepted
        );
        // X's body is validated and cached (ADR-123) even
        // though the slot keeps L.
        assert!(matches!(
            engine.on_proposal(proposal(block_x, 0), &state),
            ProposalOutcome::Rejected(ProposalError::DuplicateProposal { .. })
        ));
        // Own prevote goes to the slot block L; the three
        // peers prevote X — a round-0 polka for X (300 >= 267).
        let mine = engine.take_prevote().expect("node prevotes its proposal");
        assert_eq!(mine.block_hash, Some(hash_l));
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.has_quorum(0, VoteType::Prevote, Some(hash_x)));
        // The node's own precommit for L (cast before a
        // restart, received back via gossip) restores the
        // lock on L at round 0 (C6).
        let own_pre = signed_vote(
            DEV_CHAIN_ID,
            &keys[0],
            0,
            0,
            VoteType::Precommit,
            Some(hash_l),
        );
        assert_eq!(engine.on_vote(own_pre), VoteOutcome::Accepted);
        let locked = engine.locked.as_ref().expect("C6 restore locks on L");
        assert_eq!(locked.block_hash, hash_l);
        assert_eq!(locked.round, 0);
        // Round 1: valid round (0) == lock round (0) — the
        // lock must hold.
        engine.advance_round();
        let prevote = engine.take_prevote().expect("locked node prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_l),
            "a polka at the lock round itself never unlocks"
        );
        // A polka for X at round 1 (valid round 1 > lock
        // round 0) releases the lock.
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.has_quorum(1, VoteType::Prevote, Some(hash_x)));
        engine.advance_round();
        let prevote = engine.take_prevote().expect("locked node prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_x),
            "a polka strictly above the lock round unlocks to the valid value"
        );
    }

    #[test]
    fn valid_value_without_local_body_is_never_prevoted() {
        // ADR-125 no-body guard: a polka for a hash whose
        // proposal this node never received must not become
        // a prevote — the node never prevotes a hash known
        // only from the tally. Once the body arrives, the
        // same hash is prevoted normally.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer0,
            pubkey_of(&keys, proposer0),
            NOW,
        );
        let hash_x = block_x.hash();
        // Burn the precommit first so the coming polka cannot
        // lock this node (the lock would mask the guard).
        let burned = engine
            .precommit_timeout()
            .expect("timeout burns the precommit");
        assert_eq!(burned.block_hash, None);
        // The peers polka X; X's proposal never reaches us.
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.has_quorum(0, VoteType::Prevote, Some(hash_x)));
        assert!(engine.take_precommit().is_none());
        assert!(engine.locked.is_none());
        engine.advance_round();
        assert!(
            engine.take_prevote().is_none(),
            "a hash known only from the tally is not prevoted"
        );
        let timeout = engine
            .prevote_timeout()
            .expect("timeout prevote is cast");
        assert_eq!(
            timeout.block_hash, None,
            "timeout prevote stays nil without the body"
        );
        // The body arrives as a re-proposal: now X is
        // prevoted.
        engine.advance_round();
        let proposer2 = engine.proposer_for(2).unwrap();
        let reproposal = Proposal {
            height: 0,
            round: 2,
            proposer: proposer2,
            block: block_x,
            evidence: vec![],
        };
        assert_eq!(
            engine.on_proposal(reproposal, &state),
            ProposalOutcome::Accepted
        );
        let prevote = engine.take_prevote().expect("node prevotes X");
        assert_eq!(prevote.block_hash, Some(hash_x));
    }

    #[test]
    fn valid_value_tracks_max_polka_round_and_clears_on_height() {
        // ADR-125 API pins: the valid value records the
        // maximum polka round, resolves its body, drives
        // `repropose_block` dominance, and clears on height
        // advance.
        let (state, set, keys) = four_validator_state();
        let set_next = set.clone();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer0,
            pubkey_of(&keys, proposer0),
            NOW,
        );
        let hash_x = block_x.hash();
        assert_eq!(engine.valid_value(), None);
        assert_eq!(engine.valid_value_block(), None);
        assert_eq!(engine.repropose_block(), None);
        engine.on_proposal(proposal(block_x.clone(), 0), &state);
        engine.take_prevote();
        engine.precommit_timeout();
        for k in &keys[1..] {
            engine.on_vote(signed_vote(
                DEV_CHAIN_ID,
                k,
                0,
                0,
                VoteType::Prevote,
                Some(hash_x),
            ));
        }
        assert_eq!(engine.valid_value(), Some((hash_x, 0)));
        assert_eq!(engine.valid_value_block(), Some(&block_x));
        assert_eq!(engine.prevotable_valid_value(), Some(hash_x));
        assert_eq!(
            engine.repropose_block().map(|b| b.hash()),
            Some(hash_x),
            "unlocked node re-proposes the valid value"
        );
        // A later polka raises the recorded round.
        engine.advance_round();
        engine.take_prevote();
        for k in &keys[1..] {
            engine.on_vote(signed_vote(
                DEV_CHAIN_ID,
                k,
                0,
                1,
                VoteType::Prevote,
                Some(hash_x),
            ));
        }
        assert_eq!(engine.valid_value(), Some((hash_x, 1)));
        // Finalize and advance: the valid value is per-height.
        engine.take_precommit();
        for k in &keys[1..3] {
            engine.on_vote(signed_vote(
                DEV_CHAIN_ID,
                k,
                0,
                1,
                VoteType::Precommit,
                Some(hash_x),
            ));
        }
        let fin = engine.finalized().expect("height finalizes").clone();
        engine.advance_height(set_next, &fin.block.header);
        assert_eq!(engine.valid_value(), None);
        assert_eq!(engine.valid_value_block(), None);
        assert_eq!(engine.repropose_block(), None);
    }

    /// ADR-127 test setup: the height-1864 stake shape — five
    /// validators, total 13320, quorum 8881. `me` (3520, the
    /// bootstrap analogue) plus the 4020 validator cannot form
    /// a quorum alone (7540); the trio (2050+1905+1825 = 5780)
    /// cannot either; trio + either big validator can.
    /// Keys are returned in stake order [3520, 4020, 2050,
    /// 1905, 1825]; the engine under test is keys[0].
    fn incident_1864_state() -> (State, ValidatorSet, Vec<SigningKey>) {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let mut keys = Vec::new();
        for seed in [0x11u8, 0x22, 0x33, 0x44, 0x55] {
            let k = key(seed);
            let pk = k.verifying_key().to_bytes();
            genesis
                .initial_balances
                .insert(Address::from_pubkey(&pk), Amount(10_000));
            keys.push(k);
        }
        let mut state = genesis.into_state();
        for (k, stake) in keys.iter().zip([3520u128, 4020, 2050, 1905, 1825]) {
            let pk = k.verifying_key().to_bytes();
            state
                .bond(&Address::from_pubkey(&pk), &pk, Amount(stake))
                .unwrap();
        }
        let set = ValidatorSet::from_state(&state);
        assert_eq!(set.total_power(), 13320);
        (state, set, keys)
    }

    #[test]
    fn past_round_polka_evidence_sets_valid_value_and_finalizes() {
        // ADR-127 regression (live Part K height 1864): this
        // node runs ahead in rounds. At round 5 the slower
        // validators polka X (trio 5780 + 4020 = 9800 >= 8881)
        // and lock on it; their round-5 prevotes and X's
        // round-5 proposal reach this node only at round 8.
        // Pre-ADR-127 every one of those messages died as
        // WrongRound: the local tally never showed the polka,
        // valid_value stayed None, and the node nil-prevoted
        // against the locked trio for 194 rounds until a
        // restart. With past-round evidence retained, the
        // node records the polka, prevotes X, and the height
        // finalizes without a restart.
        let (state, set, keys) = incident_1864_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer5 = engine.proposer_for(5).unwrap();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer5,
            pubkey_of(&keys, proposer5),
            NOW,
        );
        let hash_x = block_x.hash();
        // This node races ahead: rounds 5-7 end on timeout
        // nils (X's proposal has not reached it yet).
        for _ in 0..5 {
            engine.advance_round();
        }
        for _ in 0..3 {
            let t = engine.prevote_timeout().expect("timeout prevote cast");
            assert_eq!(t.block_hash, None, "ahead node nil-prevotes");
            engine.advance_round();
        }
        assert_eq!(engine.round(), 8);
        assert_eq!(engine.valid_value(), None);
        // X's round-5 proposal arrives late: validated and
        // cached (ADR-127 cache-only path), outcome still
        // WrongRound — the slot and round are untouched.
        let outcome = engine.on_proposal(proposal(block_x, 5), &state);
        assert!(
            matches!(
                outcome,
                ProposalOutcome::Rejected(ProposalError::WrongRound {
                    expected: 8,
                    got: 5
                })
            ),
            "past-round proposal reports WrongRound, got {outcome:?}"
        );
        assert_eq!(engine.round(), 8, "cache-only path never moves the round");
        assert!(!engine.has_proposal(), "cache-only path never fills the slot");
        // The delayed round-5 prevotes arrive: retained as
        // evidence, they complete the round-5 polka locally.
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 5, VoteType::Prevote, Some(hash_x));
            assert_eq!(
                engine.on_vote(sv),
                VoteOutcome::Accepted,
                "past-round prevote admitted as evidence"
            );
        }
        assert!(engine.has_quorum(5, VoteType::Prevote, Some(hash_x)));
        assert_eq!(
            engine.valid_value(),
            Some((hash_x, 5)),
            "past-round polka recorded as the valid value"
        );
        assert_eq!(
            engine.prevotable_valid_value(),
            Some(hash_x),
            "body resolved from the past-round cache"
        );
        // The node now prevotes X instead of nil, the trio
        // joins (3520 + 5780 = 9300 >= 8881), and the height
        // finalizes — no restart.
        let prevote = engine
            .take_prevote()
            .expect("node prevotes the past-round valid value");
        assert_eq!(prevote.block_hash, Some(hash_x));
        for k in &keys[2..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 8, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let pre = engine
            .take_precommit()
            .expect("node precommits on the round-8 polka");
        assert_eq!(pre.block_hash, Some(hash_x));
        for k in &keys[2..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 8, VoteType::Precommit, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let fin = engine.finalized().expect("height finalizes on X");
        assert_eq!(fin.block.hash(), hash_x);
    }

    #[test]
    fn past_round_polka_below_lock_round_never_unlocks() {
        // ADR-127 safety twin: locked on L at round 5. A
        // past-round polka for X at round 4, observed late,
        // must not unlock (polka round <= lock round; the
        // max-round keeping in refresh_valid_value plus the
        // strict-> unlock rule both guard this). A polka for
        // X at round 7, also observed late, unlocks.
        let (state, set, keys) = incident_1864_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer5 = engine.proposer_for(5).unwrap();
        let block_l = build_block(
            &state,
            0,
            Hash::zero(),
            proposer5,
            pubkey_of(&keys, proposer5),
            NOW,
        );
        let hash_l = block_l.hash();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer5,
            pubkey_of(&keys, proposer5),
            NOW + 1,
        );
        let hash_x = block_x.hash();
        assert_ne!(hash_l, hash_x);
        // Lock on L at round 5 (polka + precommit).
        for _ in 0..5 {
            engine.advance_round();
        }
        assert_eq!(
            engine.on_proposal(proposal(block_l, 5), &state),
            ProposalOutcome::Accepted
        );
        assert_eq!(
            engine.take_prevote().expect("prevote L").block_hash,
            Some(hash_l)
        );
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 5, VoteType::Prevote, Some(hash_l));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(
            engine.take_precommit().expect("precommit L").block_hash,
            Some(hash_l)
        );
        assert_eq!(engine.locked.as_ref().map(|l| l.round), Some(5));
        assert_eq!(engine.valid_value(), Some((hash_l, 5)));
        // Late evidence: X polka'd at round 4 (below the lock
        // round). Observed at round 8.
        for _ in 0..3 {
            engine.advance_round();
        }
        assert_eq!(engine.round(), 8);
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 4, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.has_quorum(4, VoteType::Prevote, Some(hash_x)));
        assert_eq!(
            engine.valid_value(),
            Some((hash_l, 5)),
            "an older polka never replaces the valid value"
        );
        // Cache X's body (round-4 proposal, late) so the
        // no-body guard cannot mask the unlock check.
        let _ = engine.on_proposal(proposal(block_x.clone(), 4), &state);
        let prevote = engine.take_prevote().expect("locked node prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_l),
            "past-round polka at round 4 does not unlock a round-5 lock"
        );
        // Positive control: X polka at round 7 (above the
        // lock round), observed late at round 9, unlocks.
        engine.advance_round();
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 7, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.valid_value(), Some((hash_x, 7)));
        let prevote = engine.take_prevote().expect("unlocked node prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_x),
            "past-round polka strictly above the lock round unlocks"
        );
    }

    #[test]
    fn past_round_polka_without_body_not_prevoted_until_body_cached() {
        // ADR-127 no-body guard on the past-round path: a
        // polka learned from late prevotes sets the valid
        // value, but the hash is not prevoted until its body
        // is validated and cached (here via the past-round
        // cache-only proposal path).
        let (state, set, keys) = incident_1864_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer5 = engine.proposer_for(5).unwrap();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer5,
            pubkey_of(&keys, proposer5),
            NOW,
        );
        let hash_x = block_x.hash();
        for _ in 0..8 {
            engine.advance_round();
        }
        // Late prevotes only — X's proposal never arrives.
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 5, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.valid_value(), Some((hash_x, 5)));
        assert_eq!(
            engine.prevotable_valid_value(),
            None,
            "tally-known hash without a body is not prevotable"
        );
        assert!(
            engine.take_prevote().is_none(),
            "node waits rather than prevoting a bodyless hash"
        );
        let timeout = engine.prevote_timeout().expect("timeout prevote cast");
        assert_eq!(
            timeout.block_hash, None,
            "timeout prevote stays nil without the body"
        );
        // The body arrives as a late round-5 proposal: cached,
        // and X becomes prevotable.
        engine.advance_round();
        let _ = engine.on_proposal(proposal(block_x, 5), &state);
        assert_eq!(engine.prevotable_valid_value(), Some(hash_x));
        let prevote = engine.take_prevote().expect("node prevotes X");
        assert_eq!(prevote.block_hash, Some(hash_x));
    }

    #[test]
    fn past_round_evidence_window_bounds_admission() {
        // ADR-127 window pins: at round 100 the evidence
        // window is [36, 100]. Round-35 prevotes/proposals
        // are rejected and leave no trace; round-36 prevotes
        // are admitted; past-round PRECOMMITS are never
        // admitted (finality still requires a current-round
        // precommit quorum); equivocation on a retained round
        // is detected exactly as on the live path.
        let (state, set, keys) = incident_1864_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer36 = engine.proposer_for(36).unwrap();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer36,
            pubkey_of(&keys, proposer36),
            NOW,
        );
        let hash_x = block_x.hash();
        for _ in 0..100 {
            engine.advance_round();
        }
        assert_eq!(engine.round(), 100);
        // Below the window: rejected, no evidence retained.
        let sv = signed_vote(DEV_CHAIN_ID, &keys[2], 0, 35, VoteType::Prevote, Some(hash_x));
        assert_eq!(
            engine.on_vote(sv),
            VoteOutcome::Rejected(VoteRejectReason::WrongRound {
                expected: 100,
                got: 35
            })
        );
        let outcome = engine.on_proposal(proposal(block_x.clone(), 35), &state);
        assert!(matches!(
            outcome,
            ProposalOutcome::Rejected(ProposalError::WrongRound { .. })
        ));
        // Window floor: admitted.
        let sv = signed_vote(DEV_CHAIN_ID, &keys[2], 0, 36, VoteType::Prevote, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        // Past-round precommit: still rejected.
        let sv = signed_vote(DEV_CHAIN_ID, &keys[2], 0, 36, VoteType::Precommit, Some(hash_x));
        assert_eq!(
            engine.on_vote(sv),
            VoteOutcome::Rejected(VoteRejectReason::WrongRound {
                expected: 100,
                got: 36
            }),
            "past-round precommits are not evidence-admitted"
        );
        // Complete the round-36 polka from retained evidence.
        for k in [&keys[1], &keys[3], &keys[4]] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 36, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.valid_value(), Some((hash_x, 36)));
        assert_eq!(
            engine.prevotable_valid_value(),
            None,
            "the round-35 proposal was outside the window: body not cached"
        );
        // In-window late proposal caches the body.
        let _ = engine.on_proposal(proposal(block_x, 36), &state);
        assert_eq!(engine.prevotable_valid_value(), Some(hash_x));
        // Duplicate past-round prevote is a duplicate, and a
        // conflicting one is double-sign evidence that
        // excludes the voter (tally drops below quorum; the
        // recorded valid value is not retracted, ADR-125).
        let sv = signed_vote(DEV_CHAIN_ID, &keys[2], 0, 36, VoteType::Prevote, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Duplicate);
        let sv = signed_vote(DEV_CHAIN_ID, &keys[2], 0, 36, VoteType::Prevote, None);
        assert!(matches!(engine.on_vote(sv), VoteOutcome::DoubleSign(_)));
        assert!(
            !engine.has_quorum(36, VoteType::Prevote, Some(hash_x)),
            "equivocator's power is excluded from the retained tally"
        );
        assert_eq!(
            engine.valid_value(),
            Some((hash_x, 36)),
            "recorded polka is not retracted on later equivocation"
        );
    }

    #[test]
    fn buffered_prevote_jumped_past_becomes_past_round_evidence() {
        // ADR-127: a prevote buffered for a future round
        // (ADR-111) whose round the engine then jumps past
        // used to be dropped in replay — the same evidence
        // loss as a late arrival, through the other door. It
        // is now retained as past-round evidence.
        let (state, set, keys) = incident_1864_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer3 = engine.proposer_for(3).unwrap();
        let block_x = build_block(
            &state,
            0,
            Hash::zero(),
            proposer3,
            pubkey_of(&keys, proposer3),
            NOW,
        );
        let hash_x = block_x.hash();
        let proposer10 = engine.proposer_for(10).unwrap();
        let block_y = build_block(
            &state,
            0,
            Hash::zero(),
            proposer10,
            pubkey_of(&keys, proposer10),
            NOW + 1,
        );
        // E's round-3 prevote for X is buffered (1825 < 1/3
        // of 13320, so no ADR-111 jump).
        let sv = signed_vote(DEV_CHAIN_ID, &keys[4], 0, 3, VoteType::Prevote, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Buffered);
        // A valid round-10 proposal jumps the engine past
        // round 3; the buffered prevote must survive as
        // round-3 evidence.
        assert_eq!(
            engine.on_proposal(proposal(block_y, 10), &state),
            ProposalOutcome::Accepted
        );
        assert_eq!(engine.round(), 10);
        assert_eq!(
            engine.prevote_tally(3),
            vec![(Some(hash_x), 1825), (None, 0)],
            "jumped-past buffered prevote retained in the round-3 tally"
        );
        // The rest of the round-3 polka arrives late and
        // completes it (1825 + 2050 + 1905 + 4020 = 9800).
        for k in [&keys[1], &keys[2], &keys[3]] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 3, VoteType::Prevote, Some(hash_x));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(engine.valid_value(), Some((hash_x, 3)));
        // With X's body cached via the late round-3 proposal,
        // the valid value dominates the round-10 slot (Y).
        let _ = engine.on_proposal(proposal(block_x, 3), &state);
        let prevote = engine.take_prevote().expect("node prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_x),
            "past-round valid value dominates the slot proposal"
        );
    }

    #[test]
    fn take_precommit_retains_locked_block_and_clears_on_height() {
        // Part F wedge fix (primary, engine half): the lock keeps
        // the BLOCK, not just the hash, so the node can re-propose
        // it. The retained block survives round advances (the
        // per-round proposal is cleared by them) and is cleared
        // with the lock on height advance.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_a = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW);
        let hash_a = block_a.hash();
        engine.on_proposal(proposal(block_a.clone(), 0), &state);
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash_a));
            engine.on_vote(sv);
        }
        engine.take_prevote();
        engine.take_precommit();
        assert_eq!(
            engine.locked_block().map(|b| b.hash()),
            Some(hash_a),
            "lock retains the block it was taken on"
        );
        assert_eq!(
            engine.locked_block().unwrap(),
            &block_a,
            "retained block is the locked block itself"
        );
        engine.advance_round();
        assert_eq!(
            engine.locked_block().map(|b| b.hash()),
            Some(hash_a),
            "round advance clears the proposal, not the locked block"
        );
        assert!(!engine.has_proposal(), "proposal cleared by round advance");
    }

    #[test]
    fn lock_without_held_proposal_retains_no_block() {
        // The fallback path: a polka for A forms from peer votes
        // alone (300/400) while this node holds NO proposal — the
        // node still locks (the tally rule is unchanged) but has
        // no block to retain, so `locked_block` is None and the
        // node degrades to today's behaviour instead of inventing
        // a block. This is also the neuter for the node-level
        // wedge test: a lock with no retained block cannot be
        // re-proposed.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_a = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW);
        let hash_a = block_a.hash();
        assert!(!engine.has_proposal(), "no proposal held");
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash_a));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let pre = engine.take_precommit().expect("polka precommits");
        assert_eq!(pre.block_hash, Some(hash_a));
        assert!(engine.locked.is_some(), "lock is taken on the polka");
        assert_eq!(
            engine.locked_block(),
            None,
            "no proposal held at lock time means no block retained"
        );
    }

    #[test]
    fn duplicate_rejected_winner_locks_with_body_and_finalizes_next_round() {
        // ADR-123 regression (live Part J height 9413): B loses
        // round 0's first-seen race to A and is rejected as a
        // duplicate. B then wins the tie-break: in round 1 every
        // validator prevotes and precommits B — but B is never
        // re-proposed (in the live wedge nobody could re-propose
        // it: every lock was orphaned). Before ADR-123 the lock
        // taken in round 1 retained no body (the slot was empty)
        // and finalization starved on `pending_finality` despite
        // the unanimous quorum. Now B's validated body is cached
        // at rejection time, the round-1 lock retains it, and
        // the precommit quorum finalizes B from the cache.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_a = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW);
        let hash_a = block_a.hash();
        let block_b = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW + 1);
        let hash_b = block_b.hash();
        assert_ne!(hash_a, hash_b);
        assert_eq!(
            engine.on_proposal(proposal(block_a, 0), &state),
            ProposalOutcome::Accepted
        );
        assert_eq!(
            engine.on_proposal(proposal(block_b.clone(), 0), &state),
            ProposalOutcome::Rejected(ProposalError::DuplicateProposal { existing: hash_a }),
            "the competing valid proposal still loses the slot"
        );
        assert!(
            engine.seen_proposals.contains_key(&hash_b),
            "but its validated body is cached for the height (ADR-123)"
        );
        // Round 1: the slot is cleared and B is never re-proposed.
        engine.advance_round();
        assert!(!engine.has_proposal(), "round advance clears the slot");
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Prevote, Some(hash_b));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let pre = engine.take_precommit().expect("polka for B precommits");
        assert_eq!(pre.block_hash, Some(hash_b));
        assert_eq!(
            engine.locked_block(),
            Some(&block_b),
            "the round-1 lock retains B's body from the cache, not an orphaned hash"
        );
        // Complete the precommit quorum for B (own + 2 peers).
        for k in &keys[1..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 1, VoteType::Precommit, Some(hash_b));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let fin = engine
            .finalized()
            .expect("quorum for the cached winner finalizes without any re-proposal");
        assert_eq!(fin.block.hash(), hash_b);
        assert_eq!(fin.precommits.len(), 3, "finality proof is the round-1 quorum");
        assert_eq!(engine.pending_finality, None);
    }

    #[test]
    fn precommit_quorum_for_cached_competitor_finalizes_while_slot_holds_other() {
        // ADR-123 regression, same-round form (live Part J
        // height 9413): the slot holds A while a precommit
        // quorum for the duplicate-rejected B is observed.
        // Before ADR-123 `finalize_by_hash` required the slot to
        // match, so this set `pending_finality` and waited for a
        // B proposal that could never be re-proposed. Now B
        // finalizes from the validated cache immediately.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_a = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW);
        let hash_a = block_a.hash();
        let block_b = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW + 1);
        let hash_b = block_b.hash();
        assert_eq!(
            engine.on_proposal(proposal(block_a, 0), &state),
            ProposalOutcome::Accepted
        );
        assert_eq!(
            engine.on_proposal(proposal(block_b, 0), &state),
            ProposalOutcome::Rejected(ProposalError::DuplicateProposal { existing: hash_a })
        );
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, Some(hash_b));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert_eq!(
            engine.proposal().map(|p| p.block.hash()),
            Some(hash_a),
            "the slot still holds A — finalization cannot have come from it"
        );
        let fin = engine
            .finalized()
            .expect("quorum for B finalizes from the cache immediately");
        assert_eq!(fin.block.hash(), hash_b);
        assert_eq!(fin.precommits.len(), 3);
        assert_eq!(
            engine.pending_finality, None,
            "pending finality must not remain set once the cached body resolves"
        );
    }

    #[test]
    fn prevote_fallback_prevotes_frozen_winner_without_proposal() {
        // Part F wedge fix (complement): with no proposal held
        // this round, a set fallback is prevoted; a live proposal
        // still wins; the fallback survives a round advance (that
        // is its purpose) and is cleared explicitly.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer0 = engine.proposer_for(0).unwrap();
        let block_a = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW);
        let hash_a = block_a.hash();
        let block_b = build_block(&state, 0, Hash::zero(), proposer0, pubkey_of(&keys, proposer0), NOW + 1);
        let hash_b = block_b.hash();
        assert_ne!(hash_a, hash_b);
        // No proposal, no fallback: wait.
        assert_eq!(engine.take_prevote(), None);
        // Fallback set: prevote it even with no proposal.
        engine.set_prevote_fallback(&proposal(block_a.clone(), 0));
        let prevote = engine.take_prevote().expect("fallback prevotes");
        assert_eq!(prevote.block_hash, Some(hash_a));
        // Next round: a live proposal beats the fallback.
        engine.advance_round();
        assert_eq!(
            engine.on_proposal(proposal(block_b, 1), &state),
            ProposalOutcome::Accepted
        );
        let prevote = engine.take_prevote().expect("proposal prevotes");
        assert_eq!(
            prevote.block_hash,
            Some(hash_b),
            "a proposal held this round beats the retained fallback"
        );
        // Fallback survives round advances until cleared.
        engine.advance_round();
        assert_eq!(engine.take_prevote().unwrap().block_hash, Some(hash_a));
        engine.clear_prevote_fallback();
        engine.advance_round();
        assert_eq!(
            engine.take_prevote(),
            None,
            "cleared fallback means wait again"
        );
    }

    #[test]
    fn future_timestamp_proposal_is_rejected_at_admission() {
        // Layer 2 policy (ADR-010) as hardened by C9: a live
        // proposal stamped far ahead of the local clock is
        // refused at admission (it passes the MTP rule, but
        // admitting it as a trusted candidate let a tie-break
        // freeze stall the height on a block no honest node
        // would prevote). The node casts no prevote for it; the
        // round times out to nil instead. Finalized far-future
        // blocks still adopt (see `adopt_finalized`).
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW + 3600);
        assert!(matches!(
            engine.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Rejected(ProposalError::TooFarInFuture { .. })
        ));
        assert!(!engine.has_proposal());
        assert!(
            engine.take_prevote().is_none(),
            "no prevote is cast for a refused far-future proposal"
        );
        let timeout = engine.prevote_timeout().expect("timeout still votes");
        assert_eq!(timeout.block_hash, None);
    }

    #[test]
    fn finality_proof_verifies_and_rejects_short_quorums() {
        let (_state, set, keys) = four_validator_state();
        let block = Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 0,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[]),
                state_root: Hash([0x55; 32]),
                timestamp: NOW,
                proposer: addr_of(0x11),
                proposer_pubkey: [0u8; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        let hash = block.hash();
        // Three of four precommits (300/400) reach quorum (267).
        let mut proof = Vec::new();
        for k in &keys[..3] {
            proof.push(signed_vote(
                DEV_CHAIN_ID,
                k,
                0,
                0,
                VoteType::Precommit,
                Some(hash),
            ));
        }
        assert!(verify_finality_proof(DEV_CHAIN_ID, &set, &block, &proof).is_ok());
        // Two precommits (200) do not.
        assert!(matches!(
            verify_finality_proof(DEV_CHAIN_ID, &set, &block, &proof[..2]),
            Err(FinalityProofError::NoQuorum { .. })
        ));
        // A duplicated precommit from the same voter adds no power.
        let mut dup = proof.clone();
        dup.push(proof[0].clone());
        assert!(matches!(
            verify_finality_proof(DEV_CHAIN_ID, &set, &block, &dup[..2].to_vec()),
            Err(FinalityProofError::NoQuorum { .. })
        ));
        // A precommit for a different block is rejected.
        let mut wrong = proof.clone();
        wrong[0] = signed_vote(
            DEV_CHAIN_ID,
            &keys[0],
            0,
            0,
            VoteType::Precommit,
            Some(Hash([0xEE; 32])),
        );
        assert!(matches!(
            verify_finality_proof(DEV_CHAIN_ID, &set, &block, &wrong),
            Err(FinalityProofError::WrongVote)
        ));
    }

    #[test]
    fn unbonded_validator_votes_are_rejected() {
        // A validator that fully unbonded is out of the set: its
        // votes are UnknownVoter, and it is never the proposer.
        let (mut state, _set, keys) = four_validator_state();
        let victim = Address::from_pubkey(&keys[3].verifying_key().to_bytes());
        state.unbond(&victim, Amount(100)).unwrap();
        let set = ValidatorSet::from_state(&state);
        assert_eq!(set.validators.len(), 3);
        assert!(!set.contains(&victim));
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let sv = signed_vote(
            DEV_CHAIN_ID,
            &keys[3],
            0,
            0,
            VoteType::Prevote,
            Some(Hash([0xAB; 32])),
        );
        assert!(matches!(
            engine.on_vote(sv),
            VoteOutcome::Rejected(VoteRejectReason::UnknownVoter)
        ));
        // Partial unbond: the remaining bonded stake still counts.
        let (mut state, _set, keys) = four_validator_state();
        let partial = Address::from_pubkey(&keys[2].verifying_key().to_bytes());
        state.unbond(&partial, Amount(40)).unwrap();
        let set = ValidatorSet::from_state(&state);
        assert_eq!(set.power_of(&partial), 60);
        assert_eq!(set.total_power(), 360);
    }

    #[test]
    fn own_precommit_completing_quorum_finalizes() {
        // Phase 3 correction: with 3 equal validators the quorum
        // is 201 of 300, so the last node to precommit is decisive
        // — its own vote completes the quorum. The Phase 2 engine
        // only finalized on *incoming* votes, so that node would
        // never finalize until something else arrived. This test
        // drives the exact case: node C receives two precommits
        // (200 < 201, no finalize), then takes its own precommit
        // and must finalize.
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let mut keys = Vec::new();
        for seed in [0x11u8, 0x22, 0x33] {
            let k = key(seed);
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            genesis.initial_balances.insert(addr, Amount(10_000));
            keys.push(k);
        }
        let mut state = genesis.into_state();
        for k in &keys {
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            state.bond(&addr, &pk, Amount(100)).unwrap();
        }
        let set = ValidatorSet::from_state(&state);
        assert_eq!(set.total_power(), 300);
        assert_eq!(crate::quorum_threshold(300), 201);

        let me = addr_of(0x33);
        let mut engine = engine_for(set.clone(), me);
        let proposer = engine.proposer_for(0).unwrap();
        let block = build_block(&state, 0, Hash::zero(), proposer, pubkey_of(&keys, proposer), NOW);
        let hash = block.hash();
        let prop = Proposal {
            height: 0,
            round: 0,
            proposer,
            block,
            evidence: vec![],
        };
        assert_eq!(engine.on_proposal(prop, &state), ProposalOutcome::Accepted);
        // Prevote: own + two incoming = polka.
        let own_prevote = engine.take_prevote().unwrap();
        assert_eq!(own_prevote.block_hash, Some(hash));
        for k in &keys[..2] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        // Two incoming precommits: 200 < 201, nothing finalizes yet.
        for k in &keys[..2] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, Some(hash));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.finalized().is_none());
        // The node's own precommit completes the quorum (300 >= 201).
        let own_precommit = engine.take_precommit().unwrap();
        assert_eq!(own_precommit.block_hash, Some(hash));
        let fin = engine.finalized().expect("own precommit must finalize");
        assert_eq!(fin.block.hash(), hash);
        // REGRESSION (Phase 3 local testnet, 27/11): the proof
        // snapshot was built while the tally still held the
        // unsigned placeholder for the node's own vote, so it
        // does NOT verify yet — the zero key derives to
        // a12a00c4…, a signer mismatch on every peer, and a
        // lagging node can never adopt the block by sync.
        assert!(verify_finality_proof(DEV_CHAIN_ID, &set, &fin.block, &fin.precommits).is_err());
        // The node signs its vote right after casting it
        // (emit_vote) and records the signed vote: the proof is
        // repaired in place and verifies.
        let signed = SignedVote::sign(DEV_CHAIN_ID, own_precommit, &keys[2]);
        engine.record_own_signed_vote(signed);
        let fin = engine.finalized().expect("still finalized after repair");
        assert_eq!(fin.block.hash(), hash);
        assert!(verify_finality_proof(DEV_CHAIN_ID, &set, &fin.block, &fin.precommits).is_ok());
    }

    // ---- ADR-109: quorum proof recorded at first observation ----
    //
    // Live Part G height 917: both nodes serve the block with an
    // EMPTY finality proof, and every late joiner rejects it
    // (`precommit power 0 does not reach quorum 3791`). The block
    // finalized via `pending_finality` — quorum observed at round
    // R, proposal arriving only at round R+1 — and
    // `finalize_by_hash` built the proof from the CURRENT round's
    // precommits, which hold no votes for the hash. These tests
    // drive exactly that path: quorum at round 0, proposal at
    // round 1.

    /// Shared setup for the ADR-109 tests: a PoW-mined block whose
    /// precommit quorum is observed at round 0 while the proposal
    /// is still missing, so the engine records pending finality.
    /// Returns the engine (round 0, pending) with the block and
    /// its hash, the state, and the validator set.
    fn pending_finality_setup() -> (Engine, Block, Hash, State, ValidatorSet, Vec<SigningKey>)
    {
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set.clone(), me);
        engine.set_expected_pow_target(test_target_4bit());
        let block = mined_outsider_block(&state, 0x55, NOW);
        let hash = block.hash();
        // Three incoming precommits (300 of 400 power, quorum 267)
        // at round 0, no proposal yet: quorum observed, but the
        // engine can only record pending finality.
        for k in &keys[1..] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, Some(hash));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.finalized().is_none());
        assert_eq!(engine.pending_finality, Some(hash));
        (engine, block, hash, state, set, keys)
    }

    #[test]
    fn pending_finalize_uses_recorded_quorum_proof() {
        let (mut engine, block, hash, state, set, _keys) = pending_finality_setup();
        // The proposal arrives one round late, as on live Part G.
        engine.advance_round();
        assert_eq!(
            engine.on_proposal(proposal(block, 1), &state),
            ProposalOutcome::Accepted
        );
        let fin = engine.finalized().expect("pending must finalize on proposal");
        assert_eq!(fin.block.hash(), hash);
        // REGRESSION (ADR-109): on the old code the proof was
        // built from the current round's precommits (round 1,
        // empty) — a late joiner rejects the block with
        // `precommit power 0`. The proof must be the quorum
        // recorded at round 0, and it must verify.
        assert!(!fin.precommits.is_empty(), "finality proof must not be empty");
        assert!(
            fin.precommits.iter().all(|sv| sv.vote.round == 0),
            "proof must come from the quorum round (0), not the finalize round (1)"
        );
        assert!(verify_finality_proof(DEV_CHAIN_ID, &set, &fin.block, &fin.precommits).is_ok());
    }

    #[test]
    fn pending_finalized_block_syncs_to_late_joiner() {
        let (mut engine, block, hash, state, set, _keys) = pending_finality_setup();
        engine.advance_round();
        assert_eq!(
            engine.on_proposal(proposal(block, 1), &state),
            ProposalOutcome::Accepted
        );
        let fin = engine.finalized().expect("pending must finalize on proposal");
        // A fresh node at the same height adopts the block exactly
        // as `sync_finalized` does: verify the proof, then adopt.
        // This is the late-joiner path that failed live at
        // height 917 with an empty proof.
        assert!(verify_finality_proof(DEV_CHAIN_ID, &set, &fin.block, &fin.precommits).is_ok());
        let mut late = engine_for(set.clone(), addr_of(0x44));
        assert!(late
            .adopt_finalized(&fin.block, &state, fin.precommits.clone(), &[])
            .is_ok());
        let adopted = late.finalized().expect("late joiner must adopt");
        assert_eq!(adopted.block.hash(), hash);
        assert_eq!(adopted.precommits.len(), fin.precommits.len());
    }

    #[test]
    fn pending_finalize_repairs_own_vote_in_recorded_proof() {
        // The node's own precommit completes the quorum (Phase 3
        // case) while the proposal is still missing: the recorded
        // quorum proof holds the UNSIGNED placeholder for the own
        // vote. `record_own_signed_vote` must repair the recorded
        // proof too, or the finalized block carries a zero-key
        // placeholder and no peer can verify it.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x33);
        let mut engine = engine_for(set.clone(), me);
        engine.set_expected_pow_target(test_target_4bit());
        let block = mined_outsider_block(&state, 0x55, NOW);
        let hash = block.hash();
        // Prevote polka at round 0 (3 incoming prevotes, 300/400).
        for k in [&keys[0], &keys[1], &keys[3]] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Prevote, Some(hash));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        // Two incoming precommits: 200 < 267, nothing finalizes.
        for k in &keys[..2] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, Some(hash));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        assert!(engine.finalized().is_none());
        // The node's own precommit completes the quorum (300 >= 267).
        let own_precommit = engine.take_precommit().expect("polka must yield a precommit");
        assert_eq!(own_precommit.block_hash, Some(hash));
        assert!(engine.finalized().is_none(), "no proposal yet: pending only");
        assert_eq!(engine.pending_finality, Some(hash));
        // Sign the own vote: the tally AND the recorded quorum
        // proof must both be repaired in place.
        let signed = SignedVote::sign(DEV_CHAIN_ID, own_precommit, &keys[2]);
        engine.record_own_signed_vote(signed);
        // Proposal arrives one round late.
        engine.advance_round();
        assert_eq!(
            engine.on_proposal(proposal(block, 1), &state),
            ProposalOutcome::Accepted
        );
        let fin = engine.finalized().expect("pending must finalize on proposal");
        assert_eq!(fin.block.hash(), hash);
        assert!(!fin.precommits.is_empty(), "finality proof must not be empty");
        assert!(verify_finality_proof(DEV_CHAIN_ID, &set, &fin.block, &fin.precommits).is_ok());
    }

    // ---- Phase 13 (contract §5): PoW proposal rule ----

    /// A mined block by an outsider miner (key seed 0x55, never
    /// bonded, not in the validator set), built with the 4-bit
    /// test target and mined with the height's light miner.
    fn mined_outsider_block(state: &State, miner_seed: u8, ts: u64) -> Block {
        let miner_key = key(miner_seed);
        let miner = Address::from_pubkey(&miner_key.verifying_key().to_bytes());
        let mut block = build_block(
            state,
            0,
            Hash::zero(),
            miner,
            miner_key.verifying_key().to_bytes(),
            ts,
        );
        block.header.target = test_target_4bit();
        mine_block(block, 0)
    }

    #[test]
    fn pow_proposal_from_non_designated_miner_accepted() {
        // PoW mode (bonded 400 << S, height 0 << H): a proposal
        // from ANY proposer with a valid PoW solution is
        // accepted — here an outsider miner who is not the
        // designated proposer for the round and not even in the
        // validator set.
        let (state, set, _keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let designated = engine.proposer_for(0).unwrap();
        let miner = addr_of(0x55);
        assert_ne!(miner, designated, "the miner must not be the designated proposer");
        assert!(
            !engine.validators().contains(&miner),
            "the miner must not be in the validator set"
        );
        engine.set_expected_pow_target(test_target_4bit());
        let block = mined_outsider_block(&state, 0x55, NOW);
        assert_eq!(
            engine.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
    }

    #[test]
    fn check_proposal_valid_accepts_valid_competitor_after_first_seen() {
        // ADR-107: `on_proposal` rejects a competing proposal as
        // `DuplicateProposal` BEFORE validating it, so the loser
        // of a split round never learns whether the block that
        // beat it is real. `check_proposal_valid` answers exactly
        // that question without touching round or proposal state:
        // a valid competitor validates even after the engine
        // already holds a different block for the round, a
        // tampered one does not, and the call leaves the engine
        // exactly where it was (same round, same held proposal).
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let a = addr_of(0x22);
        let b = addr_of(0x33);
        let block_a = build_block(&state, 0, Hash::zero(), a, pubkey_of(&keys, a), NOW);
        let block_b = build_block(&state, 0, Hash::zero(), b, pubkey_of(&keys, b), NOW);
        assert_ne!(block_a.hash(), block_b.hash(), "competitors must differ");
        assert_eq!(
            engine.on_proposal(proposal(block_a.clone(), 0), &state),
            ProposalOutcome::Accepted
        );
        // The competitor loses first-seen (rejected, unvalidated)
        // — the premise this method exists for.
        assert!(matches!(
            engine.on_proposal(proposal(block_b.clone(), 0), &state),
            ProposalOutcome::Rejected(ProposalError::DuplicateProposal { .. })
        ));
        // ...but it IS valid, and the check says so.
        assert!(
            engine
                .check_proposal_valid(&proposal(block_b.clone(), 0), &state)
                .is_ok(),
            "valid competitor must validate after first-seen"
        );
        // A tampered competitor does not validate.
        let mut bad = block_b.clone();
        bad.header.prev_hash = Hash([0xFF; 32]);
        assert!(matches!(
            engine.check_proposal_valid(&proposal(bad, 0), &state),
            Err(ProposalError::WrongPrevHash { .. })
        ));
        // Wrong height is rejected, not validated.
        let wrong_height = Proposal {
            height: 1,
            round: 0,
            proposer: b,
            block: block_b.clone(),
            evidence: vec![],
        };
        assert!(matches!(
            engine.check_proposal_valid(&wrong_height, &state),
            Err(ProposalError::WrongHeight { .. })
        ));
        // State untouched by the checks: same round, still
        // holding A (re-proposing A is idempotent-accepted).
        assert_eq!(engine.round(), 0);
        assert!(engine.has_proposal());
        assert_eq!(
            engine.on_proposal(proposal(block_a, 0), &state),
            ProposalOutcome::Accepted
        );
    }

    #[test]
    fn pow_proposal_rejected_with_bad_nonce_wrong_target_wrong_seed() {
        use sicash_pow::{PowMiner, PowVerifier};
        let (state, set, _keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        engine.set_expected_pow_target(test_target_4bit());
        let block = mined_outsider_block(&state, 0x55, NOW);
        let verifier = PowVerifier::for_height(0).unwrap();
        // (a) Bad nonce: the mined nonce verifies, so find a
        // neighbouring nonce that does NOT (deterministic — a
        // random nonce fails a 4-bit target with p = 15/16).
        let mut bad_nonce = block.header.nonce.wrapping_add(1);
        while verifier
            .verify(&block.header.encode_without_nonce(), bad_nonce, &test_target_4bit())
            .unwrap()
        {
            bad_nonce = bad_nonce.wrapping_add(1);
        }
        let mut bad = block.clone();
        bad.header.nonce = bad_nonce;
        assert!(matches!(
            engine.on_proposal(proposal(bad, 0), &state),
            ProposalOutcome::Rejected(ProposalError::BadPow(_))
        ));
        // (b) Wrong target: a tighter target than the expected
        // DAA target fails the equality check before RandomX.
        let mut wrong_target = block.clone();
        wrong_target.header.target = [0x00; 32];
        // (The all-zero target also fails RandomX, but the
        // engine must reject on the target mismatch itself.)
        assert!(matches!(
            engine.on_proposal(proposal(wrong_target, 0), &state),
            ProposalOutcome::Rejected(ProposalError::BadPow(_))
        ));
        // (c) Wrong seed/height: a solution mined under the next
        // seed epoch's seed (height 2048) does not verify under
        // this height's seed. If it (improbably, p = 1/16) does,
        // mine again from a later start nonce until it fails.
        let miner_key = key(0x55);
        let miner = Address::from_pubkey(&miner_key.verifying_key().to_bytes());
        let mut template = build_block(
            &state,
            0,
            Hash::zero(),
            miner,
            miner_key.verifying_key().to_bytes(),
            NOW,
        );
        template.header.target = test_target_4bit();
        let other_miner = PowMiner::for_height_light(2048).unwrap();
        let mut start = 0u64;
        let wrong_seed = loop {
            let candidate = mine_block_with(template.clone(), &other_miner, start);
            if !verifier
                .verify(
                    &candidate.header.encode_without_nonce(),
                    candidate.header.nonce,
                    &test_target_4bit(),
                )
                .unwrap()
            {
                break candidate;
            }
            start += 100_000;
        };
        assert!(matches!(
            engine.on_proposal(proposal(wrong_seed, 0), &state),
            ProposalOutcome::Rejected(ProposalError::BadPow(_))
        ));
        // The control (the correctly mined block) is still
        // accepted by the same engine.
        assert_eq!(
            engine.on_proposal(proposal(block, 0), &state),
            ProposalOutcome::Accepted
        );
    }

    #[test]
    fn pos_mode_still_enforces_designated_proposer_and_rejects_pow_block() {
        // PoS mode: the state already transitioned at height 0.
        let (mut state, set, keys) = four_validator_state();
        state.transition_height = Some(0);
        assert_eq!(
            Engine::mode_for_height(&state, 0),
            TransitionState::Pos,
            "a state with transition_height set is PoS"
        );
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let designated = engine.proposer_for(0).unwrap();
        let other = keys
            .iter()
            .map(|k| Address::from_pubkey(&k.verifying_key().to_bytes()))
            .find(|a| *a != designated)
            .unwrap();
        // (a) A PoS-style block (nonce 0, max target) from a
        // non-designated proposer is still rejected.
        let block = build_block(
            &state,
            0,
            Hash::zero(),
            designated,
            pubkey_of(&keys, designated),
            NOW,
        );
        let wrong = Proposal {
            height: 0,
            round: 0,
            proposer: other,
            block,
            evidence: vec![],
        };
        assert!(matches!(
            engine.on_proposal(wrong, &state),
            ProposalOutcome::Rejected(ProposalError::WrongProposer { .. })
        ));
        // (b) A block with a non-zero nonce at a PoS height is a
        // mode mismatch (the designated proposer passes the
        // proposer check, so the mode check is what rejects it).
        let mut pow_block = build_block(
            &state,
            0,
            Hash::zero(),
            designated,
            pubkey_of(&keys, designated),
            NOW,
        );
        pow_block.header.nonce = 1;
        let prop = Proposal {
            height: 0,
            round: 0,
            proposer: designated,
            block: pow_block,
            evidence: vec![],
        };
        assert!(matches!(
            engine.on_proposal(prop, &state),
            ProposalOutcome::Rejected(ProposalError::ModeMismatch(_))
        ));
        // (c) A non-max target at a PoS height is a mode
        // mismatch too, even with a zero nonce.
        let mut target_block = build_block(
            &state,
            0,
            Hash::zero(),
            designated,
            pubkey_of(&keys, designated),
            NOW,
        );
        target_block.header.target = test_target_4bit();
        let prop = Proposal {
            height: 0,
            round: 0,
            proposer: designated,
            block: target_block,
            evidence: vec![],
        };
        assert!(matches!(
            engine.on_proposal(prop, &state),
            ProposalOutcome::Rejected(ProposalError::ModeMismatch(_))
        ));
    }

    #[test]
    fn competing_pow_proposals_first_valid_wins_and_finalizes() {
        // Two different valid PoW blocks for the same height and
        // round (different miners, different timestamps): the
        // first valid proposal wins, the second is a duplicate —
        // and the winner still finalizes with a 2/3 precommit
        // quorum from the bonded validators.
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        engine.set_expected_pow_target(test_target_4bit());
        let block_a = mined_outsider_block(&state, 0x55, NOW);
        let hash_a = block_a.hash();
        let block_b = mined_outsider_block(&state, 0x66, NOW + 1);
        assert_ne!(block_b.hash(), hash_a, "the two blocks must differ");
        assert_eq!(
            engine.on_proposal(proposal(block_a, 0), &state),
            ProposalOutcome::Accepted
        );
        assert!(matches!(
            engine.on_proposal(proposal(block_b, 0), &state),
            ProposalOutcome::Rejected(ProposalError::DuplicateProposal { existing })
                if existing == hash_a
        ));
        // A precommit quorum (3 of 4 validators) finalizes the
        // winner — the loser never finalizes.
        for k in &keys[0..3] {
            let sv = signed_vote(DEV_CHAIN_ID, k, 0, 0, VoteType::Precommit, Some(hash_a));
            assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
        }
        let fin = engine.finalized().expect("the winner must finalize");
        assert_eq!(fin.block.hash(), hash_a);
    }

    #[test]
    fn mode_split_pow_proposal_accepted_by_pow_engine_rejected_by_pos_engine() {
        // Two engines at the same height, one in PoW mode and one
        // in PoS mode: the same mined PoW proposal is accepted by
        // the first and rejected by the second. A mode split IS a
        // consensus split — this test pins that the two modes
        // disagree on the same block, by design. The proposal
        // names the designated proposer (so the PoS engine passes
        // its proposer check and fails on the mode mismatch
        // itself); the block itself was built by the miner.
        let (state, set, keys) = four_validator_state();
        let mut pos_state = state.clone();
        pos_state.transition_height = Some(0);
        let me = addr_of(0x11);
        let mut pow_engine = engine_for(set.clone(), me);
        let mut pos_engine = engine_for(set, me);
        let designated = pow_engine.proposer_for(0).unwrap();
        assert_eq!(designated, pos_engine.proposer_for(0).unwrap());
        pow_engine.set_expected_pow_target(test_target_4bit());
        let block = mined_outsider_block(&state, 0x55, NOW);
        let prop = Proposal {
            height: 0,
            round: 0,
            proposer: designated,
            block,
            evidence: vec![],
        };
        assert_eq!(
            pow_engine.on_proposal(prop.clone(), &state),
            ProposalOutcome::Accepted
        );
        assert!(matches!(
            pos_engine.on_proposal(prop, &pos_state),
            ProposalOutcome::Rejected(ProposalError::ModeMismatch(_))
        ));
        let _ = keys;
    }

    #[test]
    fn pow_proposal_at_higher_round_skips_proposer_check() {
        // Round-jump path: a mined proposal at round 2 from a
        // non-designated miner moves the engine to round 2.
        let (state, set, _keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        let designated_round_2 = engine.proposer_for(2).unwrap();
        let miner = addr_of(0x55);
        assert_ne!(miner, designated_round_2);
        engine.set_expected_pow_target(test_target_4bit());
        let block = mined_outsider_block(&state, 0x55, NOW);
        assert_eq!(
            engine.on_proposal(proposal(block, 2), &state),
            ProposalOutcome::Accepted
        );
        assert_eq!(engine.round(), 2);
    }

    #[test]
    fn adopt_finalized_does_not_reverify_pow() {
        // A finalized block whose PoW solution is INVALID (a
        // nonce that does not meet its target) is still adopted
        // by sync: the 2/3 finality proof is the trust anchor
        // for the RandomX work (contract §5). The engine is
        // deliberately given NO expected target here, so adoption
        // cannot be passing through the proposal PoW check.
        use sicash_pow::PowVerifier;
        let (state, set, keys) = four_validator_state();
        let me = addr_of(0x11);
        let mut engine = engine_for(set, me);
        assert_eq!(engine.expected_pow_target(), None);
        let miner_key = key(0x55);
        let miner = Address::from_pubkey(&miner_key.verifying_key().to_bytes());
        let mut block = build_block(
            &state,
            0,
            Hash::zero(),
            miner,
            miner_key.verifying_key().to_bytes(),
            NOW,
        );
        block.header.target = test_target_4bit();
        // Find a nonce that FAILS verification (deterministic).
        let verifier = PowVerifier::for_height(0).unwrap();
        let mut nonce = 0u64;
        while verifier
            .verify(&block.header.encode_without_nonce(), nonce, &test_target_4bit())
            .unwrap()
        {
            nonce += 1;
        }
        block.header.nonce = nonce;
        let hash = block.hash();
        let mut precommits = Vec::new();
        for k in &keys[0..3] {
            precommits.push(signed_vote(
                DEV_CHAIN_ID,
                k,
                0,
                0,
                VoteType::Precommit,
                Some(hash),
            ));
        }
        assert!(engine
            .adopt_finalized(&block, &state, precommits, &[])
            .is_ok());
        let fin = engine.finalized().expect("adopted block must be finalized");
        assert_eq!(fin.block.hash(), hash);
    }
}
