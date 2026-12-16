//! Regression tests for consensus findings C2 / C4 / C5 / C6 /
//! C8 (see `~/workspace/sicash-audit-2026-12-12/FINDINGS.md`).
//!
//! These began as PoC tests whose PASS meant "the bug
//! reproduces". They are now inverted: **PASS = the bug is
//! fixed**. Every assertion states the safe behaviour the fix
//! must produce (round jumps capped, wrong-height proofs
//! rejected, transition sets keep slashable stake admissible,
//! own votes never recast or overwritten, power sums saturate);
//! each test fails against the pre-fix code.
//!
//! Helpers mirror the unit-test harness in `engine.rs`
//! (`four_validator_state`, `build_block`, `signed_vote`) —
//! integration tests cannot reach those private helpers.
//! All engines here run in PoS mode (`transition_height =
//! Some(0)`) so no RandomX verifier is initialised.

use ed25519_dalek::SigningKey;
use sicash_consensus::engine::{
    verify_finality_proof, FinalityProofError, MAX_VALIDATED_ROUND_JUMP,
};
use sicash_consensus::transition::{initial_validator_set, validator_set_for_height};
use sicash_consensus::validator_set::ValidatorSet;
use sicash_consensus::vote::SignedVote;
use sicash_consensus::{
    verify_double_sign_evidence, votes_conflict, DoubleSignEvidence, Engine, Proposal,
    ProposalError, ProposalOutcome, Vote, VoteOutcome, VoteType,
};
use sicash_core::{
    Address, Amount, Block, BlockHeader, Genesis, Hash, State, ValidatorRecord, DEV_CHAIN_ID,
};

const NOW: u64 = 1_800_000_000;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn addr_of(seed: u8) -> Address {
    Address::from_pubkey(&key(seed).verifying_key().to_bytes())
}

/// Four funded, bonded validators (seeds 0x11..0x44), 100 stake
/// each, chain already transitioned to PoS at height 0.
fn four_validator_pos_state() -> (State, ValidatorSet, Vec<SigningKey>) {
    let mut genesis = Genesis::empty(DEV_CHAIN_ID);
    let mut keys = Vec::new();
    for seed in [0x11u8, 0x22, 0x33, 0x44] {
        let k = key(seed);
        let pk = k.verifying_key().to_bytes();
        genesis
            .initial_balances
            .insert(Address::from_pubkey(&pk), Amount(10_000));
        keys.push(k);
    }
    let mut state = genesis.into_state();
    for k in &keys {
        let pk = k.verifying_key().to_bytes();
        state
            .bond(&Address::from_pubkey(&pk), &pk, Amount(100))
            .unwrap();
    }
    state.transition_height = Some(0);
    let set = ValidatorSet::from_state(&state);
    (state, set, keys)
}

fn pubkey_of(keys: &[SigningKey], address: Address) -> [u8; 32] {
    keys.iter()
        .map(|k| k.verifying_key().to_bytes())
        .find(|pk| Address::from_pubkey(pk) == address)
        .expect("proposer must be one of the test keys")
}

fn key_of<'a>(keys: &'a [SigningKey], address: Address) -> &'a SigningKey {
    keys.iter()
        .find(|k| Address::from_pubkey(&k.verifying_key().to_bytes()) == address)
        .expect("address must be one of the test keys")
}

/// Valid empty PoS block for `height` from `state` (mirrors the
/// `build_block` helper in `engine.rs` tests).
fn build_block(
    state: &State,
    height: u64,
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
            prev_hash: Hash::zero(),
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

fn proposal(block: Block, round: u32, proposer: Address) -> Proposal {
    Proposal {
        height: block.header.height,
        round,
        proposer,
        block,
        evidence: vec![],
    }
}

fn signed_vote(
    signing_key: &SigningKey,
    height: u64,
    round: u32,
    vote_type: VoteType,
    hash: Option<Hash>,
) -> SignedVote {
    let vote = Vote {
        voter: Address::from_pubkey(&signing_key.verifying_key().to_bytes()),
        height,
        round,
        vote_type,
        block_hash: hash,
    };
    SignedVote::sign(DEV_CHAIN_ID, vote, signing_key)
}

fn double_sign_evidence(seed: u8, height: u64) -> DoubleSignEvidence {
    let k = key(seed);
    DoubleSignEvidence {
        first: signed_vote(&k, height, 0, VoteType::Prevote, Some(Hash([0xAB; 32]))),
        second: signed_vote(&k, height, 0, VoteType::Prevote, Some(Hash([0xCD; 32]))),
    }
}

// ---------------------------------------------------------------------
// C2 [High] Proposal round-jump cap — SUPERSEDED by ADR-124.
// C2 capped proposal jumps at the vote cap (64) to stop a
// proposer dragging engines to u32::MAX. Live Part K height
// 531 (2026-12-14) proved the cap itself is a liveness bug:
// after a cell replacement the restarted engines sat 149
// rounds behind the bootstrap, every fully valid proposal
// was rejected WrongRound, and the chain stalled 30+
// minutes. ADR-124: a proposal that passes full validation
// (designated proposer in PoS, evidence, block incl. PoW)
// may jump up to MAX_VALIDATED_ROUND_JUMP; the u32::MAX
// drag stays impossible (second test below, unchanged).
// `advance_round` at u32::MAX stays terminal-safe (pinned by
// the `advance_round_at_max_is_terminal_safe` unit test).
// ---------------------------------------------------------------------

#[test]
fn regression_adr124_validated_proposal_jumps_beyond_vote_cap() {
    let (state, set, keys) = four_validator_pos_state();
    // The Part K 531 shape: engine at round 0, peers 149
    // rounds ahead. A valid proposal from the designated
    // proposer at that round must be accepted and must move
    // the engine — under C2 it was rejected and the height
    // could never finalize.
    let jump_round = 149;
    let proposer = set
        .proposer_for(DEV_CHAIN_ID, 0, jump_round)
        .expect("non-empty set has a proposer");
    let honest = [0x11u8, 0x22, 0x33, 0x44]
        .into_iter()
        .map(addr_of)
        .find(|a| *a != proposer)
        .unwrap();
    let mut engine = Engine::new(DEV_CHAIN_ID, honest, 0, set.clone(), Hash::zero(), None, NOW);
    assert_eq!(engine.round(), 0);

    let block = build_block(&state, 0, proposer, pubkey_of(&keys, proposer), NOW);
    let outcome = engine.on_proposal(proposal(block, jump_round, proposer), &state);
    assert_eq!(outcome, ProposalOutcome::Accepted);
    assert_eq!(engine.round(), jump_round, "validated proposal jumps the gap");
    assert!(engine.has_proposal());

    // An INVALID far-round proposal (wrong proposer for the
    // round) is still rejected and does not move the engine:
    // validation, not distance, is the gate.
    let (state, set, keys) = four_validator_pos_state();
    let mut engine = Engine::new(DEV_CHAIN_ID, honest, 0, set.clone(), Hash::zero(), None, NOW);
    let designated = set.proposer_for(DEV_CHAIN_ID, 0, jump_round).unwrap();
    let impostor = [0x11u8, 0x22, 0x33, 0x44]
        .into_iter()
        .map(addr_of)
        .find(|a| *a != designated)
        .unwrap();
    let block = build_block(&state, 0, impostor, pubkey_of(&keys, impostor), NOW);
    let outcome = engine.on_proposal(proposal(block, jump_round, impostor), &state);
    assert!(matches!(
        outcome,
        ProposalOutcome::Rejected(ProposalError::WrongProposer { .. })
    ));
    assert_eq!(engine.round(), 0, "invalid far proposal must not jump");

    // Beyond the validated ceiling the proposal is rejected
    // WrongRound before validation (the u32::MAX drag guard).
    let beyond = MAX_VALIDATED_ROUND_JUMP + 1;
    let proposer = set.proposer_for(DEV_CHAIN_ID, 0, beyond).unwrap();
    let block = build_block(&state, 0, proposer, pubkey_of(&keys, proposer), NOW);
    let outcome = engine.on_proposal(proposal(block, beyond, proposer), &state);
    assert_eq!(
        outcome,
        ProposalOutcome::Rejected(ProposalError::WrongRound {
            expected: 0,
            got: beyond,
        })
    );
    assert_eq!(engine.round(), 0);
}

#[test]
fn regression_c2_proposal_jump_to_max_rejected_no_self_double_sign() {
    let (state, set, keys) = four_validator_pos_state();
    // The attacker is whoever the public roulette designates at
    // round u32::MAX (offline search is cheap: the seed is
    // public). The honest victim is any other validator.
    let attacker = set
        .proposer_for(DEV_CHAIN_ID, 0, u32::MAX)
        .expect("non-empty set has a proposer");
    let honest = [0x11u8, 0x22, 0x33, 0x44]
        .into_iter()
        .map(addr_of)
        .find(|a| *a != attacker)
        .unwrap();
    let mut engine = Engine::new(DEV_CHAIN_ID, honest, 0, set, Hash::zero(), None, NOW);

    // 1. Attacker proposes a valid block at round u32::MAX:
    //    rejected by the cap, engine stays at round 0.
    let block_a = build_block(&state, 0, attacker, pubkey_of(&keys, attacker), NOW);
    let outcome = engine.on_proposal(proposal(block_a, u32::MAX, attacker), &state);
    assert_eq!(
        outcome,
        ProposalOutcome::Rejected(ProposalError::WrongRound {
            expected: 0,
            got: u32::MAX,
        })
    );
    assert_eq!(engine.round(), 0);

    // 2. Normal round-0 flow: honest prevotes the round-0 block.
    let proposer0 = engine.proposer_for(0).unwrap();
    let block0 = build_block(&state, 0, proposer0, pubkey_of(&keys, proposer0), NOW);
    let hash0 = block0.hash();
    assert_eq!(
        engine.on_proposal(proposal(block0, 0, proposer0), &state),
        ProposalOutcome::Accepted
    );
    let vote1 = engine.take_prevote().expect("honest prevotes round 0");
    assert_eq!(vote1.round, 0);
    assert_eq!(vote1.block_hash, Some(hash0));

    // 3. Timeout advances to round 1 (not stuck), and the
    //    round-1 prevote is for round 1 — the two prevotes can
    //    never conflict at the same (height, round, type).
    engine.advance_round();
    assert_eq!(engine.round(), 1);
    let proposer1 = engine.proposer_for(1).unwrap();
    let block1 = build_block(&state, 0, proposer1, pubkey_of(&keys, proposer1), NOW + 1);
    assert_eq!(
        engine.on_proposal(proposal(block1, 1, proposer1), &state),
        ProposalOutcome::Accepted
    );
    let vote2 = engine.take_prevote().expect("honest prevotes round 1");
    assert_eq!(vote2.round, 1);
    assert!(
        !votes_conflict(&vote1, &vote2),
        "prevotes in different rounds never conflict"
    );
    let honest_key = key_of(&keys, honest);
    let signed1 = SignedVote::sign(DEV_CHAIN_ID, vote1, honest_key);
    let signed2 = SignedVote::sign(DEV_CHAIN_ID, vote2, honest_key);
    assert!(
        verify_double_sign_evidence(DEV_CHAIN_ID, &signed1, &signed2).is_err(),
        "no slashable evidence can be manufactured from capped rounds"
    );
}

// ---------------------------------------------------------------------
// C4 [Medium-High] Finality proofs bind the block height, and
// `adopt_finalized` verifies the proof itself.
// ---------------------------------------------------------------------

#[test]
fn regression_c4_finality_proof_rejects_wrong_height_precommits() {
    let (state, set, keys) = four_validator_pos_state();
    let proposer = set.proposer_for(DEV_CHAIN_ID, 0, 0).unwrap();
    let block = build_block(&state, 0, proposer, pubkey_of(&keys, proposer), NOW);
    assert_eq!(block.header.height, 0);

    // Quorum (3 of 4 x 100 stake) precommits — but signed at
    // height 7, not at the block's height 0.
    let wrong_height = 7u64;
    let precommits: Vec<SignedVote> = keys[..3]
        .iter()
        .map(|k| {
            signed_vote(
                k,
                wrong_height,
                0,
                VoteType::Precommit,
                Some(block.hash()),
            )
        })
        .collect();

    let result = verify_finality_proof(DEV_CHAIN_ID, &set, &block, &precommits);
    assert_eq!(
        result,
        Err(FinalityProofError::WrongHeight {
            expected: 0,
            got: wrong_height,
        })
    );

    // Control: the same quorum signed at the block's height
    // verifies.
    let good: Vec<SignedVote> = keys[..3]
        .iter()
        .map(|k| signed_vote(k, 0, 0, VoteType::Precommit, Some(block.hash())))
        .collect();
    assert!(verify_finality_proof(DEV_CHAIN_ID, &set, &block, &good).is_ok());
}

#[test]
fn regression_c4_adopt_finalized_rejects_empty_proof() {
    let (state, set, keys) = four_validator_pos_state();
    let proposer = set.proposer_for(DEV_CHAIN_ID, 0, 0).unwrap();
    let block = build_block(&state, 0, proposer, pubkey_of(&keys, proposer), NOW);

    let me = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);

    // Empty proof: adoption verifies the proof itself and
    // rejects; nothing is marked finalized.
    let result = engine.adopt_finalized(&block, &state, vec![], &[]);
    assert!(
        matches!(result, Err(ProposalError::BadFinalityProof(_))),
        "empty proof must be rejected: {result:?}"
    );
    assert!(engine.finalized().is_none());

    // Wrong-height quorum proof: also rejected by adoption.
    let wrong_height_proof: Vec<SignedVote> = keys[..3]
        .iter()
        .map(|k| signed_vote(k, 7, 0, VoteType::Precommit, Some(block.hash())))
        .collect();
    let result = engine.adopt_finalized(&block, &state, wrong_height_proof, &[]);
    assert!(
        matches!(
            result,
            Err(ProposalError::BadFinalityProof(
                FinalityProofError::WrongHeight { .. }
            ))
        ),
        "wrong-height proof must be rejected: {result:?}"
    );
    assert!(engine.finalized().is_none());

    // Control: a real quorum proof at the block's height
    // adopts cleanly.
    let good_proof: Vec<SignedVote> = keys[..3]
        .iter()
        .map(|k| signed_vote(k, 0, 0, VoteType::Precommit, Some(block.hash())))
        .collect();
    assert!(engine
        .adopt_finalized(&block, &state, good_proof, &[])
        .is_ok());
    let finalized = engine.finalized().expect("block marked finalized");
    assert_eq!(finalized.block.hash(), block.hash());
    assert_eq!(finalized.precommits.len(), 3);
}

// ---------------------------------------------------------------------
// C5 [Medium] Capped/transition sets carry the unbonding map,
// the locked-bonded set, and the real epoch; evidence
// admissibility follows stake still locked, not capped-set
// membership.
// ---------------------------------------------------------------------

#[test]
fn regression_c5_transition_set_keeps_unbonding_evidence_admissible() {
    let (mut state, _set, _keys) = four_validator_pos_state();
    let victim = addr_of(0x22);

    // Victim double-signed, then fully unbonded: 100 stake locked
    // until epoch 2, evidence window runs to epoch 4 (ADR-027).
    state.unbond(&victim, Amount(100)).unwrap();
    for epoch in 1..=3u64 {
        state.advance_epoch(epoch, epoch * 100).unwrap();
    }
    assert_eq!(state.current_epoch, 3);
    let record = state.validators.get(&victim).unwrap();
    assert_eq!(record.unbonding_stake, Amount(100), "stake still locked");
    assert_eq!(record.unbonding_complete_epoch, Some(2));

    // The capped transition set now carries the victim's
    // unbonding entry and the real epoch, so evidence inside
    // the ADR-027 window stays admissible.
    let capped = validator_set_for_height(&state, 10);
    assert!(
        capped.unbonding.contains_key(&victim),
        "unbonding entry must survive the transition"
    );
    assert_eq!(capped.epoch, 3, "capped set carries the real epoch");
    assert!(
        capped.evidence_admissible(&victim),
        "evidence inside the ADR-027 window must be admissible"
    );

    // At the engine surface a proposer uses, the evidence is
    // actionable under the capped set.
    let evidence = double_sign_evidence(0x22, 0);
    let me = addr_of(0x11);
    let capped_engine = Engine::new(DEV_CHAIN_ID, me, 0, capped, Hash::zero(), None, NOW);
    assert!(capped_engine.evidence_actionable(&evidence));

    // The real epoch also closes the window on time: at epoch 5
    // (past complete_epoch 2 + window 2) the same evidence is
    // inadmissible under the capped set. (With the old
    // hard-coded epoch 0 it would have stayed admissible
    // forever.)
    for epoch in 4..=5u64 {
        state.advance_epoch(epoch, epoch * 100).unwrap();
    }
    let capped_late = validator_set_for_height(&state, 10);
    assert_eq!(capped_late.epoch, 5);
    assert!(
        !capped_late.evidence_admissible(&victim),
        "evidence window must close at the real epoch"
    );
}

#[test]
fn regression_c5_cap_evicted_bonded_validator_evidence_admissible() {
    // 101 bonded validators; the smallest staker is evicted
    // from the capped voting set but its bonded stake is still
    // locked and slashable, so evidence against it (e.g. signed
    // while it was still in the top-100) stays admissible.
    let mut records: Vec<ValidatorRecord> = Vec::new();
    for i in 0..101u32 {
        let mut bytes = [0u8; 32];
        bytes[..4].copy_from_slice(&i.to_be_bytes());
        let mut record = ValidatorRecord::new(Address(bytes), [0u8; 32], 0);
        record.bonded_stake = Amount((101 - i) as u128);
        records.push(record);
    }
    let victim = records[100].address;
    assert_eq!(records[100].bonded_stake, Amount(1));

    let capped = initial_validator_set(&records, 3);
    assert_eq!(capped.validators.len(), 100);
    assert!(!capped.contains(&victim), "cap evicts voting membership");
    assert!(
        capped.bonded_locked.contains(&victim),
        "locked bonded stake is tracked beyond the cap"
    );
    assert!(
        capped.evidence_admissible(&victim),
        "cap-evicted bonded validator remains slashable"
    );
    assert_eq!(capped.epoch, 3, "capped set carries the real epoch");
}

// ---------------------------------------------------------------------
// C6 [Medium] Own-vote guard: a vote this node already signed
// (observed via gossip after a restart, or held in the tally)
// blocks any recast, restores the implied lock, and can never
// be overwritten by `record_own_signed_vote`.
// ---------------------------------------------------------------------

#[test]
fn regression_c6_own_vote_via_gossip_blocks_recast() {
    let (state, set, keys) = four_validator_pos_state();
    let me = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);

    // A valid round-0 proposal for block B is held.
    let proposer = engine.proposer_for(0).unwrap();
    let block_b = build_block(&state, 0, proposer, pubkey_of(&keys, proposer), NOW);
    let hash_b = block_b.hash();
    assert_eq!(
        engine.on_proposal(proposal(block_b, 0, proposer), &state),
        ProposalOutcome::Accepted
    );

    // This node's own prevote for a DIFFERENT hash arrives via
    // gossip (signed before a restart; the RAM flag was lost).
    let hash_a = Hash([0xAB; 32]);
    assert_ne!(hash_a, hash_b);
    let own = signed_vote(&keys[0], 0, 0, VoteType::Prevote, Some(hash_a));
    assert_eq!(engine.on_vote(own), VoteOutcome::Accepted);

    // The engine must not cast a second prevote for block B.
    assert!(
        engine.take_prevote().is_none(),
        "own prevote already signed this round: no recast"
    );
    assert!(engine.prevote_timeout().is_none());
    let held = engine
        .held_vote(&me, 0, 0, VoteType::Prevote)
        .expect("own prevote held");
    assert_eq!(held.vote.block_hash, Some(hash_a));
}

#[test]
fn regression_c6_own_precommit_restores_lock() {
    let (state, set, keys) = four_validator_pos_state();
    let me = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);

    let proposer = engine.proposer_for(0).unwrap();
    let block = build_block(&state, 0, proposer, pubkey_of(&keys, proposer), NOW);
    let hash = block.hash();
    assert_eq!(
        engine.on_proposal(proposal(block, 0, proposer), &state),
        ProposalOutcome::Accepted
    );

    // Own precommit for the block arrives via gossip (the node
    // locked on it before restarting).
    let own = signed_vote(&keys[0], 0, 0, VoteType::Precommit, Some(hash));
    assert_eq!(engine.on_vote(own), VoteOutcome::Accepted);
    assert!(
        engine.take_precommit().is_none(),
        "own precommit already signed this round: no recast"
    );

    // Next round, with no proposal held, the restored lock
    // makes the node prevote its locked value.
    engine.advance_round();
    let vote = engine.take_prevote().expect("locked prevote");
    assert_eq!(vote.round, 1);
    assert_eq!(vote.block_hash, Some(hash));
}

#[test]
fn regression_c6_record_own_signed_vote_refuses_conflicting_overwrite() {
    let (state, set, keys) = four_validator_pos_state();
    let me = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);

    let proposer = engine.proposer_for(0).unwrap();
    let block_b = build_block(&state, 0, proposer, pubkey_of(&keys, proposer), NOW);
    let hash_b = block_b.hash();
    assert_eq!(
        engine.on_proposal(proposal(block_b, 0, proposer), &state),
        ProposalOutcome::Accepted
    );
    let cast = engine.take_prevote().expect("prevote cast");
    assert_eq!(cast.block_hash, Some(hash_b));
    let signed_b = SignedVote::sign(DEV_CHAIN_ID, cast, &keys[0]);
    engine.record_own_signed_vote(signed_b.clone());
    let held = engine.held_vote(&me, 0, 0, VoteType::Prevote).unwrap();
    assert_eq!(held.vote.block_hash, Some(hash_b));
    assert_eq!(held.signature, signed_b.signature, "placeholder repaired");

    // A conflicting own signed vote for the same (height,
    // round, type) is refused: the first vote stands.
    let hash_a = Hash([0xAB; 32]);
    let conflicting = signed_vote(&keys[0], 0, 0, VoteType::Prevote, Some(hash_a));
    engine.record_own_signed_vote(conflicting);
    let held = engine.held_vote(&me, 0, 0, VoteType::Prevote).unwrap();
    assert_eq!(
        held.vote.block_hash,
        Some(hash_b),
        "conflicting overwrite must be refused"
    );

    // A foreign voter's signed vote is refused too: this API
    // only repairs this node's own votes.
    let foreign = signed_vote(&keys[1], 0, 0, VoteType::Prevote, Some(hash_a));
    let foreign_addr = addr_of(0x22);
    engine.record_own_signed_vote(foreign);
    assert!(
        engine.held_vote(&foreign_addr, 0, 0, VoteType::Prevote).is_none(),
        "foreign vote must not enter the tally through the own-vote API"
    );

    // An unverifiable own vote (tampered after signing) is
    // refused.
    let mut tampered = signed_b.clone();
    tampered.vote.block_hash = Some(hash_a);
    engine.record_own_signed_vote(tampered);
    let held = engine.held_vote(&me, 0, 0, VoteType::Prevote).unwrap();
    assert_eq!(held.vote.block_hash, Some(hash_b));
}

// ---------------------------------------------------------------------
// C8 [Low] Power sums saturate instead of panicking (debug) or
// wrapping (release).
// ---------------------------------------------------------------------

#[test]
fn regression_c8_total_power_saturates() {
    let big = u128::MAX / 2 + 1;
    let mut records: Vec<ValidatorRecord> = Vec::new();
    for i in 0..2u32 {
        let mut bytes = [0u8; 32];
        bytes[..4].copy_from_slice(&i.to_be_bytes());
        let mut record = ValidatorRecord::new(Address(bytes), [0u8; 32], 0);
        record.bonded_stake = Amount(big);
        records.push(record);
    }
    let set = ValidatorSet::from_records_at(&records, 0);
    assert_eq!(set.total_power(), u128::MAX);
    assert!(set.proposer_for(DEV_CHAIN_ID, 0, 0).is_some());
}

// ---------------------------------------------------------------------
// ADR-125 Valid value: a polka'd block survives a burned
// precommit. Live Part K height 891 (2026-12-15): rounds
// 116/119/121 polka'd block 5a63..ad50, but the bootstrap's
// precommit was burned on nil by `precommit_timeout` before
// the polka was visible in its tally, so it never locked;
// with no validValue (ADR-014 deferred it) its prevote
// consulted only the current round's slot, and running a
// round ahead it cast timeout nils against the locked
// majority for 118 rounds. The fix records the polka'd
// (hash, round) from the local tally and prevotes it in
// later rounds. This test uses only the public API and
// fails against the pre-fix engine (the round-1 prevote is
// `None` — the node waits, then nils on timeout).
// ---------------------------------------------------------------------

#[test]
fn regression_adr125_valid_value_survives_burned_precommit() {
    let (state, set, keys) = four_validator_pos_state();
    let me = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);
    let proposer0 = engine.proposer_for(0).unwrap();
    let block_x = build_block(&state, 0, proposer0, pubkey_of(&keys, proposer0), NOW);
    let hash_x = block_x.hash();
    assert_eq!(
        engine.on_proposal(proposal(block_x, 0, proposer0), &state),
        ProposalOutcome::Accepted
    );
    // Own prevote for X; the precommit timeout burns the
    // round's precommit on nil before the polka is visible.
    let mine = engine.take_prevote().expect("node prevotes its proposal");
    assert_eq!(mine.block_hash, Some(hash_x));
    let burned = engine
        .precommit_timeout()
        .expect("timeout burns the precommit");
    assert_eq!(burned.block_hash, None);
    // The polka for X forms; the one-shot precommit is spent,
    // so no lock and no finality this round.
    for k in &keys[1..] {
        let sv = signed_vote(k, 0, 0, VoteType::Prevote, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    }
    assert_eq!(engine.prevote_polka(0), Some(Some(hash_x)));
    assert!(engine.take_precommit().is_none());
    assert!(engine.finalized().is_none());
    // Round 1, slot empty: the valid value is prevoted.
    // Pre-fix the engine waits here (`None`) and the height
    // splits exactly as it did live.
    engine.advance_round();
    assert!(!engine.has_proposal());
    let prevote = engine
        .take_prevote()
        .expect("valid value prevoted after the burned precommit");
    assert_eq!(prevote.block_hash, Some(hash_x));
    // The round-1 polka precommits X and finalizes it.
    for k in &keys[1..] {
        let sv = signed_vote(k, 0, 1, VoteType::Prevote, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    }
    let pre = engine
        .take_precommit()
        .expect("node precommits on the round-1 polka");
    assert_eq!(pre.block_hash, Some(hash_x));
    for k in &keys[1..3] {
        let sv = signed_vote(k, 0, 1, VoteType::Precommit, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    }
    let fin = engine.finalized().expect("height finalizes on X");
    assert_eq!(fin.block.hash(), hash_x);

    // No-body guard: a polka for a hash whose proposal this
    // node never received is never prevoted — the valid
    // value is a tally record, and only a locally validated
    // body may be prevoted.
    let (state, set, keys) = four_validator_pos_state();
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);
    let proposer0 = engine.proposer_for(0).unwrap();
    let unseen = build_block(&state, 0, proposer0, pubkey_of(&keys, proposer0), NOW);
    let unseen_hash = unseen.hash();
    engine
        .precommit_timeout()
        .expect("timeout burns the precommit");
    for k in &keys[1..] {
        let sv = signed_vote(k, 0, 0, VoteType::Prevote, Some(unseen_hash));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    }
    assert_eq!(engine.prevote_polka(0), Some(Some(unseen_hash)));
    engine.advance_round();
    assert!(
        engine.take_prevote().is_none(),
        "a hash known only from the tally is not prevoted"
    );
    let timeout = engine.prevote_timeout().expect("timeout prevote");
    assert_eq!(timeout.block_hash, None);
}

// ---------------------------------------------------------------------
// ADR-127: valid-value observation asymmetry (live Part K
// height 1864, 2026-12-15). ADR-125 records the valid value
// from the node's local prevote tally, but a node running
// AHEAD in rounds rejected the slower validators' prevotes
// as WrongRound, so its tally never showed the polka they
// formed (trio 5780 locked on the block; the ahead node
// nil-prevoted against them for 194 rounds until a watchdog
// restart). ADR-127 retains past-round prevote evidence
// within a 64-round window (and validates+caches past-round
// proposal bodies), so the polka is recorded with its true
// round no matter when its votes arrive.
// ---------------------------------------------------------------------

/// Five PoS validators at the height-1864 stakes: total
/// 13320, quorum 8881. keys[0] (3520) is the ahead node;
/// the trio keys[2..] (5780) plus keys[1] (4020) polka
/// without it.
fn incident_1864_pos_state() -> (State, ValidatorSet, Vec<SigningKey>) {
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
    state.transition_height = Some(0);
    let set = ValidatorSet::from_state(&state);
    (state, set, keys)
}

#[test]
fn regression_adr127_past_round_polka_evidence_recovers_ahead_node() {
    let (state, set, keys) = incident_1864_pos_state();
    let me = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);
    let proposer5 = engine.proposer_for(5).unwrap();
    let block_x = build_block(&state, 0, proposer5, pubkey_of(&keys, proposer5), NOW);
    let hash_x = block_x.hash();
    // This node races ahead to round 8 on timeout nils;
    // X's round-5 proposal and the round-5 prevotes that
    // polka'd it are still in flight.
    for _ in 0..5 {
        engine.advance_round();
    }
    for _ in 0..3 {
        let t = engine.prevote_timeout().expect("timeout prevote");
        assert_eq!(t.block_hash, None);
        engine.advance_round();
    }
    assert_eq!(engine.round(), 8);
    assert_eq!(engine.valid_value(), None);
    // The late round-5 proposal is validated and cached
    // (outcome stays WrongRound; the slot is untouched).
    let outcome = engine.on_proposal(proposal(block_x, 5, proposer5), &state);
    assert!(matches!(
        outcome,
        ProposalOutcome::Rejected(ProposalError::WrongRound {
            expected: 8,
            got: 5
        })
    ));
    assert!(!engine.has_proposal());
    // The late round-5 prevotes complete the polka
    // locally (4020 + 5780 = 9800 >= 8881). Pre-fix every
    // one is rejected WrongRound and the valid value is
    // never recorded — the 1864 stall.
    for k in &keys[1..] {
        let sv = signed_vote(k, 0, 5, VoteType::Prevote, Some(hash_x));
        assert_eq!(
            engine.on_vote(sv),
            VoteOutcome::Accepted,
            "past-round prevote admitted as evidence"
        );
    }
    assert_eq!(engine.prevote_polka(5), Some(Some(hash_x)));
    assert_eq!(engine.valid_value(), Some((hash_x, 5)));
    assert_eq!(engine.prevotable_valid_value(), Some(hash_x));
    // The node prevotes X, the trio joins (3520 + 5780 =
    // 9300 >= 8881), and the height finalizes — no
    // restart.
    let prevote = engine
        .take_prevote()
        .expect("ahead node prevotes the past-round valid value");
    assert_eq!(prevote.block_hash, Some(hash_x));
    for k in &keys[2..] {
        let sv = signed_vote(k, 0, 8, VoteType::Prevote, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    }
    let pre = engine
        .take_precommit()
        .expect("node precommits on the round-8 polka");
    assert_eq!(pre.block_hash, Some(hash_x));
    for k in &keys[2..] {
        let sv = signed_vote(k, 0, 8, VoteType::Precommit, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    }
    let fin = engine.finalized().expect("height finalizes on X");
    assert_eq!(fin.block.hash(), hash_x);

    // Window bound: evidence older than 64 rounds behind
    // the current round is still rejected, and past-round
    // precommits are never admitted.
    let (state, set, keys) = incident_1864_pos_state();
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set, Hash::zero(), None, NOW);
    let proposer36 = engine.proposer_for(36).unwrap();
    let block_x = build_block(&state, 0, proposer36, pubkey_of(&keys, proposer36), NOW);
    let hash_x = block_x.hash();
    for _ in 0..100 {
        engine.advance_round();
    }
    let sv = signed_vote(&keys[2], 0, 35, VoteType::Prevote, Some(hash_x));
    assert!(matches!(
        engine.on_vote(sv),
        VoteOutcome::Rejected(sicash_consensus::VoteRejectReason::WrongRound {
            expected: 100,
            got: 35
        })
    ));
    let sv = signed_vote(&keys[2], 0, 36, VoteType::Precommit, Some(hash_x));
    assert!(matches!(
        engine.on_vote(sv),
        VoteOutcome::Rejected(sicash_consensus::VoteRejectReason::WrongRound { .. })
    ));
    let sv = signed_vote(&keys[2], 0, 36, VoteType::Prevote, Some(hash_x));
    assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    let outcome = engine.on_proposal(proposal(block_x, 35, proposer36), &state);
    assert!(matches!(
        outcome,
        ProposalOutcome::Rejected(ProposalError::WrongRound { .. })
    ));
    assert_eq!(engine.valid_value(), None);
}

// ---------------------------------------------------------------------
// ADR-128: peer-connect catch-up gossip (live Part K height
// 2421, 2026-12-16). Gossip was fire-and-forget: a restarted
// trio resumed ~140 rounds behind the bootstrap — beyond
// ADR-127's 64-round evidence window — and the bootstrap's
// retained block was never re-gossiped to the reconnected
// peers, so ADR-124's validated-proposal jump never
// triggered and realignment took minutes of round-by-round
// drift. ADR-128 sends a newly connected peer a bounded
// catch-up bundle (held proposals, re-rounded variants, own
// current-round votes); the receiver validates every
// message through the ordinary paths. These tests pin the
// engine-side bundle contents and the receiver behaviour
// the bundle relies on; the node-side send-on-connect path
// is covered in `sicash-node` tests.
// ---------------------------------------------------------------------

/// Build the ADR-128 bundle the way the node does
/// (`RealNode::catch_up_messages`): held proposals as
/// originally received, then a re-rounded variant of each
/// earlier-round body at the sender's current round, then
/// the sender's own current-round votes. Returns
/// (proposals in send order, votes).
fn catch_up_bundle(sender: &Engine) -> (Vec<Proposal>, Vec<SignedVote>) {
    let held = sender.catch_up_proposals();
    let mut proposals: Vec<Proposal> = held.clone();
    for p in &held {
        if p.round < sender.round() {
            proposals.push(Proposal {
                height: sender.height(),
                round: sender.round(),
                proposer: sender_proposer_of(sender),
                block: p.block.clone(),
                evidence: vec![],
            });
        }
    }
    (proposals, sender.catch_up_votes())
}

/// The sender's own address, recovered from its catch-up
/// votes when present (the engine exposes no address
/// getter; the node builds re-rounded variants with its
/// own address directly).
fn sender_proposer_of(sender: &Engine) -> Address {
    sender
        .catch_up_votes()
        .first()
        .map(|sv| sv.vote.voter)
        .expect("sender must have cast a current-round vote for the bundle")
}

#[test]
fn regression_adr128_catch_up_realigns_drifted_peer() {
    // Height-2421 shape at engine level: sender A (keys[0],
    // 3520) is locked on X at round ~240; restarted peer B
    // (keys[2], 2050) resumed at round 98 with no proposal.
    // The round gap (142) exceeds both ADR-127's evidence
    // window and the vote-buffer cap, so without catch-up
    // B can only drift. With the bundle, B jumps on the
    // validated re-rounded proposal, prevotes X, and the
    // height finalizes.
    let (state, set, keys) = incident_1864_pos_state();
    let a_addr = addr_of(0x11);
    let b_addr = addr_of(0x33);
    let mut a = Engine::new(DEV_CHAIN_ID, a_addr, 0, set.clone(), Hash::zero(), None, NOW);
    let mut b = Engine::new(DEV_CHAIN_ID, b_addr, 0, set, Hash::zero(), None, NOW);

    // Round 5: X is proposed; A and the trio polka it and A
    // locks (3520 + 5780 = 9300 >= 8881; the 4020 validator
    // stays silent so no precommit quorum forms).
    let proposer5 = a.proposer_for(5).unwrap();
    let block_x = build_block(&state, 0, proposer5, pubkey_of(&keys, proposer5), NOW);
    let hash_x = block_x.hash();
    for _ in 0..5 {
        a.advance_round();
    }
    assert_eq!(
        a.on_proposal(proposal(block_x.clone(), 5, proposer5), &state),
        ProposalOutcome::Accepted
    );
    let a_prevote = a.take_prevote().expect("A prevotes X");
    assert_eq!(a_prevote.block_hash, Some(hash_x));
    for k in &keys[2..] {
        let sv = signed_vote(k, 0, 5, VoteType::Prevote, Some(hash_x));
        assert_eq!(a.on_vote(sv), VoteOutcome::Accepted);
    }
    assert_eq!(a.prevote_polka(5), Some(Some(hash_x)));
    let a_precommit = a.take_precommit().expect("A precommits on the polka");
    assert_eq!(a_precommit.block_hash, Some(hash_x));
    assert_eq!(a.locked_block().map(|bl| bl.hash()), Some(hash_x));

    // A drifts ahead to the first round >= 240 where A is
    // the designated proposer (PoS: the re-rounded catch-up
    // variant must pass the designated-proposer check; in
    // PoW mode any proposer passes, covered node-side).
    let mut target_round = 240;
    while a.proposer_for(target_round) != Some(a_addr) {
        target_round += 1;
    }
    while a.round() < target_round {
        a.advance_round();
    }
    let a_prevote = a.take_prevote().expect("locked A prevotes X");
    assert_eq!(a_prevote.block_hash, Some(hash_x));
    // A's own prevote is recorded unsigned by the engine;
    // the node signs and records it (record_own_signed_vote)
    // before broadcast — mirror that so the bundle carries
    // the signed vote.
    a.record_own_signed_vote(SignedVote::sign(
        DEV_CHAIN_ID,
        a_prevote,
        key_of(&keys, a_addr),
    ));

    // B resumed at round 98 (ADR-124 resume), holding
    // nothing: its timeout prevote is nil and X's round-5
    // votes are beyond every window it has.
    for _ in 0..98 {
        b.advance_round();
    }
    assert_eq!(b.round(), 98);
    assert_eq!(b.valid_value(), None);
    assert!(!b.has_proposal());

    // Bundle contents: exactly the held X proposal (lock
    // and valid value deduplicate to one body), its
    // re-rounded variant at A's round, and A's signed
    // current-round prevote. Bounded, current height only.
    let (proposals, votes) = catch_up_bundle(&a);
    assert_eq!(a.catch_up_proposals().len(), 1);
    assert_eq!(proposals.len(), 2, "original + re-rounded variant");
    assert_eq!(proposals[0].round, 5);
    assert_eq!(proposals[1].round, target_round);
    assert!(proposals.iter().all(|p| p.height == 0 && p.block.hash() == hash_x));
    assert_eq!(votes.len(), 1);
    assert_eq!(votes[0].vote.voter, a_addr);
    assert_eq!(votes[0].vote.round, target_round);
    assert_eq!(votes[0].vote.block_hash, Some(hash_x));

    // B receives the bundle in send order. The original
    // (round 5) is outside B's ADR-127 window (98 - 5 = 93
    // > 64): rejected, nothing cached — the pre-ADR-128
    // dead end. The re-rounded variant jumps B straight to
    // A's round through full validation (ADR-124).
    let outcome = b.on_proposal(proposals[0].clone(), &state);
    assert!(matches!(
        outcome,
        ProposalOutcome::Rejected(ProposalError::WrongRound { .. })
    ));
    assert_eq!(b.round(), 98, "original alone cannot realign B");
    assert_eq!(
        b.on_proposal(proposals[1].clone(), &state),
        ProposalOutcome::Accepted
    );
    assert_eq!(b.round(), target_round, "validated proposal jumps B");
    assert!(b.has_proposal());

    // A's catch-up prevote now tallies as a current-round
    // vote; B prevotes X from the slot; the trio joins and
    // the height finalizes — seconds, not minutes of drift.
    assert_eq!(b.on_vote(votes[0].clone()), VoteOutcome::Accepted);
    let b_prevote = b.take_prevote().expect("B prevotes X after catch-up");
    assert_eq!(b_prevote.block_hash, Some(hash_x));
    for k in &keys[3..] {
        let sv = signed_vote(k, 0, target_round, VoteType::Prevote, Some(hash_x));
        assert_eq!(b.on_vote(sv), VoteOutcome::Accepted);
    }
    assert_eq!(b.prevote_polka(target_round), Some(Some(hash_x)));
    let b_precommit = b.take_precommit().expect("B precommits on the polka");
    assert_eq!(b_precommit.block_hash, Some(hash_x));
    for k in [&keys[0], &keys[3], &keys[4]] {
        let sv = signed_vote(k, 0, target_round, VoteType::Precommit, Some(hash_x));
        assert_eq!(b.on_vote(sv), VoteOutcome::Accepted);
    }
    let fin = b.finalized().expect("height finalizes on X after catch-up");
    assert_eq!(fin.block.hash(), hash_x);
}

#[test]
fn adr128_catch_up_invalid_proposal_never_jumps_or_prevotes() {
    // Safety twin: catch-up changes delivery timing, never
    // acceptance. A re-rounded variant from a
    // non-designated proposer (PoS) is rejected by the same
    // validation a live proposal faces — no jump, no slot,
    // no prevote for the block.
    let (state, set, keys) = incident_1864_pos_state();
    let b_addr = addr_of(0x33);
    let mut b = Engine::new(DEV_CHAIN_ID, b_addr, 0, set, Hash::zero(), None, NOW);
    for _ in 0..98 {
        b.advance_round();
    }
    let proposer5 = b.proposer_for(5).unwrap();
    let block_x = build_block(&state, 0, proposer5, pubkey_of(&keys, proposer5), NOW);
    let hash_x = block_x.hash();
    // Round 240 re-rounded by keys[1], who is not the
    // designated proposer of that round (pick a round
    // where that holds).
    let mut round = 240;
    while b.proposer_for(round) == Some(addr_of(0x22)) {
        round += 1;
    }
    let forged = Proposal {
        height: 0,
        round,
        proposer: addr_of(0x22),
        block: block_x,
        evidence: vec![],
    };
    let outcome = b.on_proposal(forged, &state);
    assert!(
        matches!(outcome, ProposalOutcome::Rejected(_)),
        "non-designated catch-up proposal must be rejected, got {outcome:?}"
    );
    assert_eq!(b.round(), 98, "invalid catch-up proposal must not jump B");
    assert!(!b.has_proposal());
    assert_eq!(b.valid_value(), None);
    let timeout = b.prevote_timeout().expect("timeout prevote");
    assert_eq!(timeout.block_hash, None, "B never prevotes the forged block");
    let _ = hash_x;
}

#[test]
fn adr128_catch_up_equivocating_votes_are_excluded() {
    // Safety twin: catch-up votes go through on_vote like
    // any gossip vote. A peer whose bundle carries two
    // conflicting prevotes for one round produces
    // double-sign evidence and its power is excluded from
    // the tally — catch-up is not a laundering path.
    let (state, set, keys) = incident_1864_pos_state();
    let b_addr = addr_of(0x33);
    let mut b = Engine::new(DEV_CHAIN_ID, b_addr, 0, set, Hash::zero(), None, NOW);
    let proposer0 = b.proposer_for(0).unwrap();
    let block_x = build_block(&state, 0, proposer0, pubkey_of(&keys, proposer0), NOW);
    let hash_x = block_x.hash();
    let hash_y = Hash([0x99; 32]);
    // keys[1] (4020) equivocates at round 0: X, then Y.
    let first = signed_vote(&keys[1], 0, 0, VoteType::Prevote, Some(hash_x));
    assert_eq!(b.on_vote(first), VoteOutcome::Accepted);
    let second = signed_vote(&keys[1], 0, 0, VoteType::Prevote, Some(hash_y));
    assert!(
        matches!(b.on_vote(second), VoteOutcome::DoubleSign(_)),
        "conflicting catch-up vote must surface as double-sign evidence"
    );
    // The trio prevotes X (5780); with keys[1] excluded
    // there is no polka (5780 < 8881) — had the equivocated
    // 4020 counted, X would show 9800 and a false polka.
    for k in &keys[2..] {
        let sv = signed_vote(k, 0, 0, VoteType::Prevote, Some(hash_x));
        assert_eq!(b.on_vote(sv), VoteOutcome::Accepted);
    }
    assert_eq!(
        b.prevote_polka(0),
        None,
        "equivocator power must stay excluded after catch-up votes"
    );
    assert_eq!(b.valid_value(), None);
}

#[test]
fn adr128_catch_up_bundle_is_bounded_and_current_height_only() {
    // Bound: a fresh engine bundles nothing; an engine
    // holding a slot proposal bundles exactly it; after
    // the height advances, nothing from the past height
    // remains in the bundle.
    let (state, set, keys) = incident_1864_pos_state();
    let me = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, me, 0, set.clone(), Hash::zero(), None, NOW);
    assert!(engine.catch_up_proposals().is_empty());
    assert!(engine.catch_up_votes().is_empty());

    let proposer0 = engine.proposer_for(0).unwrap();
    let block_x = build_block(&state, 0, proposer0, pubkey_of(&keys, proposer0), NOW);
    let hash_x = block_x.hash();
    assert_eq!(
        engine.on_proposal(proposal(block_x.clone(), 0, proposer0), &state),
        ProposalOutcome::Accepted
    );
    let held = engine.catch_up_proposals();
    assert_eq!(held.len(), 1, "slot proposal only");
    assert_eq!(held[0].block.hash(), hash_x);
    assert!(engine.catch_up_votes().is_empty(), "no votes cast yet");

    // Finalize height 0 (everyone prevotes + precommits X),
    // advance, and confirm the bundle is empty again: no
    // past-height proposal or vote can leak into a later
    // connection's catch-up.
    let prevote = engine.take_prevote().expect("prevote X");
    engine.record_own_signed_vote(SignedVote::sign(
        DEV_CHAIN_ID,
        prevote,
        key_of(&keys, me),
    ));
    for k in &keys[1..] {
        let sv = signed_vote(k, 0, 0, VoteType::Prevote, Some(hash_x));
        assert_eq!(engine.on_vote(sv), VoteOutcome::Accepted);
    }
    let precommit = engine.take_precommit().expect("precommit X");
    engine.record_own_signed_vote(SignedVote::sign(
        DEV_CHAIN_ID,
        precommit,
        key_of(&keys, me),
    ));
    for k in &keys[1..] {
        let sv = signed_vote(k, 0, 0, VoteType::Precommit, Some(hash_x));
        // The quorum (8881) is reached before the last
        // precommit lands; votes after finalization are
        // rejected AlreadyFinalized, which is fine here.
        assert!(matches!(
            engine.on_vote(sv),
            VoteOutcome::Accepted | VoteOutcome::Rejected(_)
        ));
        if engine.finalized().is_some() {
            break;
        }
    }
    let fin = engine.take_finalized().expect("height 0 finalized");
    let parent = fin.block.header.clone();
    engine.advance_height(set, &parent);
    assert_eq!(engine.height(), 1);
    assert!(
        engine.catch_up_proposals().is_empty(),
        "no past-height proposal in the bundle"
    );
    assert!(
        engine.catch_up_votes().is_empty(),
        "no past-height vote in the bundle"
    );
}
