//! Deterministic, in-process multi-node simulation harness.
//!
//! No real networking (that is Phase 3): nodes are driven in one
//! process through a virtual message queue with a seeded RNG, a
//! virtual clock, and explicit fault injection (delays, duplicates,
//! drops, partitions, crashes, Byzantine behavior). Everything is
//! deterministic given the seed: same seed, same outcome.
//!
//! The harness exists to demonstrate the engine's safety and
//! liveness properties under the scenarios in the tests below
//! (master plan §4 Phase 2, test matrix T09–T12). It is not a
//! network implementation and must not be mistaken for one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use ed25519_dalek::SigningKey;
use sicash_core::{
    Address, Amount, Block, BlockContext, BlockHeader, Genesis, Hash, State, DEV_CHAIN_ID,
};

use crate::engine::{verify_finality_proof, Engine, FinalityProofError};
use crate::validator_set::ValidatorSet;
use crate::vote::SignedVote;
use crate::{votes_conflict, DoubleSignEvidence, Proposal, Vote, VoteType};

/// Virtual clock start (Unix seconds). Matches the timestamps used
/// in the core tests.
pub const SIM_START_TIME: u64 = 1_800_000_000;

/// Funding each validator's account receives in the harness genesis
/// (valueless test funds; the harness never touches real value).
pub const SIM_FUNDING: u128 = 1_000_000;

/// A seeded deterministic RNG (SplitMix64). No OS entropy, no
/// `rand` dependency: the simulation must be reproducible.
#[derive(Clone, Debug)]
pub struct SeededRng {
    state: u64,
}

impl SeededRng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed | 1, // Zero state still works, but |1 avoids a degenerate stream.
        }
    }

    /// Next pseudo-random u64.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value in `[0, n)` (0 when n is 0).
    pub fn next_below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }

    /// True with probability `permille / 1000`.
    pub fn next_permille(&mut self, permille: u32) -> bool {
        permille > 0 && self.next_below(1000) < u64::from(permille)
    }
}

/// A message between simulated nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimMessage {
    Proposal(Proposal),
    Vote(SignedVote),
}

/// Byzantine (malicious) behavior for one simulated node. The node's
/// engine still runs the honest rules — the misbehavior is in what
/// the node *sends*, which is what a real malicious operator
/// controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ByzantineBehavior {
    /// Double-vote: for every prevote and precommit, also send a
    /// conflicting vote for `fake_hash` in the same round. The two
    /// signed votes are slashable evidence.
    DoubleVote {
        /// A block hash that was never proposed.
        fake_hash: Hash,
    },
    /// Double-vote only precommits, never prevotes (Q-15 /
    /// ADR-053): the equivocation evidence exists only in the
    /// precommit phase, so every node reaches a prevote quorum
    /// honestly and the race is purely about whether the
    /// precommit evidence arrives before the node acts on the
    /// precommit quorum. A real equivocator may choose this
    /// shape deliberately — it maximizes the chance the prevote
    /// quorum forms before anyone can exclude it.
    DoublePrecommit {
        /// A block hash that was never proposed.
        fake_hash: Hash,
    },
    /// Propose blocks whose state root is wrong, so honest nodes
    /// reject them (invalid block).
    InvalidBlock,
    /// Propose blocks stamped far in the future, so honest nodes
    /// refuse to prevote them (Layer 2 policy, ADR-010).
    FutureTimestamp,
}

/// Adversarial message scheduling for one double-sign's evidence
/// (Q-15 / ADR-053): the conflicting (second) vote of a
/// double-sign is delayed on its way to the victim, while the
/// first vote travels normally. This models an adversary that
/// controls delivery order — the victim sees the quorum's votes
/// before the evidence that would exclude the equivocator from
/// it. The delay applies on top of the priority lane: no gossip
/// priority can help against an adversary that controls delivery,
/// which is exactly the limit the Q-15 test demonstrates.
#[derive(Clone, Debug)]
pub struct AdversarialEvidenceDelay {
    /// The victim node: the conflicting vote is delayed on its
    /// way to this node only.
    pub victim: usize,
    /// The double-voting sender whose conflicting vote is
    /// delayed (a node index, as in
    /// [`SimNetwork::set_byzantine`]).
    pub equivocator: usize,
    /// Extra steps of delay, on top of the normal (or priority)
    /// delay.
    pub extra_delay_steps: u64,
}

/// Network faults, applied deterministically from the seed.
#[derive(Clone, Debug)]
pub struct Faults {
    /// Minimum message delay in steps (0 = deliver next step).
    pub delay_min: u64,
    /// Maximum message delay in steps (inclusive).
    pub delay_max: u64,
    /// Deliver every message twice.
    pub duplicate: bool,
    /// Random drop probability, per mille (0 = no random drops).
    pub drop_permille: u32,
    /// Deliver double-sign evidence (a vote conflicting with a
    /// previously seen vote from the same voter) on the priority
    /// lane: minimal delay, never duplicated (ADR-053, Q-15).
    /// Evidence is small, self-verifying, and rare; getting it to
    /// every node before a quorum forms is what lets the ADR-013
    /// exclusion bite. Default on: it models the gossip policy a
    /// production node would run.
    pub evidence_priority: bool,
    /// Adversarial evidence delay (ADR-053, Q-15): when set, the
    /// conflicting vote of a double-sign is delayed by
    /// `extra_delay_steps` on its way to `victim`.
    pub adversarial_evidence_delay: Option<AdversarialEvidenceDelay>,
}

impl Default for Faults {
    fn default() -> Self {
        Self {
            delay_min: 0,
            delay_max: 0,
            duplicate: false,
            drop_permille: 0,
            evidence_priority: true,
            adversarial_evidence_delay: None,
        }
    }
}

/// Sync errors (adopting a finalized block from a peer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncError {
    /// The node already finalized this height.
    AlreadyFinalized,
    /// The block is not for the height the node is working on.
    WrongHeight { expected: u64, got: u64 },
    /// The finality proof does not verify.
    BadProof(FinalityProofError),
    /// The finalized block fails validation (chain, parent,
    /// timestamp, or state application).
    ProposalRejected(crate::engine::ProposalError),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::AlreadyFinalized => write!(f, "height already finalized"),
            SyncError::WrongHeight { expected, got } => {
                write!(f, "block height {got}, node is at {expected}")
            }
            SyncError::BadProof(e) => write!(f, "finality proof: {e}"),
            SyncError::ProposalRejected(e) => write!(f, "finalized block rejected: {e}"),
        }
    }
}

impl std::error::Error for SyncError {}

/// One simulated node: a signing key, a ledger state, an engine,
/// and an inbox. Test keys are fixed public seeds — valueless.
pub struct SimNode {
    pub index: usize,
    pub address: Address,
    pub signing_key: SigningKey,
    pub chain_id: u64,
    pub state: State,
    pub engine: Engine,
    pub inbox: VecDeque<SimMessage>,
    pub crashed: bool,
    /// Virtual clock skew in seconds (for the slow-clock test).
    pub clock_offset: i64,
    pub byzantine: Option<ByzantineBehavior>,
    /// Finalized blocks in height order, with their finality proofs.
    pub finalized: Vec<crate::engine::FinalizedBlock>,
    prev_hash: Hash,
    prev_height: Option<u64>,
    /// Evidence keys already applied as slashes. A slash is
    /// applied at most once per key, even if the same evidence is
    /// carried by several blocks (ADR-015).
    applied_evidence: BTreeSet<(Address, u64, u32, VoteType)>,
    proposed_round: Option<u32>,
    round_since_step: u64,
    last_round: u32,
    last_height: u64,
}

impl SimNode {
    fn new(index: usize, signing_key: SigningKey, state: State, chain_id: u64, now: u64) -> Self {
        let address = Address::from_pubkey(&signing_key.verifying_key().to_bytes());
        let set = ValidatorSet::from_state(&state);
        let mut engine = Engine::new(chain_id, address, 0, set, Hash::zero(), None, now);
        // Phase 13: sim blocks are BFT-style (nonce 0, max
        // target) and the sim is not a miner — the expected DAA
        // target is the max target at every height (the sim runs
        // at D = 1: on-target timing, so the max target is the
        // correct DAA target). Re-set after every advance in
        // `apply_block_and_advance` (`advance_height` clears it).
        engine.set_expected_pow_target([0xFF; 32]);
        Self {
            index,
            address,
            signing_key,
            chain_id,
            state,
            engine,
            inbox: VecDeque::new(),
            crashed: false,
            clock_offset: 0,
            byzantine: None,
            finalized: Vec::new(),
            prev_hash: Hash::zero(),
            prev_height: None,
            applied_evidence: BTreeSet::new(),
            proposed_round: None,
            round_since_step: 0,
            last_round: 0,
            last_height: 0,
        }
    }

    /// Number of heights this node has finalized.
    pub fn finalized_count(&self) -> usize {
        self.finalized.len()
    }

    /// The node's local clock (network time plus its skew).
    fn node_now(&self, network_now: u64) -> u64 {
        network_now.saturating_add_signed(self.clock_offset)
    }

    /// One step: set the clock, process the inbox, act
    /// (propose/vote). Returns outgoing messages for the network
    /// to broadcast. When `prescan` is set, the inbox batch is
    /// scanned for double-signs before any vote in it is applied
    /// (ADR-053, Q-15).
    fn step(&mut self, network_now: u64, step_no: u64, prescan: bool) -> Vec<SimMessage> {
        let now = self.node_now(network_now);
        self.engine.set_now(now);
        // Process the inbox.
        let inbox: Vec<SimMessage> = self.inbox.drain(..).collect();
        if prescan {
            self.prescan_evidence(&inbox);
        }
        for msg in inbox {
            self.process_message(msg, now);
        }
        // Act (unless the height is already finalized — in which
        // case the engine already advanced and `act` works on the
        // next height).
        let out = self.act(now);
        // Track round/height changes for the round timeout.
        if self.engine.round() != self.last_round || self.engine.height() != self.last_height {
            self.last_round = self.engine.round();
            self.last_height = self.engine.height();
            self.round_since_step = step_no;
        }
        out
    }

    /// Scan this step's inbox batch for double-signs BEFORE any
    /// vote in it is applied (ADR-053, Q-15). Two signed
    /// conflicting votes from one voter are self-evident proof of
    /// equivocation — no trust in the reporter is needed — so the
    /// voter is marked equivocated up front (see
    /// [`Engine::record_evidence`]). Otherwise the first vote of
    /// the pair could complete a quorum that counts the
    /// equivocator, and the node would act on finality before
    /// seeing the evidence in the same batch. This closes the
    /// same-batch ordering race; it cannot close the cross-step
    /// race (evidence delayed by whole steps still arrives too
    /// late — that residual limit is what the Q-15 adversarial
    /// test demonstrates, and no local rule can close it under
    /// full asynchrony).
    fn prescan_evidence(&mut self, inbox: &[SimMessage]) {
        let mut seen: BTreeMap<(Address, u64, u32, VoteType), SignedVote> = BTreeMap::new();
        for msg in inbox {
            let SimMessage::Vote(sv) = msg else { continue };
            let v = &sv.vote;
            if v.height != self.engine.height() {
                continue;
            }
            let key = (v.voter, v.height, v.round, v.vote_type);
            // Conflict with a vote the engine already holds?
            if let Some(held) = self
                .engine
                .held_vote(&v.voter, v.height, v.round, v.vote_type)
            {
                if votes_conflict(&held.vote, v) {
                    let ev = DoubleSignEvidence {
                        first: held.clone(),
                        second: sv.clone(),
                    };
                    self.engine.record_evidence(&ev);
                    continue;
                }
            }
            // Conflict with an earlier vote in this batch?
            if let Some(first) = seen.get(&key) {
                if votes_conflict(&first.vote, v) {
                    let ev = DoubleSignEvidence {
                        first: first.clone(),
                        second: sv.clone(),
                    };
                    self.engine.record_evidence(&ev);
                    continue;
                }
            }
            seen.entry(key).or_insert_with(|| sv.clone());
        }
    }

    /// Handle one incoming message.
    fn process_message(&mut self, msg: SimMessage, _now: u64) {
        match msg {
            SimMessage::Proposal(prop) => {
                let _ = self.engine.on_proposal(prop, &self.state);
                self.maybe_apply_finalized();
            }
            SimMessage::Vote(sv) => {
                // The engine records double-sign evidence itself
                // (its `evidence()` log); the node does nothing
                // extra here. Slashing happens only from the
                // evidence a finalized block carries (ADR-015) —
                // never from locally observed evidence, which
                // would diverge the validator sets.
                let _ = self.engine.on_vote(sv);
                self.maybe_apply_finalized();
            }
        }
    }

    /// If the engine finalized a block, apply it to the state and
    /// advance to the next height (keeping the finality proof with
    /// the finalized block, for peers that sync from this node).
    fn maybe_apply_finalized(&mut self) {
        if self.engine.finalized().is_some() {
            let fin = self.engine.take_finalized().expect("finalized checked");
            self.apply_block_and_advance(fin);
        }
    }

    /// Apply a finalized block to the state, apply the slashes for
    /// the evidence the block carries, record the block with its
    /// finality proof, and advance the engine to the next height
    /// with the validator set rebuilt from state.
    ///
    /// The slashes come from the finalized block's evidence
    /// (ADR-015), never from locally observed evidence: every node
    /// that applies this block applies the same slashes, so the
    /// validator sets stay identical. A slash for an evidence key
    /// is applied at most once (`applied_evidence`); if the same
    /// evidence is carried by several blocks, later copies are
    /// no-ops. If the voter has no bonded stake left, the slash
    /// hits locked unbonding stake instead (Phase 5, ADR-027);
    /// if the stake was already returned, there is nothing to
    /// slash and the evidence is spent. The slash takes effect at
    /// this height boundary, never mid-height, so in-flight
    /// blocks' state roots stay valid.
    fn apply_block_and_advance(&mut self, fin: crate::engine::FinalizedBlock) {
        let ctx = BlockContext {
            chain_id: self.chain_id,
            prev_height: self.prev_height,
            prev_hash: self.prev_hash,
        };
        let header = fin.block.header.clone();
        // Phase 12 (ADR-088): the epoch advance lives inside
        // `State::apply_block` (on its scratch, atomically with
        // the block) — NOT here. The proposer does the same
        // advance in `build_block`, so both sides compute the
        // same root. Mirrors the node's `apply_block_and_advance`
        // exactly (same rules, same order).
        self.state
            .apply_block(&fin.block, &ctx)
            .expect("a finalized block must apply to the local state");
        for ev in &fin.evidence {
            let key = ev.key();
            if self.applied_evidence.contains(&key) {
                continue;
            }
            self.applied_evidence.insert(key);
            crate::slash::slash_for_evidence(&mut self.state, &ev.first.vote.voter);
        }
        self.finalized.push(fin);
        self.prev_hash = header.hash();
        self.prev_height = Some(header.height);
        let set = ValidatorSet::from_state(&self.state);
        self.engine.advance_height(set, &header);
        // Phase 13: `advance_height` clears the expected PoW
        // target — re-set it (see `SimNode::new`: sim blocks
        // always carry the max target).
        self.engine.set_expected_pow_target([0xFF; 32]);
        self.proposed_round = None;
        // NOTE: `last_round` / `last_height` are deliberately NOT
        // updated here. The node's `step()` detects the height
        // change and resets `round_since_step` then; updating them
        // here would hide the change and let the round timeout go
        // stale (it once fired spuriously a few steps into the next
        // height).
    }

    /// Act for one step: propose if designated, prevote, precommit.
    /// Returns outgoing messages.
    fn act(&mut self, now: u64) -> Vec<SimMessage> {
        let mut out = Vec::new();
        if self.engine.finalized().is_some() {
            return out;
        }
        // Propose.
        if self.proposed_round != Some(self.engine.round())
            && self.engine.proposer_for(self.engine.round()) == Some(self.address)
        {
            self.proposed_round = Some(self.engine.round());
            let block = self.build_block(now);
            // Carry the double-sign evidence this node observed and
            // has not applied yet (ADR-015, ADR-027). Only evidence
            // the engine deems actionable — about this height or
            // earlier, and about a voter in the current set or
            // holding slashable unbonding stake — is carried;
            // anything else would make the proposal invalid for
            // every receiver.
            let evidence: Vec<DoubleSignEvidence> = self
                .engine
                .evidence()
                .iter()
                .filter(|ev| {
                    !self.applied_evidence.contains(&ev.key())
                        && self.engine.evidence_actionable(ev)
                })
                .cloned()
                .collect();
            let prop = Proposal {
                height: self.engine.height(),
                round: self.engine.round(),
                proposer: self.address,
                block,
                evidence,
            };
            // The proposer validates its own proposal like any
            // other node (a malicious proposer's invalid block is
            // rejected here too — it is still broadcast, because a
            // malicious proposer *wants* others to see it).
            let _ = self.engine.on_proposal(prop.clone(), &self.state);
            out.push(SimMessage::Proposal(prop));
        }
        // Prevote.
        if let Some(vote) = self.engine.take_prevote() {
            out.extend(self.emit_vote(vote));
        }
        // Precommit.
        if let Some(vote) = self.engine.take_precommit() {
            out.extend(self.emit_vote(vote));
        }
        out
    }

    /// Force the round to end (timeout): cast timeout votes, then
    /// advance the round. Returns outgoing messages.
    fn force_round_end(&mut self, _now: u64, step_no: u64) -> Vec<SimMessage> {
        let mut out = Vec::new();
        if let Some(vote) = self.engine.prevote_timeout() {
            out.extend(self.emit_vote(vote));
        }
        if let Some(vote) = self.engine.precommit_timeout() {
            out.extend(self.emit_vote(vote));
        }
        self.engine.advance_round();
        self.round_since_step = step_no;
        self.last_round = self.engine.round();
        out
    }

    /// Sign a vote (and, for a double-voting Byzantine node, the
    /// conflicting vote too) and wrap them as outgoing messages.
    /// The signed vote replaces the engine's unsigned placeholder
    /// in the tally, so finality proofs built from the tally hold
    /// real signatures.
    fn emit_vote(&mut self, vote: Vote) -> Vec<SimMessage> {
        let signed = SignedVote::sign(DEV_CHAIN_ID, vote.clone(), &self.signing_key);
        self.engine.record_own_signed_vote(signed.clone());
        let mut out = vec![SimMessage::Vote(signed)];
        // A double-voting Byzantine node also sends the
        // conflicting vote. `DoubleVote` doubles every vote;
        // `DoublePrecommit` doubles precommits only (Q-15 /
        // ADR-053).
        let double_hash = match &self.byzantine {
            Some(ByzantineBehavior::DoubleVote { fake_hash }) => Some(*fake_hash),
            Some(ByzantineBehavior::DoublePrecommit { fake_hash })
                if vote.vote_type == VoteType::Precommit =>
            {
                Some(*fake_hash)
            }
            _ => None,
        };
        if let Some(fake_hash) = double_hash {
            let fake = Vote {
                block_hash: Some(fake_hash),
                ..vote
            };
            out.push(SimMessage::Vote(SignedVote::sign(
                DEV_CHAIN_ID,
                fake,
                &self.signing_key,
            )));
        }
        out
    }

    /// Build the next block from the local state (empty
    /// transactions in Phase 2). Byzantine variants alter the
    /// block: `InvalidBlock` corrupts the state root,
    /// `FutureTimestamp` stamps far ahead of the local clock.
    fn build_block(&self, now: u64) -> Block {
        // Phase 12 (ADR-088) + Phase 13: the header's state root
        // must be the root of the state at the new block's epoch,
        // exactly as `State::apply_block` computes it on the
        // validator side — otherwise the proposer and the
        // validators diverge at the first epoch boundary. The
        // builder mirrors `apply_block` exactly: evaluate the
        // transition from the pre-block state, advance to the
        // block's epoch, then credit the PoW block reward (5 in
        // PoW mode, 0 in PoS mode). The sim has no transactions,
        // so the root is the epoch-advanced, reward-credited
        // state's root.
        let mut scratch = self.state.clone();
        scratch.evaluate_transition_for_height(self.engine.height());
        scratch
            .advance_to_height(self.engine.height())
            .expect("epoch advance of the sim state must succeed");
        let reward = scratch.block_reward_for_height(self.engine.height());
        scratch
            .credit_block_reward(
                &self.address,
                &self.signing_key.verifying_key().to_bytes(),
                Amount(reward as u128),
            )
            .expect("sim block reward credit must succeed");
        let mut header = BlockHeader {
            protocol_version: sicash_core::PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height: self.engine.height(),
            prev_hash: self.prev_hash,
            tx_root: Block::compute_tx_root(&[]),
            state_root: scratch.state_root(),
            timestamp: now,
            proposer: self.address,
            // Phase 13: the proposer's pubkey (from this node's
            // own signing key) — `apply_block` credits the PoW
            // reward from the header alone, so the header must
            // carry it.
            proposer_pubkey: self.signing_key.verifying_key().to_bytes(),
            // Sim blocks are BFT, not mined: nonce 0, target max.
            // In PoW mode they still pass the engine's PoW check:
            // the sim sets the expected target to max (see
            // `SimNode::new` / `apply_block_and_advance`), and a
            // nonce-0 header verifies against the max target.
            nonce: 0,
            target: [0xFF; 32],
        };
        match &self.byzantine {
            Some(ByzantineBehavior::InvalidBlock) => {
                header.state_root = Hash([0xEE; 32]);
            }
            Some(ByzantineBehavior::FutureTimestamp) => {
                header.timestamp = now.saturating_add(3600);
            }
            _ => {}
        }
        Block {
            header,
            transactions: vec![],
        }
    }

    /// Adopt a finalized block from a peer (partition healing, late
    /// join): verify the finality proof against the current
    /// validator set, validate the block through the engine, then
    /// apply it and advance. The finalized block's evidence is
    /// validated by `adopt_finalized` and applied like any other
    /// finalized block's (ADR-015), so the syncing node lands on
    /// the same validator set as its peers. Phase 13: PoW is NOT
    /// re-verified on this path — `adopt_finalized` trusts the
    /// finality proof for the RandomX work (see its comment).
    pub fn sync_finalized(&mut self, fin: crate::engine::FinalizedBlock) -> Result<(), SyncError> {
        if self.finalized_count() > fin.block.header.height as usize {
            return Err(SyncError::AlreadyFinalized);
        }
        if fin.block.header.height != self.engine.height() {
            return Err(SyncError::WrongHeight {
                expected: self.engine.height(),
                got: fin.block.header.height,
            });
        }
        verify_finality_proof(
            self.chain_id,
            self.engine.validators(),
            &fin.block,
            &fin.precommits,
        )
        .map_err(SyncError::BadProof)?;
        self.engine
            .adopt_finalized(
                &fin.block,
                &self.state,
                fin.precommits.clone(),
                &fin.evidence,
            )
            .map_err(SyncError::ProposalRejected)?;
        self.maybe_apply_finalized();
        Ok(())
    }
}

/// The outcome of running one height.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeightOutcome {
    /// Every online node finalized the height.
    Finalized { steps: u64, max_round: u32 },
    /// The step budget ran out first. `finalized_by` lists the
    /// nodes that did finalize (a liveness stall is reported, not
    /// hidden — the caller decides what it means).
    Stalled {
        steps: u64,
        max_round: u32,
        finalized_by: Vec<usize>,
    },
}

struct PendingDelivery {
    deliver_at: u64,
    to: usize,
    msg: SimMessage,
}

/// The simulation network: N nodes, a virtual clock, a seeded
/// message queue, and fault injection.
pub struct SimNetwork {
    pub nodes: Vec<SimNode>,
    pub chain_id: u64,
    pub now: u64,
    pub step: u64,
    pending: Vec<PendingDelivery>,
    rng: SeededRng,
    faults: Faults,
    partitions: BTreeSet<(usize, usize)>,
    round_timeout_steps: u64,
    max_round_seen: u32,
    /// First-seen block hash per (voter, height, round, vote
    /// type), for recognizing a vote that conflicts with one
    /// already broadcast (double-sign evidence, ADR-053). Only
    /// used to route evidence on the priority lane / apply the
    /// adversarial delay; it is harness state, not node state.
    seen_votes: BTreeMap<(Address, u64, u32, VoteType), Option<Hash>>,
    /// Whether nodes pre-scan each inbox batch for double-signs
    /// before applying any vote in it (ADR-053). Default on; the
    /// Q-15 tests turn it off to demonstrate the same-batch race
    /// it closes.
    pub evidence_prescan: bool,
}

impl SimNetwork {
    /// Build a network from (seed, stake) pairs. Each validator is
    /// funded and bonds its stake; all nodes start from the same
    /// state. `seed` seeds the network RNG (deterministic).
    pub fn new(stakes: &[(u8, u128)], seed: u64) -> Self {
        Self::with_faults(stakes, seed, Faults::default())
    }

    /// Build a network with explicit network faults.
    pub fn with_faults(stakes: &[(u8, u128)], seed: u64, faults: Faults) -> Self {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let mut keys = Vec::new();
        for (key_seed, _stake) in stakes {
            let k = SigningKey::from_bytes(&[*key_seed; 32]);
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            genesis.initial_balances.insert(addr, Amount(SIM_FUNDING));
            keys.push(k);
        }
        let mut base_state = genesis.into_state();
        for ((_, stake), k) in stakes.iter().zip(keys.iter()) {
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            base_state
                .bond(&addr, &pk, Amount(*stake))
                .expect("harness funding must cover the stake");
        }
        let mut nodes = Vec::new();
        for (i, k) in keys.into_iter().enumerate() {
            nodes.push(SimNode::new(
                i,
                k,
                base_state.clone(),
                DEV_CHAIN_ID,
                SIM_START_TIME,
            ));
        }
        let round_timeout_steps = 8 + 2 * faults.delay_max;
        Self {
            nodes,
            chain_id: DEV_CHAIN_ID,
            now: SIM_START_TIME,
            step: 0,
            pending: Vec::new(),
            rng: SeededRng::new(seed),
            faults,
            partitions: BTreeSet::new(),
            round_timeout_steps,
            max_round_seen: 0,
            seen_votes: BTreeMap::new(),
            evidence_prescan: true,
        }
    }

    /// Enable or disable the batch pre-scan for equivocation
    /// evidence (ADR-053). On by default; the Q-15 tests turn it
    /// off to demonstrate the same-batch race it closes.
    pub fn set_evidence_prescan(&mut self, on: bool) {
        self.evidence_prescan = on;
    }

    /// The designated proposer for (height, round) from node 0's
    /// view of the set (all nodes agree on the set for a height).
    pub fn proposer_for(&self, height: u64, round: u32) -> Option<Address> {
        self.nodes.first().and_then(|n| {
            n.engine
                .validators()
                .proposer_for(self.chain_id, height, round)
        })
    }

    /// Crash a node: it stops acting and its inbox is ignored.
    pub fn crash(&mut self, index: usize) {
        self.nodes[index].crashed = true;
    }

    /// Partition two groups: no messages flow between them.
    pub fn partition(&mut self, a: &[usize], b: &[usize]) {
        for x in a {
            for y in b {
                let (lo, hi) = if x < y { (*x, *y) } else { (*y, *x) };
                self.partitions.insert((lo, hi));
            }
        }
    }

    /// Clear all partitions.
    pub fn clear_partitions(&mut self) {
        self.partitions.clear();
    }

    /// Set one node's clock skew (seconds).
    pub fn set_clock_offset(&mut self, index: usize, offset: i64) {
        self.nodes[index].clock_offset = offset;
    }

    /// Set one node's Byzantine behavior.
    pub fn set_byzantine(&mut self, index: usize, behavior: ByzantineBehavior) {
        self.nodes[index].byzantine = Some(behavior);
    }

    /// Apply a state operation to every node's state (used between
    /// heights, e.g. unbonding). The next height's validator set is
    /// rebuilt from the updated state when nodes advance.
    pub fn apply_between_heights(&mut self, f: impl Fn(&mut State)) {
        for node in &mut self.nodes {
            f(&mut node.state);
        }
    }

    /// Broadcast a message from one node to all others, applying
    /// partitions, random drops, delays, and duplication.
    ///
    /// Evidence routing (ADR-053, Q-15): a vote that conflicts
    /// with a vote from the same voter already broadcast is
    /// double-sign evidence. It travels on the priority lane
    /// (minimal delay, never duplicated) when
    /// `faults.evidence_priority` is set — unless the adversarial
    /// schedule applies, in which case the conflicting vote is
    /// delayed by `extra_delay_steps` on its way to the victim.
    /// The priority lane cannot outrun an adversary that controls
    /// delivery order; that is the Q-15 limit, not a bug in the
    /// lane.
    fn broadcast(&mut self, from: usize, msg: SimMessage) {
        // Is this message double-sign evidence? The first vote
        // for a (voter, height, round, type) is recorded; a later
        // vote with a different hash is the conflicting one.
        let is_evidence = match &msg {
            SimMessage::Vote(sv) => {
                let v = &sv.vote;
                let key = (v.voter, v.height, v.round, v.vote_type);
                match self.seen_votes.get(&key) {
                    Some(first_hash) => *first_hash != v.block_hash,
                    None => {
                        self.seen_votes.insert(key, v.block_hash);
                        false
                    }
                }
            }
            SimMessage::Proposal(_) => false,
        };
        for to in 0..self.nodes.len() {
            if to == from {
                continue;
            }
            let (lo, hi) = if from < to { (from, to) } else { (to, from) };
            if self.partitions.contains(&(lo, hi)) {
                continue; // Partitioned: dropped, not queued.
            }
            if self.rng.next_permille(self.faults.drop_permille) {
                continue;
            }
            let mut delay = if self.faults.delay_max > self.faults.delay_min {
                self.faults.delay_min
                    + self
                        .rng
                        .next_below(self.faults.delay_max - self.faults.delay_min + 1)
            } else {
                self.faults.delay_min
            };
            if is_evidence && self.faults.evidence_priority {
                // Priority lane: evidence travels with minimal
                // delay. It still cannot outrun a quorum that
                // forms in the same step — that is what the batch
                // pre-scan is for (ADR-053).
                delay = self.faults.delay_min;
            }
            if is_evidence {
                if let Some(adv) = &self.faults.adversarial_evidence_delay {
                    if adv.equivocator == from && adv.victim == to {
                        delay += adv.extra_delay_steps;
                    }
                }
            }
            let deliver_at = self.step + 1 + delay;
            self.pending.push(PendingDelivery {
                deliver_at,
                to,
                msg: msg.clone(),
            });
            // A duplicate of evidence proves nothing new: the
            // first copy already is the proof. Duplication
            // applies to ordinary messages only.
            if self.faults.duplicate && !is_evidence {
                self.pending.push(PendingDelivery {
                    deliver_at,
                    to,
                    msg: msg.clone(),
                });
            }
        }
    }

    /// One network step: advance the virtual clock, deliver due
    /// messages, let every online node act, then force round ends
    /// for nodes whose round timed out.
    pub fn step(&mut self) {
        self.step += 1;
        self.now = self.now.saturating_add(1);
        // Deliver due messages.
        let mut due: Vec<PendingDelivery> = Vec::new();
        let mut rest: Vec<PendingDelivery> = Vec::new();
        for p in self.pending.drain(..) {
            if p.deliver_at <= self.step {
                due.push(p);
            } else {
                rest.push(p);
            }
        }
        self.pending = rest;
        for p in due {
            if !self.nodes[p.to].crashed {
                self.nodes[p.to].inbox.push_back(p.msg);
            }
        }
        // Let every online node act.
        let mut outgoing: Vec<(usize, SimMessage)> = Vec::new();
        for i in 0..self.nodes.len() {
            if self.nodes[i].crashed {
                continue;
            }
            let msgs = self.nodes[i].step(self.now, self.step, self.evidence_prescan);
            for m in msgs {
                outgoing.push((i, m));
            }
            self.max_round_seen = self.max_round_seen.max(self.nodes[i].engine.round());
        }
        for (from, msg) in outgoing {
            self.broadcast(from, msg);
        }
        // Round timeouts.
        let mut timeout_out: Vec<(usize, SimMessage)> = Vec::new();
        for i in 0..self.nodes.len() {
            if self.nodes[i].crashed {
                continue;
            }
            if self.step - self.nodes[i].round_since_step >= self.round_timeout_steps {
                let msgs = self.nodes[i].force_round_end(self.now, self.step);
                for m in msgs {
                    timeout_out.push((i, m));
                }
                self.max_round_seen = self.max_round_seen.max(self.nodes[i].engine.round());
            }
        }
        for (from, msg) in timeout_out {
            self.broadcast(from, msg);
        }
    }

    /// Run `n` steps.
    pub fn run_steps(&mut self, n: u64) {
        for _ in 0..n {
            self.step();
        }
    }

    /// Run until the listed nodes have finalized `target_height`,
    /// or the step budget runs out. Unlike
    /// [`run_until_finalized`](Self::run_until_finalized) this does
    /// not wait for every online node — a partitioned minority can
    /// never finalize, and waiting for it would let the majority
    /// run ahead dozens of heights. Returns `Finalized` when the
    /// listed nodes all finalized the height (with the steps taken
    /// and the highest round seen); `Stalled` lists which of them
    /// did finalize.
    pub fn run_until_nodes_finalized(
        &mut self,
        target_height: u64,
        indices: &[usize],
        max_steps: u64,
    ) -> HeightOutcome {
        let start = self.step;
        for _ in 0..max_steps {
            self.step();
            let all_done = indices
                .iter()
                .all(|&i| self.nodes[i].finalized_count() > target_height as usize);
            if all_done {
                return HeightOutcome::Finalized {
                    steps: self.step - start,
                    max_round: self.max_round_seen,
                };
            }
        }
        let finalized_by: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| self.nodes[i].finalized_count() > target_height as usize)
            .collect();
        HeightOutcome::Stalled {
            steps: self.step - start,
            max_round: self.max_round_seen,
            finalized_by,
        }
    }

    /// Run until every online node has finalized `target_height`,
    /// or the step budget runs out.
    pub fn run_until_finalized(&mut self, target_height: u64, max_steps: u64) -> HeightOutcome {
        let start = self.step;
        for _ in 0..max_steps {
            self.step();
            let all_done = self
                .nodes
                .iter()
                .filter(|n| !n.crashed)
                .all(|n| n.finalized_count() > target_height as usize);
            if all_done {
                return HeightOutcome::Finalized {
                    steps: self.step - start,
                    max_round: self.max_round_seen,
                };
            }
        }
        let finalized_by: Vec<usize> = self
            .nodes
            .iter()
            .filter(|n| !n.crashed && n.finalized_count() > target_height as usize)
            .map(|n| n.index)
            .collect();
        HeightOutcome::Stalled {
            steps: self.step - start,
            max_round: self.max_round_seen,
            finalized_by,
        }
    }

    /// Heal a partition by syncing every node that has not
    /// finalized `target_height` from a node that has: the
    /// finalized block plus its precommit quorum are delivered
    /// directly (out-of-band sync, as in snapshot sync).
    pub fn heal_and_sync(&mut self, target_height: u64) {
        let source = self
            .nodes
            .iter()
            .find(|n| n.finalized_count() > target_height as usize)
            .map(|n| n.finalized[target_height as usize].clone());
        let Some(source) = source else {
            return;
        };
        for node in &mut self.nodes {
            if node.crashed || node.finalized_count() > target_height as usize {
                continue;
            }
            node.sync_finalized(source.clone())
                .expect("healing sync must succeed for a node at the same height");
        }
    }

    /// The finalized block hash of `target_height` on node `index`,
    /// if it finalized that height.
    pub fn finalized_hash(&self, index: usize, target_height: u64) -> Option<Hash> {
        self.nodes
            .get(index)
            .and_then(|n| n.finalized.get(target_height as usize))
            .map(|f| f.block.hash())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slash::slash_amount;
    use crate::verify_double_sign_evidence;

    fn four_equal() -> SimNetwork {
        SimNetwork::new(&[(0x11, 100), (0x22, 100), (0x33, 100), (0x44, 100)], 42)
    }

    #[test]
    fn sim_rng_is_deterministic() {
        let mut a = SeededRng::new(7);
        let mut b = SeededRng::new(7);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut c = SeededRng::new(8);
        assert_ne!(a.next_u64(), c.next_u64());
    }

    #[test]
    fn sim_normal_finality_three_heights() {
        let mut net = four_equal();
        for height in 0..3u64 {
            let outcome = net.run_until_finalized(height, 100);
            match outcome {
                HeightOutcome::Finalized { max_round, .. } => {
                    assert_eq!(
                        max_round, 0,
                        "height {height} must finalize in round 0 (no faults)"
                    );
                }
                HeightOutcome::Stalled { .. } => {
                    panic!("height {height} must finalize: {outcome:?}")
                }
            }
            // All nodes finalized the same block, and their states
            // agree (same state root after applying it).
            let hash0 = net.finalized_hash(0, height).unwrap();
            for i in 1..4 {
                assert_eq!(net.finalized_hash(i, height), Some(hash0));
                assert_eq!(
                    net.nodes[i].state.state_root(),
                    net.nodes[0].state.state_root(),
                    "states must agree after height {height}"
                );
            }
        }
    }

    #[test]
    fn sim_proposers_rotate_with_stake() {
        // Over 12 heights with equal stakes, every validator must
        // propose at least once (the roulette is deterministic, so
        // this is a fixed fact about the seed, not a flaky
        // statistical claim — verified by running it).
        let mut net = four_equal();
        let mut proposers = BTreeSet::new();
        for height in 0..12u64 {
            let outcome = net.run_until_finalized(height, 100);
            assert!(matches!(outcome, HeightOutcome::Finalized { .. }));
            proposers.insert(
                net.nodes[0].finalized[height as usize]
                    .block
                    .header
                    .proposer,
            );
        }
        assert_eq!(proposers.len(), 4, "all four validators must propose");
    }

    #[test]
    fn sim_proposer_crash_advances_to_round_one() {
        let mut net = four_equal();
        let proposer = net.proposer_for(0, 0).unwrap();
        let index = net
            .nodes
            .iter()
            .position(|n| n.address == proposer)
            .unwrap();
        net.crash(index);
        let outcome = net.run_until_finalized(0, 100);
        match outcome {
            HeightOutcome::Finalized { max_round, .. } => {
                assert!(
                    max_round >= 1,
                    "finality must come from a later round after the proposer crashed"
                );
            }
            HeightOutcome::Stalled { .. } => panic!("must finalize without the crashed proposer"),
        }
        // The crashed node finalized nothing.
        assert_eq!(net.nodes[index].finalized_count(), 0);
        // The other three agree on the block.
        let hash = net.finalized_hash((index + 1) % 4, 0).unwrap();
        for i in 0..4 {
            if i != index {
                assert_eq!(net.finalized_hash(i, 0), Some(hash));
            }
        }
    }

    #[test]
    fn sim_crash_mid_round_still_finalizes() {
        let mut net = four_equal();
        // Let the round start (proposal + prevotes delivered), then
        // crash one validator mid-round. The remaining three hold
        // 300/400 power — above quorum — so finality must follow.
        net.run_steps(3);
        let victim = 2;
        net.crash(victim);
        let outcome = net.run_until_finalized(0, 100);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "three of four validators must still finalize: {outcome:?}"
        );
        assert_eq!(net.nodes[victim].finalized_count(), 0);
    }

    #[test]
    fn sim_delayed_and_duplicate_messages_still_finalize() {
        let faults = Faults {
            delay_min: 1,
            delay_max: 3,
            duplicate: true,
            drop_permille: 0,
            evidence_priority: true,
            adversarial_evidence_delay: None,
        };
        let mut net = SimNetwork::with_faults(
            &[(0x11, 100), (0x22, 100), (0x33, 100), (0x44, 100)],
            99,
            faults,
        );
        for height in 0..2u64 {
            let outcome = net.run_until_finalized(height, 300);
            assert!(
                matches!(outcome, HeightOutcome::Finalized { .. }),
                "delayed/duplicated messages must still finalize height {height}: {outcome:?}"
            );
            let hash0 = net.finalized_hash(0, height).unwrap();
            for i in 1..4 {
                assert_eq!(net.finalized_hash(i, height), Some(hash0));
            }
        }
    }

    #[test]
    fn sim_partition_two_two_neither_side_finalizes_then_heals() {
        let mut net = four_equal();
        net.partition(&[0, 1], &[2, 3]);
        let outcome = net.run_until_finalized(0, 100);
        match outcome {
            HeightOutcome::Stalled { finalized_by, .. } => {
                assert!(
                    finalized_by.is_empty(),
                    "a 2/2 split holds 50% per side, below quorum: {finalized_by:?}"
                );
            }
            HeightOutcome::Finalized { .. } => {
                panic!("a 2/2 split must not finalize")
            }
        }
        // Heal: messages flow again, rounds re-converge through
        // round jumps, and the height finalizes on one block.
        net.clear_partitions();
        let outcome = net.run_until_finalized(0, 200);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "healing must resume finality: {outcome:?}"
        );
        let hash0 = net.finalized_hash(0, 0).unwrap();
        for i in 1..4 {
            assert_eq!(net.finalized_hash(i, 0), Some(hash0));
        }
    }

    #[test]
    fn sim_partition_three_one_majority_finalizes_minority_syncs() {
        let mut net = four_equal();
        net.partition(&[0, 1, 2], &[3]);
        // Wait only for the majority: waiting for *every* online
        // node would burn the whole step budget (node 3 can never
        // finalize while partitioned) and let the majority run
        // ahead dozens of heights, leaving node 3 stranded.
        let outcome = net.run_until_nodes_finalized(0, &[0, 1, 2], 100);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "the 3/4 majority must finalize height 0: {outcome:?}"
        );
        assert_eq!(net.nodes[3].finalized_count(), 0);
        let hash0 = net.finalized_hash(0, 0).unwrap();
        // Heal by syncing the minority from the majority's
        // finalized block (out-of-band sync, not voting).
        net.clear_partitions();
        net.heal_and_sync(0);
        assert_eq!(net.finalized_hash(3, 0), Some(hash0));
        assert_eq!(
            net.nodes[3].state.state_root(),
            net.nodes[0].state.state_root()
        );
        // Height 1: node 3 misses the round-0 proposal — it was
        // broadcast while the partition was still up, so it never
        // reached node 3's inbox — and the majority finalizes
        // height 1 without it. A node that misses a whole height
        // must sync it; that is the expected rejoin path, not a
        // safety failure.
        let outcome = net.run_until_nodes_finalized(1, &[0, 1, 2], 100);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "the majority must finalize height 1: {outcome:?}"
        );
        assert_eq!(
            net.nodes[3].finalized_count(),
            1,
            "node 3 missed height 1's proposal and cannot finalize it by voting"
        );
        let hash1 = net.finalized_hash(0, 1).unwrap();
        net.heal_and_sync(1);
        assert_eq!(net.finalized_hash(3, 1), Some(hash1));
        // Height 2: the proposal is broadcast after the partition
        // cleared, node 3 is at height 2 when it is delivered, so
        // it votes — and the height finalizes with all four nodes.
        let outcome = net.run_until_finalized(2, 100);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "height 2 must finalize with all four nodes: {outcome:?}"
        );
        assert_eq!(net.finalized_hash(3, 2), net.finalized_hash(0, 2));
    }

    #[test]
    fn sim_malicious_proposer_invalid_block_rejected() {
        let mut net = four_equal();
        let proposer = net.proposer_for(0, 0).unwrap();
        let index = net
            .nodes
            .iter()
            .position(|n| n.address == proposer)
            .unwrap();
        net.set_byzantine(index, ByzantineBehavior::InvalidBlock);
        let outcome = net.run_until_finalized(0, 150);
        match outcome {
            HeightOutcome::Finalized { max_round, .. } => {
                assert!(
                    max_round >= 1,
                    "the invalid round-0 proposal must fail; finality comes later"
                );
            }
            HeightOutcome::Stalled { .. } => {
                panic!("the next proposer must finalize after the invalid proposal")
            }
        }
        // No node finalized the invalid block: every finalized
        // block applies cleanly to the state (its state root is
        // the real one, not the corrupted 0xEE value).
        for node in &net.nodes {
            let block = &node.finalized[0].block;
            assert_ne!(block.header.state_root, Hash([0xEE; 32]));
            assert_eq!(block.header.state_root, node.state.state_root());
        }
    }

    #[test]
    fn sim_malicious_proposer_future_timestamp_refused() {
        let mut net = four_equal();
        let proposer = net.proposer_for(0, 0).unwrap();
        let index = net
            .nodes
            .iter()
            .position(|n| n.address == proposer)
            .unwrap();
        net.set_byzantine(index, ByzantineBehavior::FutureTimestamp);
        let outcome = net.run_until_finalized(0, 150);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { max_round, .. } if max_round >= 1),
            "the far-future proposal must get no prevotes; a later round finalizes: {outcome:?}"
        );
        // The finalized block carries a normal timestamp.
        let block = &net.nodes[0].finalized[0].block;
        assert!(block.header.timestamp <= net.now);
    }

    #[test]
    fn sim_slow_clock_proposer_still_finalizes() {
        // One node's clock is 5s slow. Its proposals are older
        // than the parent block's timestamp (a parent-strictness
        // rule would reject them) but newer than the
        // median-time-past, so they finalize.
        let mut net = four_equal();
        net.set_clock_offset(2, -5);
        for height in 0..8u64 {
            let outcome = net.run_until_finalized(height, 150);
            assert!(
                matches!(outcome, HeightOutcome::Finalized { .. }),
                "a 5s-slow proposer must still finalize height {height}: {outcome:?}"
            );
        }
    }

    #[test]
    fn sim_byzantine_over_one_third_stalls_but_cannot_finalize_conflict() {
        // Stakes 40/20/20/20: the Byzantine node holds 40% (>1/3).
        // It double-votes every round. Honest nodes observe the
        // equivocation, exclude its power, and no block reaches
        // quorum: the height stalls (reported), nothing finalizes,
        // and the slash is pending at 10% of its bonded stake.
        let mut net = SimNetwork::new(&[(0x11, 40), (0x22, 20), (0x33, 20), (0x44, 20)], 7);
        net.set_byzantine(
            0,
            ByzantineBehavior::DoubleVote {
                fake_hash: Hash([0xEE; 32]),
            },
        );
        let outcome = net.run_until_finalized(0, 120);
        let finalized_by = match outcome {
            HeightOutcome::Stalled { finalized_by, .. } => finalized_by,
            HeightOutcome::Finalized { .. } => {
                panic!("with >1/3 Byzantine double-voting, nothing must finalize")
            }
        };
        assert!(
            finalized_by.is_empty(),
            "no node may finalize while the Byzantine voter is excluded: {finalized_by:?}"
        );
        // Every honest node observed the double-sign evidence.
        for i in 1..4 {
            assert!(
                !net.nodes[i].engine.evidence().is_empty(),
                "honest node {i} must have recorded the double-sign evidence"
            );
            let ev = &net.nodes[i].engine.evidence()[0];
            assert_eq!(ev.first.vote.voter, net.nodes[0].address);
            // The evidence verifies independently.
            assert!(verify_double_sign_evidence(DEV_CHAIN_ID, &ev.first, &ev.second).is_ok());
        }
        // The pending slash is 10% of the 40 bonded stake — but no
        // slash is applied yet: slashing requires a finalized block
        // carrying the evidence (ADR-015), and no block finalizes
        // while the height stalls.
        assert_eq!(slash_amount(Amount(40)), Amount(4));
        // No honest node finalized anything.
        for i in 1..4 {
            assert_eq!(net.nodes[i].finalized_count(), 0);
        }
    }

    #[test]
    fn sim_double_sign_slashed_when_evidence_block_finalizes() {
        // Five validators, 100 each; one double-votes at height 0.
        // Honest power (400/500) is above quorum on its own, so the
        // block still finalizes. The double-sign evidence rides in
        // the next block an honest proposer builds (ADR-015): when
        // that block finalizes, every node applies the same slashes
        // from it — 100 -> 90 (prevote evidence) -> 81 (precommit
        // evidence) — on every node's state, including the
        // equivocator's own (it applies the finalized block like
        // everyone else). The Byzantine behavior is cleared after
        // height 0 so no new evidence is produced and the slash
        // lands exactly once.
        let mut net = SimNetwork::new(
            &[
                (0x11, 100),
                (0x22, 100),
                (0x33, 100),
                (0x44, 100),
                (0x55, 100),
            ],
            11,
        );
        let byzantine_addr = net.nodes[0].address;
        net.set_byzantine(
            0,
            ByzantineBehavior::DoubleVote {
                fake_hash: Hash([0xEE; 32]),
            },
        );
        let outcome = net.run_until_finalized(0, 150);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "honest power alone must finalize: {outcome:?}"
        );
        for i in 1..5 {
            assert!(
                !net.nodes[i].engine.evidence().is_empty(),
                "honest node {i} must hold the evidence"
            );
        }
        // The equivocator has not slashed itself yet: the slash
        // comes from a finalized block, not from local observation.
        assert_eq!(
            net.nodes[0]
                .state
                .validators
                .get(&byzantine_addr)
                .unwrap()
                .bonded_stake,
            Amount(100),
            "no slash before an evidence-carrying block finalizes"
        );
        net.nodes[0].byzantine = None;
        // Run heights until the slash lands (the first honest
        // proposer after height 0 carries the evidence; if the
        // round-0 proposer is the ex-Byzantine node it proposes
        // without evidence and the next height carries it).
        let mut slashed_at: Option<u64> = None;
        for height in 1..=6u64 {
            let outcome = net.run_until_finalized(height, 150);
            assert!(
                matches!(outcome, HeightOutcome::Finalized { .. }),
                "height {height} must finalize: {outcome:?}"
            );
            let bonded = net.nodes[1]
                .state
                .validators
                .get(&byzantine_addr)
                .expect("record must exist")
                .bonded_stake;
            if bonded == Amount(81) {
                slashed_at = Some(height);
                break;
            }
            assert_eq!(
                bonded,
                Amount(100),
                "before the slash lands the stake is untouched (height {height})"
            );
        }
        let slashed_at = slashed_at.expect("the slash must land within 6 heights");
        // Every node — including the equivocator — applied the same
        // slashes from the same finalized block.
        for i in 0..5 {
            let rec = net.nodes[i]
                .state
                .validators
                .get(&byzantine_addr)
                .expect("record must exist");
            assert_eq!(
                rec.bonded_stake,
                Amount(81),
                "node {i}: two slashes (10% each) from the evidence block (height {slashed_at})"
            );
        }
        // The validator set after the slash: the Byzantine
        // validator is still in the set (a slash reduces stake;
        // it does not eject) at 81. Total power is 481 from the
        // slashes (500 − 19) PLUS 5 per finalized block: every
        // finalized block's proposer earned the Phase 13 PoW
        // block reward (ADR-089) into bonded stake, and heights
        // 0..=slashed_at finalized. (The Byzantine never proposed
        // before the slash — its bonded stayed 100 until the
        // slashes, per the per-height assert above — so none of
        // the +5s landed on it.)
        let set = ValidatorSet::from_state(&net.nodes[1].state);
        assert_eq!(set.total_power(), 481 + 5 * (slashed_at + 1) as u128);
        assert_eq!(set.power_of(&byzantine_addr), 81);
        // The chain keeps finalizing on the slashed set.
        let outcome = net.run_until_finalized(slashed_at + 1, 150);
        assert!(matches!(outcome, HeightOutcome::Finalized { .. }));
    }

    #[test]
    fn sim_double_sign_then_unbond_still_slashes_locked_stake() {
        // Phase 5 (ADR-027, Q-16(a)): a validator double-signs
        // at height 0 and then fully unbonds to escape. The
        // evidence stays actionable while the stake is locked, so
        // the first honest proposer after the unbond carries it
        // and the slash lands on the LOCKED unbonding stake
        // (100 -> 90 -> 81), identically on every node — including
        // the equivocator, which applies the finalized block like
        // everyone else.
        let mut net = SimNetwork::new(
            &[
                (0x11, 100),
                (0x22, 100),
                (0x33, 100),
                (0x44, 100),
                (0x55, 100),
            ],
            11,
        );
        let byzantine_addr = net.nodes[0].address;
        net.set_byzantine(
            0,
            ByzantineBehavior::DoubleVote {
                fake_hash: Hash([0xEE; 32]),
            },
        );
        let outcome = net.run_until_finalized(0, 150);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "honest power alone must finalize: {outcome:?}"
        );
        for i in 1..5 {
            assert!(
                !net.nodes[i].engine.evidence().is_empty(),
                "honest node {i} must hold the evidence"
            );
        }
        net.nodes[0].byzantine = None;
        // The equivocator fully unbonds between heights.
        net.apply_between_heights(|state| {
            state.unbond(&byzantine_addr, Amount(100)).unwrap();
        });
        // Its record is Unbonding everywhere now, with the stake
        // still locked — and the balance untouched.
        for i in 0..5 {
            let rec = net.nodes[i]
                .state
                .validators
                .get(&byzantine_addr)
                .expect("record must exist");
            assert_eq!(rec.bonded_stake, Amount(0));
            assert_eq!(rec.unbonding_stake, Amount(100));
        }
        assert_eq!(
            net.nodes[1].state.balance(&byzantine_addr),
            Amount(999_900),
            "unbonding moves stake to the locked balance, not the spendable one"
        );
        // Run heights until the slash lands on the locked stake.
        let mut slashed_at: Option<u64> = None;
        for height in 1..=6u64 {
            let outcome = net.run_until_finalized(height, 150);
            assert!(
                matches!(outcome, HeightOutcome::Finalized { .. }),
                "height {height} must finalize with 4 remaining validators: {outcome:?}"
            );
            let unbonding = net.nodes[1]
                .state
                .validators
                .get(&byzantine_addr)
                .expect("record must exist")
                .unbonding_stake;
            if unbonding == Amount(81) {
                slashed_at = Some(height);
                break;
            }
            assert_eq!(
                unbonding,
                Amount(100),
                "before the slash lands the locked stake is untouched (height {height})"
            );
        }
        let slashed_at = slashed_at.expect("the slash must land within 6 heights");
        // Every node applied the same two slashes to the locked
        // stake; the spendable balance is still untouched.
        for i in 0..5 {
            let rec = net.nodes[i]
                .state
                .validators
                .get(&byzantine_addr)
                .expect("record must exist");
            assert_eq!(
                rec.unbonding_stake,
                Amount(81),
                "node {i}: two slashes (10% each) on the locked stake (height {slashed_at})"
            );
            assert_eq!(
                net.nodes[i].state.balance(&byzantine_addr),
                Amount(999_900),
                "node {i}: slashing never touches the spendable balance"
            );
        }
        // After maturity the validator completes the unbond and
        // receives exactly the slashed remainder.
        net.apply_between_heights(|state| {
            state.advance_epoch(1, 1_000).unwrap();
            state.advance_epoch(2, 2_000).unwrap();
            state.complete_unbond(&byzantine_addr).unwrap();
        });
        for i in 0..5 {
            assert_eq!(
                net.nodes[i].state.balance(&byzantine_addr),
                Amount(999_981),
                "node {i}: 999_900 + 81 returned after the slash"
            );
        }
        // The chain keeps finalizing on the remaining set.
        let outcome = net.run_until_finalized(slashed_at + 1, 150);
        assert!(matches!(outcome, HeightOutcome::Finalized { .. }));
    }

    #[test]
    fn sim_unbonded_validator_leaves_the_set_at_next_height() {
        let mut net = four_equal();
        let outcome = net.run_until_finalized(0, 100);
        assert!(matches!(outcome, HeightOutcome::Finalized { .. }));
        // Unbond a validator fully, between heights — but NOT
        // the height-1 round-0 designated proposer: the engine's
        // validator set is only rebuilt at `advance_height`, so
        // a direct state mutation between heights leaves a stale
        // set, and the designated proposer would still propose
        // height 1 and earn the +5 PoW block reward back into
        // bonded stake (Phase 13, ADR-089), re-entering the set.
        // (In production this cannot happen: state changes only
        // via `apply_block`, always followed by a set rebuild.)
        let designated_1 = ValidatorSet::from_state(&net.nodes[0].state)
            .proposer_for(DEV_CHAIN_ID, 1, 0)
            .expect("a proposer must exist for height 1");
        let victim_idx = (0..4)
            .find(|&i| net.nodes[i].address != designated_1)
            .expect("one of the four validators is not the height-1 proposer");
        let victim = net.nodes[victim_idx].address;
        net.apply_between_heights(|state| {
            // Phase 13: unbond the victim's FULL bonded stake —
            // it may exceed the original 100 if the victim
            // proposed height 0 (the PoW block reward, +5, is
            // bonded). Unbonding only 100 would leave 5 bonded
            // and the validator in the set.
            let bonded = state
                .validators
                .get(&victim)
                .map(|r| r.bonded_stake)
                .unwrap_or(Amount(0));
            state.unbond(&victim, bonded).unwrap();
        });
        let outcome = net.run_until_finalized(1, 150);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "the remaining three validators must finalize height 1: {outcome:?}"
        );
        // The unbonded validator is out of the set and never
        // proposes for height 1 (checked across rounds 0..12).
        let set = ValidatorSet::from_state(&net.nodes[0].state);
        assert_eq!(set.validators.len(), 3);
        assert!(!set.contains(&victim));
        for round in 0..12u32 {
            assert_ne!(set.proposer_for(DEV_CHAIN_ID, 1, round), Some(victim));
        }
        // The unbonded node still follows the chain as a full node.
        assert_eq!(
            net.finalized_hash(victim_idx, 1),
            net.finalized_hash((victim_idx + 1) % 4, 1)
        );
    }

    #[test]
    fn sim_evidence_pruning_bounds_log_over_long_run() {
        // Q-16(b) / ADR-052: a long run with a double-voter
        // producing two evidences per height. Every evidence is
        // applied (an honest proposer carries it within a few
        // heights), so the log must stay bounded by the pruning
        // horizon instead of growing with the run.
        //
        // The double-voter's stake would collapse under repeated
        // 10% slashes (100 -> ~0 within ~25 heights: two slashes
        // per height compound to x0.81 per height), so it is
        // topped up between heights. The top-up is deliberately
        // rare (+100 every 10 heights, stake settling in
        // ~[14, 114]): a node can advance and broadcast the next
        // height's round-0 proposal in the same step the previous
        // height finalizes, so ANY between-heights state mutation
        // orphans that already-broadcast proposal — round 0 fails
        // everywhere and round 1 rebuilds on the new state. That
        // is correct engine behaviour (the block genuinely does
        // not apply to the mutated state), not a bug, but a
        // per-height top-up would waste a round on every height
        // and double the evidence rate; a top-up every 10 heights
        // wastes one round in ten. Honest power (300) stays above
        // quorum on its own throughout.
        let mut net = SimNetwork::new(&[(0x11, 100), (0x22, 100), (0x33, 100), (0x44, 100)], 5);
        let byzantine_addr = net.nodes[3].address;
        let byzantine_pk = net.nodes[3].signing_key.verifying_key().to_bytes();
        net.set_byzantine(
            3,
            ByzantineBehavior::DoubleVote {
                fake_hash: Hash([0xEE; 32]),
            },
        );
        const HEIGHTS: u64 = 150;
        for height in 0..HEIGHTS {
            let outcome = net.run_until_finalized(height, 150);
            assert!(
                matches!(outcome, HeightOutcome::Finalized { .. }),
                "height {height} must finalize with honest power above quorum: {outcome:?}"
            );
            if height % 10 == 9 {
                net.apply_between_heights(|state| {
                    state
                        .bond(&byzantine_addr, &byzantine_pk, Amount(100))
                        .unwrap();
                });
            }
        }
        // The log holds only applied-and-recent evidence (offense
        // within the last N heights) plus whatever is still
        // unapplied. Sustained rate: 2 evidences per clean height,
        // 4 on the height after a top-up (two rounds, see above),
        // i.e. (9 * 2 + 4) / 10 = 2.2 per height, so the pruned
        // steady state is ~2.2 * 100 = 220 plus a few unapplied.
        // Bound 300 sits above that with margin, and below the
        // unpruned total (~328 at height 150), so it still fails
        // if pruning ever stops working.
        let horizon = HEIGHTS - crate::engine::EVIDENCE_PRUNE_AFTER_HEIGHTS;
        let bound = 300usize;
        for i in 0..3 {
            let log = net.nodes[i].engine.evidence();
            assert!(
                log.len() <= bound,
                "node {i}: evidence log must stay bounded by the pruning horizon, got {} entries (bound {bound})",
                log.len()
            );
            assert!(
                log.iter().all(|ev| ev.first.vote.height >= horizon),
                "node {i}: no applied-and-old evidence may survive (horizon {horizon})"
            );
            assert!(
                net.nodes[i].engine.applied_evidence_len() > 100,
                "node {i}: the run must have applied many evidences (pruning had work to do)"
            );
        }
        // All nodes agree on the state after the long run.
        for i in 1..4 {
            assert_eq!(
                net.nodes[i].state.state_root(),
                net.nodes[0].state.state_root(),
                "states must agree after {HEIGHTS} heights"
            );
        }
    }

    /// Shared setup for the Q-15 quorum-before-evidence tests
    /// (ADR-053): six validators, 100 each (total 600, quorum
    /// 401). Node 5 is crashed, so online honest power is 400 —
    /// below quorum on its own. Node 4 double-votes precommits
    /// only: every node reaches a prevote quorum honestly
    /// (500 >= 401), then the precommit evidence decides whether
    /// the node finalizes (counting node 4: 500) or stalls
    /// (excluding it: 400).
    fn q15_network(seed: u64) -> SimNetwork {
        q15_network_with_faults(seed, Faults::default())
    }

    fn q15_network_with_faults(seed: u64, faults: Faults) -> SimNetwork {
        let mut net = SimNetwork::with_faults(
            &[
                (0x11, 100),
                (0x22, 100),
                (0x33, 100),
                (0x44, 100),
                (0x55, 100),
                (0x66, 100),
            ],
            seed,
            faults,
        );
        net.crash(5);
        net.set_byzantine(
            4,
            ByzantineBehavior::DoublePrecommit {
                fake_hash: Hash([0xEE; 32]),
            },
        );
        net
    }

    #[test]
    fn sim_evidence_prescan_closes_same_batch_race() {
        // With the pre-scan OFF, the conflicting precommit vote is
        // processed after the vote it conflicts with (broadcast
        // order), so the first vote completes the quorum — every
        // honest node finalizes height 0 counting the equivocator.
        // With the pre-scan ON, the pair is detected before any
        // vote in the batch is tallied, the equivocator is
        // excluded, and the height stalls (400 < 401).
        let mut net = q15_network(3);
        net.set_evidence_prescan(false);
        let outcome = net.run_until_nodes_finalized(0, &[0, 1, 2, 3], 100);
        assert!(
            matches!(outcome, HeightOutcome::Finalized { .. }),
            "without the pre-scan the quorum must complete on the equivocator's votes: {outcome:?}"
        );
        // The finality proof itself shows the quorum depended on
        // the equivocator: its vote is among the precommits.
        let byzantine = net.nodes[4].address;
        for i in 0..4 {
            let fin = &net.nodes[i].finalized[0];
            assert!(
                fin.precommits.iter().any(|sv| sv.vote.voter == byzantine),
                "node {i}: the finalizing quorum must include the equivocator's precommit"
            );
        }

        let mut net = q15_network(3);
        net.set_evidence_prescan(true);
        let outcome = net.run_until_nodes_finalized(0, &[0, 1, 2, 3], 100);
        match outcome {
            HeightOutcome::Stalled { finalized_by, .. } => {
                assert!(
                    finalized_by.is_empty(),
                    "with the pre-scan no node may finalize on the equivocator's votes: {finalized_by:?}"
                );
            }
            HeightOutcome::Finalized { .. } => {
                panic!(
                    "with the pre-scan the height must stall (400 < 401 without the equivocator)"
                )
            }
        }
        // Every honest node observed the evidence in time.
        for i in 0..4 {
            assert!(
                !net.nodes[i].engine.evidence().is_empty(),
                "honest node {i} must have recorded the double-sign evidence"
            );
        }
    }

    #[test]
    fn sim_adversarial_evidence_delay_victim_finalizes_on_equivocator_quorum() {
        // Q-15 / ADR-053: the limit, demonstrated. The adversary
        // delays node 4's conflicting precommit vote by 10 steps
        // on its way to node 0 only; every other honest node sees
        // it on time (priority lane + pre-scan). Node 0 acts on a
        // precommit quorum that counts the equivocator BEFORE the
        // evidence reaches it; the other nodes exclude the
        // equivocator and stall.
        let mut net = q15_network(3);
        net.faults.adversarial_evidence_delay = Some(AdversarialEvidenceDelay {
            victim: 0,
            equivocator: 4,
            extra_delay_steps: 10,
        });
        let byzantine = net.nodes[4].address;
        // Step until node 0 finalizes height 0.
        let mut finalized_step = None;
        for _ in 0..100 {
            net.step();
            if net.nodes[0].finalized_count() > 0 {
                finalized_step = Some(net.step);
                break;
            }
        }
        let finalized_step = finalized_step.expect("node 0 must finalize height 0");
        // At the moment of finalization the evidence has NOT
        // reached node 0: it acted on the quorum first.
        assert!(
            net.nodes[0].engine.evidence().is_empty(),
            "node 0 finalized at step {finalized_step} before seeing any evidence"
        );
        // The quorum node 0 acted on depended on the equivocator:
        // its precommit is in the finality proof.
        let fin = &net.nodes[0].finalized[0];
        assert!(
            fin.precommits.iter().any(|sv| sv.vote.voter == byzantine),
            "node 0's finality proof must include the equivocator's precommit"
        );
        // The other honest nodes saw the evidence in time and
        // stalled: excluding the equivocator leaves 400 < 401.
        for i in 1..4 {
            assert_eq!(
                net.nodes[i].finalized_count(),
                0,
                "honest node {i} must stall once it excludes the equivocator"
            );
            assert!(
                !net.nodes[i].engine.evidence().is_empty(),
                "honest node {i} must have recorded the evidence"
            );
        }
        // The delayed vote does reach node 0 eventually — but it
        // is too late in a second sense as well: node 0 has
        // already advanced past height 0, its vote tables are
        // cleared, and it can no longer build the evidence from
        // the single late vote (ADR-053). Its log stays empty
        // while the stalled nodes hold the evidence.
        for _ in 0..12 {
            net.step();
        }
        assert!(
            net.nodes[0].engine.evidence().is_empty(),
            "node 0 can never learn of the offense from the late vote alone"
        );
        assert_eq!(
            net.nodes[0].finalized_count(),
            1,
            "node 0 finalized height 0 once, before the evidence arrived"
        );
    }

    #[test]
    fn sim_evidence_priority_gossip_closes_race_under_random_delay() {
        // Q-15 / ADR-053: with random delays (0..3 steps) and the
        // priority lane ON, the conflicting precommit always
        // arrives in the step the precommit quorum could first
        // form, so the pre-scan excludes the equivocator and no
        // honest node finalizes on its votes. With the lane OFF,
        // the same scenario finalizes on at least one seed: the
        // evidence arrives after the quorum formed.
        //
        // The networks are built with the faults up front
        // (`with_faults`): the round timeout (8 + 2 * delay_max
        // steps) is derived from the delay range AT CONSTRUCTION.
        // Mutating `net.faults.delay_max` afterwards would leave
        // the timeout at 8 steps (the default range's), and rounds
        // would time out and churn before any quorum could form —
        // the race could never fire, and the with-priority stall
        // would be vacuous (no evidence seen at all). The
        // evidence-recorded assertion below pins the stall to the
        // exclusion: every honest node saw the double-sign in
        // time.
        //
        // Forty seeds: the no-priority race fires on roughly a
        // quarter of seeds, so 8 seeds left a ~10% chance of
        // seeing none, while 0/40 would be ~1e-5. A seed counts
        // as "race fired" when ANY honest node finalizes on the
        // equivocator's votes — `run_until_nodes_finalized`
        // reports that as `Stalled` with a non-empty
        // `finalized_by`, not as `Finalized` (which needs all
        // four).
        for seed in 0..40u64 {
            let mut net = q15_network_with_faults(
                seed,
                Faults {
                    delay_min: 0,
                    delay_max: 3,
                    evidence_priority: true,
                    ..Faults::default()
                },
            );
            let outcome = net.run_until_nodes_finalized(0, &[0, 1, 2, 3], 60);
            match &outcome {
                HeightOutcome::Stalled { finalized_by, .. } => {
                    assert!(
                        finalized_by.is_empty(),
                        "with priority gossip, seed {seed} must stall (no node finalizes on the equivocator's votes): {outcome:?}"
                    );
                }
                HeightOutcome::Finalized { .. } => {
                    panic!("with priority gossip, seed {seed} must stall: {outcome:?}")
                }
            }
            // The stall must be the exclusion biting, not round
            // churn: every honest node recorded the evidence.
            for i in 0..4 {
                assert!(
                    !net.nodes[i].engine.evidence().is_empty(),
                    "with priority gossip, seed {seed}: honest node {i} must have recorded the double-sign evidence"
                );
            }
        }
        let mut race_fired = 0;
        for seed in 0..40u64 {
            let mut net = q15_network_with_faults(
                seed,
                Faults {
                    delay_min: 0,
                    delay_max: 3,
                    evidence_priority: false,
                    ..Faults::default()
                },
            );
            let outcome = net.run_until_nodes_finalized(0, &[0, 1, 2, 3], 60);
            let fired = match &outcome {
                HeightOutcome::Finalized { .. } => true,
                HeightOutcome::Stalled { finalized_by, .. } => !finalized_by.is_empty(),
            };
            if fired {
                race_fired += 1;
            }
        }
        assert!(
            race_fired >= 1,
            "without priority gossip at least one seed must finalize on the equivocator's votes (the race is real)"
        );
    }

    #[test]
    fn sim_evidence_priority_delivers_next_step() {
        // Mechanism check (ADR-053): a conflicting vote broadcast
        // with the priority lane on is due the very next step,
        // regardless of the random delay range; with the lane off
        // the same seeded draw may delay it further (covered
        // end-to-end by the multi-seed test above).
        let mut net = SimNetwork::with_faults(
            &[(0x11, 100), (0x22, 100), (0x33, 100), (0x44, 100)],
            7,
            Faults {
                delay_min: 0,
                delay_max: 3,
                duplicate: false,
                drop_permille: 0,
                evidence_priority: true,
                adversarial_evidence_delay: None,
            },
        );
        // Node 3 double-votes a prevote directly through the
        // network: first the honest vote, then the conflicting
        // one. The second is evidence and must be due next step.
        let addr = net.nodes[3].address;
        let vote = Vote {
            voter: addr,
            height: 0,
            round: 0,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0x11; 32])),
        };
        let fake = Vote {
            block_hash: Some(Hash([0xEE; 32])),
            ..vote.clone()
        };
        let step = net.step;
        for v in [vote, fake] {
            let sv = SignedVote::sign(DEV_CHAIN_ID, v, &net.nodes[3].signing_key);
            net.broadcast(3, SimMessage::Vote(sv));
        }
        let evidence_due: Vec<u64> = net
            .pending
            .iter()
            .filter(|p| {
                matches!(&p.msg, SimMessage::Vote(sv) if sv.vote.block_hash == Some(Hash([0xEE; 32])))
            })
            .map(|p| p.deliver_at)
            .collect();
        assert_eq!(
            evidence_due,
            vec![step + 1; 3],
            "priority evidence must be due next step for every recipient"
        );
    }
}
