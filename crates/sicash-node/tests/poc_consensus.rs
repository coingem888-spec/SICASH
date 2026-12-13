//! Regression tests for consensus finding C9
//! (see `~/workspace/sicash-audit-2026-12-12/FINDINGS.md`).
//!
//! These began as PoC tests whose PASS meant "the bug
//! reproduces". They are now inverted: **PASS = the bug is
//! fixed**; each test fails against the pre-fix code.
//!
//! C9 [High, PoW mode]: the ADR-107 tie-break freeze only
//! voided after 3 consecutive stand-down rounds in which the
//! winner's block did NOT arrive. A winner whose block
//! timestamp is far in the future was "trusted"
//! (`Engine::check_proposal_valid` had no future-drift check,
//! so the node recorded it as a tie-break candidate) yet honest
//! nodes prevoted nil for it (Layer-2 policy: timestamp > now
//! + 120s). The attacker miner re-proposed the same block every
//! round: the winner "arrived", the absent streak reset, the
//! freeze never voided, honest miners stood down forever, and
//! the height stalled indefinitely.
//!
//! The fix has two halves, both pinned here:
//! (a) live proposal admission (`on_proposal` and
//! `check_proposal_valid`) rejects far-future blocks, so they
//! never become tie-break candidates;
//! (b) the tie-break freeze voids after 3 consecutive rounds
//! in which the winner arrived but no polka formed.
//!
//! `sicash-node` is a binary-only crate (no `lib.rs`), so the
//! tie-break state machine is included directly from source.
//! Note: `tiebreak.rs` carries its own `#[cfg(test)]` unit
//! tests; including it here also compiles those into this test
//! binary (they run under the `tiebreak::tests::` prefix).

#[path = "../src/tiebreak.rs"]
mod tiebreak;

use ed25519_dalek::SigningKey;
use sicash_consensus::validator_set::ValidatorSet;
use sicash_consensus::{Engine, Proposal, ProposalError, ProposalOutcome};
use sicash_core::{
    Address, Amount, Block, BlockHeader, Genesis, Hash, State, DEV_CHAIN_ID,
};
use tiebreak::{TieBreak, TieBreakEvent};

const NOW: u64 = 1_800_000_000;
const HEIGHT: u64 = 5;

fn h(b: u8) -> Hash {
    Hash([b; 32])
}

#[test]
fn regression_c9_tiebreak_arriving_winner_without_polka_voids() {
    // Split round 0: attacker block (min hash 0x11) vs honest
    // block 0x22. No polka, so the tie-break freezes the
    // attacker's hash as winner.
    let winner = h(0x11);
    let honest = h(0x22);
    let mut tb = TieBreak::new();
    tb.note_candidate(HEIGHT, 0, honest);
    tb.note_candidate(HEIGHT, 0, winner);
    assert_eq!(
        tb.on_round_end(HEIGHT, 0, false),
        TieBreakEvent::Frozen {
            winner,
            candidates: 2,
        }
    );
    assert!(tb.stands_down(HEIGHT, honest));

    // Stand-down rounds: the honest miner stands down, the
    // attacker re-proposes the SAME winner block (it
    // "arrives"), but no polka forms. The freeze must void on
    // the third consecutive arrived-but-no-polka round instead
    // of being kept forever.
    for round in 1..=3u32 {
        tb.note_stood_down(HEIGHT, round);
        tb.note_candidate(HEIGHT, round, winner);
        let event = tb.on_round_end(HEIGHT, round, false);
        if round < 3 {
            assert_eq!(event, TieBreakEvent::Kept, "round {round}");
            assert_eq!(tb.winner_for(HEIGHT), Some(winner));
        } else {
            assert_eq!(
                event,
                TieBreakEvent::Voided { winner },
                "round {round}: freeze must void"
            );
        }
    }
    assert_eq!(tb.winner_for(HEIGHT), None);
    assert!(
        !tb.stands_down(HEIGHT, honest),
        "honest miner resumes racing after the void"
    );

    // Control: the absence void still works — a winner that
    // stops arriving voids after 3 empty stand-down rounds
    // (ADR-108 behaviour preserved).
    let mut control = TieBreak::new();
    control.note_candidate(HEIGHT, 0, honest);
    control.note_candidate(HEIGHT, 0, winner);
    assert!(matches!(
        control.on_round_end(HEIGHT, 0, false),
        TieBreakEvent::Frozen { .. }
    ));
    for round in 1..=3u32 {
        control.note_stood_down(HEIGHT, round);
        let event = control.on_round_end(HEIGHT, round, false);
        if round < 3 {
            assert_eq!(event, TieBreakEvent::Kept);
        } else {
            assert_eq!(event, TieBreakEvent::Voided { winner });
        }
    }
    assert_eq!(control.winner_for(HEIGHT), None);
}

// ---------------------------------------------------------------------
// Admission gate: a far-future-timestamp PoW block is refused
// at live proposal admission, so it can never be recorded as a
// tie-break candidate. Height 0 PoW mode (max target, nonce 0)
// mirrors the `build_block` helper in `engine.rs` tests; this
// initialises the light RandomX verifier once, like the
// existing engine proposal tests do.
// ---------------------------------------------------------------------

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn addr_of(seed: u8) -> Address {
    Address::from_pubkey(&key(seed).verifying_key().to_bytes())
}

/// Four bonded validators, chain still in PoW mode (no
/// transition), so any miner may propose.
fn four_validator_pow_state() -> (State, ValidatorSet, Vec<SigningKey>) {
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
    let set = ValidatorSet::from_state(&state);
    (state, set, keys)
}

fn build_block(
    state: &State,
    proposer: Address,
    proposer_pubkey: [u8; 32],
    ts: u64,
) -> Block {
    let mut scratch = state.clone();
    scratch.evaluate_transition_for_height(0);
    scratch
        .advance_to_height(0)
        .expect("test block epoch advance must succeed");
    let reward = scratch.block_reward_for_height(0);
    scratch
        .credit_block_reward(&proposer, &proposer_pubkey, Amount(reward as u128))
        .expect("test block reward credit must succeed");
    Block {
        header: BlockHeader {
            protocol_version: sicash_core::PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height: 0,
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

#[test]
fn regression_c9_future_timestamp_block_rejected_at_admission() {
    let (state, set, keys) = four_validator_pow_state();
    let attacker = addr_of(0x22);
    let attacker_pk = keys[1].verifying_key().to_bytes();
    let honest = addr_of(0x11);
    let mut engine = Engine::new(DEV_CHAIN_ID, honest, 0, set.clone(), Hash::zero(), None, NOW);

    // Attacker block timestamped ~1 year in the future.
    let future_ts = NOW + 31_536_000;
    let block = build_block(&state, attacker, attacker_pk, future_ts);
    let proposal = Proposal {
        height: 0,
        round: 0,
        proposer: attacker,
        block,
        evidence: vec![],
    };

    // Candidate admission refuses it: the exact validation the
    // node uses before recording a tie-break candidate fails.
    let check = engine.check_proposal_valid(&proposal, &state);
    assert!(
        matches!(check, Err(ProposalError::TooFarInFuture { .. })),
        "far-future block must not be a trusted candidate: {check:?}"
    );

    // Live proposal admission refuses it too, so the Accepted
    // path cannot record it as a candidate either. The engine
    // holds no proposal and casts no prevote for it.
    assert!(matches!(
        engine.on_proposal(proposal, &state),
        ProposalOutcome::Rejected(ProposalError::TooFarInFuture { .. })
    ));
    assert!(!engine.has_proposal());
    assert!(engine.take_prevote().is_none());

    // Boundary: exactly now + 120s is admitted and prevoted;
    // now + 121s is refused.
    let mut engine = Engine::new(DEV_CHAIN_ID, honest, 0, set, Hash::zero(), None, NOW);
    let edge = build_block(&state, attacker, attacker_pk, NOW + 120);
    let edge_hash = edge.hash();
    let edge_proposal = Proposal {
        height: 0,
        round: 0,
        proposer: attacker,
        block: edge,
        evidence: vec![],
    };
    assert!(engine.check_proposal_valid(&edge_proposal, &state).is_ok());
    assert_eq!(
        engine.on_proposal(edge_proposal, &state),
        ProposalOutcome::Accepted
    );
    let prevote = engine.take_prevote().expect("honest casts a prevote");
    assert_eq!(prevote.block_hash, Some(edge_hash));

    let mut engine = Engine::new(
        DEV_CHAIN_ID,
        honest,
        0,
        ValidatorSet::from_state(&state),
        Hash::zero(),
        None,
        NOW,
    );
    let over = build_block(&state, attacker, attacker_pk, NOW + 121);
    let over_proposal = Proposal {
        height: 0,
        round: 0,
        proposer: attacker,
        block: over,
        evidence: vec![],
    };
    assert!(matches!(
        engine.check_proposal_valid(&over_proposal, &state),
        Err(ProposalError::TooFarInFuture { .. })
    ));
}
