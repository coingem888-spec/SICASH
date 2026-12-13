//! Regression tests for the economics-lane audit findings
//! E-02..E-10 (2026-12-12 audit; see
//! `~/workspace/sicash-audit-2026-12-12/FINDINGS.md`).
//!
//! These tests are the inverted PoCs from
//! `poc_economics.rs`: same scenarios, opposite assertions.
//! Each test asserts the SAFE behaviour the fix must produce,
//! so every test here FAILS on the pre-fix code and PASSES
//! with the fixes in place:
//!
//! - E-03: a self-transfer nets zero; supply is conserved
//!   through `apply_signed_transaction` and `apply_block`.
//! - E-04: a claimant who cannot pay the 500 mining burn in
//!   full cannot verify a claim and earns no point.
//! - E-05: `complete_unbond` never panics and is atomic;
//!   `Unbond`/`CompleteUnbond` transactions exist (tags
//!   0x04/0x05) and carry a miner-only validator from bonded
//!   stake back to spendable balance.
//! - E-09: a set update installs a new validator set only
//!   with the tracked set's attestation over that set's hash;
//!   a public finalized header alone installs nothing.
//! - E-10: mint/release require the message destination to be
//!   this chain; lock/burn require the source to be this
//!   chain.
//! - E-02: block/set/proof decoders reject declared counts
//!   that cannot fit the input before allocating.
//! - E-06: direct transitions are atomic — a failing
//!   transition leaves the state byte-identical.
//! - E-07: `apply_block` rejects a foreign protocol version
//!   and an over-cap transaction count.
//!
//! Everything runs against the public API of `sicash-core`
//! only. Keys are deterministic throwaway seeds. `State`
//! fields are public, so tests seed genesis trust anchors,
//! locked pools, and overflow-adjacent balances directly —
//! the transitions under test go through the real
//! `apply_signed_transaction` / `apply_block` paths.

use ed25519_dalek::{Signer, SigningKey};
use sicash_core::bridge::{
    BridgeMessage, BridgeMessageKind, BridgeOp, FinalityProof, LightPrecommit,
    SetUpdateAttestation, TrackedValidator, TrackedValidatorSet,
};
use sicash_core::encoding::{DecodeError, Reader};
use sicash_core::vcr::known_answer_fn;
use sicash_core::{
    is_burn_effective, merkle_proof, merkle_root, Account, Address, Amount, Block, BlockContext,
    BlockError, BlockHeader, ClaimRecord, ClaimStatus, Genesis, Hash, MerkleProof, Receipt,
    SignedTransaction, State, StateError, TaskParams, TaskRecord, TaskSpec, Transaction, TxBody,
    ValidationError, VcrOp, BURN_PER_SOLUTION, DEV_CHAIN_ID, MAX_BLOCK_TXS, PROTOCOL_VERSION,
    UNBONDING_DELAY_EPOCHS,
};

// ----------------------------------------------------------------
// Shared helpers (modelled on the in-crate tests in state.rs)
// ----------------------------------------------------------------

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn addr_of(k: &SigningKey) -> Address {
    Address::from_pubkey(&k.verifying_key().to_bytes())
}

/// A state whose genesis funds exactly `balances` (nonce 0 each).
/// A zero entry still creates the account (it exists, balance 0).
fn state_with(chain_id: u64, balances: &[(Address, u128)]) -> State {
    let mut g = Genesis::empty(chain_id);
    for (addr, amount) in balances {
        g.initial_balances.insert(*addr, Amount(*amount));
    }
    g.into_state()
}

/// Sign and apply one transaction from `sender_key` at its
/// current state nonce, on `chain_id`.
fn apply_signed(
    state: &mut State,
    chain_id: u64,
    sender_key: &SigningKey,
    body: TxBody,
) -> Result<Receipt, StateError> {
    let sender = addr_of(sender_key);
    let tx = Transaction {
        sender,
        nonce: state.nonce(&sender),
        memo: Vec::new(),
        body,
    };
    let stx = SignedTransaction::sign(chain_id, tx, sender_key);
    state.apply_signed_transaction(&stx, chain_id)
}

/// The supply equation: genesis funds + issuance must equal
/// everything the state accounts for. Used as the E-03
/// conservation invariant.
fn supply_holds(state: &State, genesis_total: u128) -> bool {
    let balances: u128 = state.accounts.values().map(|a| a.balance.0).sum();
    let bonded: u128 = state.validators.values().map(|v| v.bonded_stake.0).sum();
    let unbonding: u128 = state
        .validators
        .values()
        .map(|v| v.unbonding_stake.0)
        .sum();
    genesis_total + state.issued_total.0
        == balances
            + bonded
            + unbonding
            + state.burns.total().0
            + state.bridge.locked_total.0
            + state.slashed_total.0
}

// ----------------------------------------------------------------
// E-03 [CRITICAL] Self-transfer must not mint
// ----------------------------------------------------------------

#[test]
fn regression_e03_self_transfer_nets_zero() {
    let attacker = key(0xE3);
    let me = addr_of(&attacker);
    let mut state = state_with(DEV_CHAIN_ID, &[(me, 1_000)]);

    // Ten self-transfers of the FULL current balance, properly
    // signed with sequential nonces. Pre-fix each one doubled
    // the balance (1_000 -> 1_024_000); now only the nonce
    // moves.
    for round in 0..10u64 {
        let amount = state.balance(&me);
        apply_signed(
            &mut state,
            DEV_CHAIN_ID,
            &attacker,
            TxBody::Transfer {
                recipient: me,
                amount,
            },
        )
        .unwrap_or_else(|e| panic!("self-transfer round {round} must apply: {e:?}"));
        assert_eq!(state.balance(&me), Amount(1_000), "round {round}");
    }
    assert_eq!(state.nonce(&me), 10);
    assert_eq!(state.issued_total, Amount(0));
    assert!(supply_holds(&state, 1_000));
}

#[test]
fn regression_e03_supply_conserved_through_block() {
    // The same attack through apply_block: a block carrying ten
    // self-transfers (plus ordinary transfers both ways)
    // applies, and the supply equation closes exactly — the
    // only new supply is the 5-unit PoW block reward, recorded
    // in issued_total.
    let alice = key(0xA1);
    let bob = key(0xB1);
    let (alice_addr, bob_addr) = (addr_of(&alice), addr_of(&bob));
    let mut state = state_with(DEV_CHAIN_ID, &[(alice_addr, 1_000), (bob_addr, 500)]);

    let mut txs = Vec::new();
    let mut push = |state: &State, k: &SigningKey, body: TxBody, txs: &mut Vec<SignedTransaction>| {
        let sender = addr_of(k);
        // Nonce = state nonce + already-queued txs from sender.
        let queued = txs.iter().filter(|t: &&SignedTransaction| t.tx.sender == sender).count() as u64;
        let tx = Transaction {
            sender,
            nonce: state.nonce(&sender) + queued,
            memo: Vec::new(),
            body,
        };
        txs.push(SignedTransaction::sign(DEV_CHAIN_ID, tx, k));
    };
    for _ in 0..10 {
        push(
            &state,
            &alice,
            TxBody::Transfer {
                recipient: alice_addr,
                amount: Amount(1_000),
            },
            &mut txs,
        );
    }
    push(
        &state,
        &alice,
        TxBody::Transfer {
            recipient: bob_addr,
            amount: Amount(250),
        },
        &mut txs,
    );
    push(
        &state,
        &bob,
        TxBody::Transfer {
            recipient: alice_addr,
            amount: Amount(100),
        },
        &mut txs,
    );

    let block = build_block(&state, txs, 0, Hash::zero(), &alice);
    let ctx = BlockContext {
        chain_id: DEV_CHAIN_ID,
        prev_height: None,
        prev_hash: Hash::zero(),
    };
    state.apply_block(&block, &ctx).expect("block applies");
    assert_eq!(state.balance(&alice_addr), Amount(850));
    assert_eq!(state.balance(&bob_addr), Amount(650));
    // The block reward (5) is issuance, bonded to the proposer.
    assert_eq!(state.issued_total, Amount(5));
    assert_eq!(state.validators[&alice_addr].bonded_stake, Amount(5));
    assert!(supply_holds(&state, 1_500));
}

/// Build a valid block at `height` over `state`, the way the
/// proposer does: transition evaluation, epoch advance, apply
/// the transactions on a scratch, credit the block reward,
/// take the root. Public API only.
fn build_block(
    state: &State,
    txs: Vec<SignedTransaction>,
    height: u64,
    prev_hash: Hash,
    proposer_key: &SigningKey,
) -> Block {
    let proposer = addr_of(proposer_key);
    let mut scratch = state.clone();
    scratch.evaluate_transition_for_height(height);
    scratch.advance_to_height(height).unwrap();
    for stx in &txs {
        scratch
            .apply_signed_transaction(stx, DEV_CHAIN_ID)
            .unwrap();
    }
    let reward = scratch.block_reward_for_height(height);
    scratch
        .credit_block_reward(
            &proposer,
            &proposer_key.verifying_key().to_bytes(),
            Amount(reward as u128),
        )
        .unwrap();
    Block {
        header: BlockHeader {
            protocol_version: PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height,
            prev_hash,
            tx_root: Block::compute_tx_root(&txs),
            state_root: scratch.state_root(),
            timestamp: 1_800_000_000 + height,
            proposer,
            proposer_pubkey: proposer_key.verifying_key().to_bytes(),
            nonce: 0,
            target: [0xFF; 32],
        },
        transactions: txs,
    }
}

// ----------------------------------------------------------------
// E-04 [High] The mining burn must be payable in full
// ----------------------------------------------------------------

#[test]
fn regression_e04_zero_balance_claimant_cannot_verify() {
    let creator = key(0x11);
    let claimant = key(0x22);
    let verifier = key(0x33);
    let (creator_addr, claimant_addr, verifier_addr) =
        (addr_of(&creator), addr_of(&claimant), addr_of(&verifier));

    let mut state = state_with(
        DEV_CHAIN_ID,
        &[
            (creator_addr, 1_000),
            (claimant_addr, 0),
            (verifier_addr, 1_000),
        ],
    );
    state.current_epoch = 4;
    assert!(is_burn_effective(state.current_epoch));
    assert_eq!(BURN_PER_SOLUTION, 500);

    // One self-created KnownAnswer round: task + claim succeed
    // (they cost nothing), the VERIFY must refuse — the
    // claimant cannot pay the 500 burn.
    let evidence = b"answer-0".to_vec();
    let spec = TaskSpec {
        params: TaskParams::KnownAnswer {
            function: known_answer_fn::FIBONACCI,
            input: vec![0],
            expected_output_hash: Hash::of(&evidence),
        },
    };
    let task_id = TaskRecord::derive_id(&creator_addr, state.nonce(&creator_addr), &spec);
    apply_signed(
        &mut state,
        DEV_CHAIN_ID,
        &creator,
        TxBody::Vcr(VcrOp::TaskCreate { spec }),
    )
    .unwrap();
    let claim_id = ClaimRecord::derive_id(&task_id, &claimant_addr, &evidence);
    apply_signed(
        &mut state,
        DEV_CHAIN_ID,
        &claimant,
        TxBody::Vcr(VcrOp::ClaimSubmit {
            task_id,
            evidence,
        }),
    )
    .unwrap();

    let root_before = state.state_root();
    let verifier_nonce = state.nonce(&verifier_addr);
    assert_eq!(
        apply_signed(
            &mut state,
            DEV_CHAIN_ID,
            &verifier,
            TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
        ),
        Err(StateError::ClaimantCannotPayBurn {
            balance: 0,
            needed: 500,
        })
    );
    // Nothing moved: no point, no bucket, no burn, the claim
    // stays Submitted, the verifier's nonce is unconsumed.
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.nonce(&verifier_addr), verifier_nonce);
    assert_eq!(state.points(&claimant_addr), 0);
    assert_eq!(state.points_in_epoch(4, &claimant_addr), 0);
    assert_eq!(state.burns.mining, Amount(0));
    assert_eq!(state.claims[&claim_id].status, ClaimStatus::Submitted);

    // Fund the claimant with exactly one burn: the same claim
    // now verifies, charges the full 500, earns one point.
    apply_signed(
        &mut state,
        DEV_CHAIN_ID,
        &creator,
        TxBody::Transfer {
            recipient: claimant_addr,
            amount: Amount(500),
        },
    )
    .unwrap();
    apply_signed(
        &mut state,
        DEV_CHAIN_ID,
        &verifier,
        TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
    )
    .unwrap();
    assert_eq!(state.points(&claimant_addr), 1);
    assert_eq!(state.points_in_epoch(4, &claimant_addr), 1);
    assert_eq!(state.burns.mining, Amount(500));
    assert_eq!(state.balance(&claimant_addr), Amount(0));
    assert!(supply_holds(&state, 2_000));
}

// ----------------------------------------------------------------
// E-05 [High] Unbond transactions + panic-free complete_unbond
// ----------------------------------------------------------------

#[test]
fn regression_e05_complete_unbond_credits_miner_without_account() {
    let miner = key(0xE5);
    let miner_addr = addr_of(&miner);
    let mut state = state_with(DEV_CHAIN_ID, &[]);

    // PoW reward auto-bonds: validator record, NO account.
    state
        .credit_block_reward(&miner_addr, &miner.verifying_key().to_bytes(), Amount(5_000))
        .unwrap();
    assert!(!state.accounts.contains_key(&miner_addr));

    state.unbond(&miner_addr, Amount(5_000)).unwrap();
    // Before maturity: rejected, and the record is untouched
    // (atomicity — the stake is not zeroed on the error path).
    let root_before = state.state_root();
    assert_eq!(
        state.complete_unbond(&miner_addr),
        Err(StateError::UnbondNotMature {
            complete_epoch: UNBONDING_DELAY_EPOCHS,
            current_epoch: 0,
        })
    );
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.validators[&miner_addr].unbonding_stake, Amount(5_000));

    // After maturity: completes WITHOUT panicking, creates
    // the account, and credits the full amount. (Pre-fix this
    // panicked on `accounts.get_mut(...).unwrap()` after the
    // record had already been zeroed — the stake evaporated.)
    state.current_epoch += UNBONDING_DELAY_EPOCHS;
    state.complete_unbond(&miner_addr).unwrap();
    assert_eq!(state.balance(&miner_addr), Amount(5_000));
    assert_eq!(state.validators[&miner_addr].unbonding_stake, Amount(0));
    assert_eq!(state.validators[&miner_addr].bonded_stake, Amount(0));
    assert!(supply_holds(&state, 0));
}

#[test]
fn regression_e05_complete_unbond_overflow_is_atomic() {
    // A completion whose credit would overflow must fail with
    // the unbonding stake still locked — never zeroed.
    let miner = key(0xE6);
    let miner_addr = addr_of(&miner);
    let mut state = state_with(DEV_CHAIN_ID, &[]);
    state
        .credit_block_reward(&miner_addr, &miner.verifying_key().to_bytes(), Amount(5_000))
        .unwrap();
    state.unbond(&miner_addr, Amount(5_000)).unwrap();
    state.current_epoch += UNBONDING_DELAY_EPOCHS;
    // Crafted near-max balance (only reachable from a crafted
    // genesis/snapshot — the atomicity guarantee must hold
    // anyway).
    state.accounts.insert(
        miner_addr,
        Account {
            balance: Amount(u128::MAX - 100),
            nonce: 0,
        },
    );
    let root_before = state.state_root();
    assert_eq!(
        state.complete_unbond(&miner_addr),
        Err(StateError::AmountOverflow)
    );
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.validators[&miner_addr].unbonding_stake, Amount(5_000));
}

#[test]
fn regression_e05_unbond_tx_bodies_decode_and_roundtrip() {
    // Tags 0x04/0x05 are Unbond/CompleteUnbond; every other
    // unassigned tag still fails to decode.
    let unbond = Transaction {
        sender: Address([0x01; 32]),
        nonce: 7,
        memo: Vec::new(),
        body: TxBody::Unbond {
            amount: Amount(1_234),
        },
    };
    assert_eq!(Transaction::decode(&unbond.encode()).unwrap(), unbond);
    let complete = Transaction {
        sender: Address([0x01; 32]),
        nonce: 8,
        memo: Vec::new(),
        body: TxBody::CompleteUnbond,
    };
    assert_eq!(Transaction::decode(&complete.encode()).unwrap(), complete);
    for tag in 0x06u8..=0xFF {
        let mut bytes = vec![0u8; 32];
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.push(tag);
        bytes.extend_from_slice(&[0u8; 128]);
        assert!(
            Transaction::decode(&bytes).is_err(),
            "tx body tag {tag:#04x} unexpectedly decodes"
        );
    }
}

#[test]
fn regression_e05_miner_unbonds_end_to_end_by_transaction() {
    // The full E-05 flow: a miner-only validator (no account)
    // unbonds and completes entirely by signed transactions.
    let miner = key(0xE5);
    let miner_addr = addr_of(&miner);
    let mut state = state_with(DEV_CHAIN_ID, &[]);
    state
        .credit_block_reward(&miner_addr, &miner.verifying_key().to_bytes(), Amount(5_000))
        .unwrap();
    assert!(!state.accounts.contains_key(&miner_addr));

    // Unbond tx at nonce 0: admitted for the validator record
    // alone; creates the account and consumes the nonce.
    let unbond_tx = Transaction {
        sender: miner_addr,
        nonce: 0,
        memo: Vec::new(),
        body: TxBody::Unbond {
            amount: Amount(5_000),
        },
    };
    let stx = SignedTransaction::sign(DEV_CHAIN_ID, unbond_tx, &miner);
    state.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
    assert_eq!(state.validators[&miner_addr].bonded_stake, Amount(0));
    assert_eq!(state.validators[&miner_addr].unbonding_stake, Amount(5_000));
    assert_eq!(state.nonce(&miner_addr), 1);
    // Replay of the same signed tx is a nonce mismatch.
    assert_eq!(
        state.apply_signed_transaction(&stx, DEV_CHAIN_ID),
        Err(StateError::NonceMismatch {
            expected: 1,
            got: 0,
        })
    );

    // Complete before maturity: rejected, nothing changes.
    let root_before = state.state_root();
    assert!(matches!(
        apply_signed(&mut state, DEV_CHAIN_ID, &miner, TxBody::CompleteUnbond),
        Err(StateError::UnbondNotMature { .. })
    ));
    assert_eq!(state.state_root(), root_before);

    // After the delay the completion pays out to spendable.
    state.current_epoch += UNBONDING_DELAY_EPOCHS;
    apply_signed(&mut state, DEV_CHAIN_ID, &miner, TxBody::CompleteUnbond).unwrap();
    assert_eq!(state.balance(&miner_addr), Amount(5_000));
    assert_eq!(state.nonce(&miner_addr), 2);
    assert!(supply_holds(&state, 0));

    // A sender with neither account nor validator record has
    // no identity to unbond from.
    let stranger = key(0x77);
    assert_eq!(
        apply_signed(&mut state, DEV_CHAIN_ID, &stranger, TxBody::CompleteUnbond),
        Err(StateError::UnknownSender)
    );
}

// ----------------------------------------------------------------
// Bridge helpers (E-09 / E-10), modelled on the in-crate bridge
// tests in state.rs. The vote payload format is reconstructed
// from its documentation in bridge.rs:
//   b"sicash-vote-v1" || chain_id(u64 BE) || voter(32)
//   || height(u64 BE) || round(u32 BE) || 1 (precommit)
//   || 1 (block hash present) || block_hash(32)
// ----------------------------------------------------------------

const SRC_CHAIN: u64 = 0x53_49_43_41_53_48_00_01;
const DST_CHAIN: u64 = 0x53_49_43_41_53_48_00_02;
const THIRD_CHAIN: u64 = 0x53_49_43_41_53_48_00_03;

fn tracked_set(
    chain_id: u64,
    as_of_height: u64,
    keys: &[SigningKey],
    power: u128,
) -> TrackedValidatorSet {
    let validators = keys
        .iter()
        .map(|k| {
            let pk = k.verifying_key().to_bytes();
            TrackedValidator {
                address: Address::from_pubkey(&pk),
                public_key: pk,
                power,
            }
        })
        .collect();
    TrackedValidatorSet::new(chain_id, as_of_height, validators).unwrap()
}

fn header(chain_id: u64, height: u64, tx_root: Hash) -> BlockHeader {
    BlockHeader {
        protocol_version: PROTOCOL_VERSION,
        chain_id,
        height,
        prev_hash: Hash::zero(),
        tx_root,
        state_root: Hash([0x03; 32]),
        timestamp: 1_800_000_000 + height,
        proposer: Address([0x09; 32]),
        proposer_pubkey: [0u8; 32],
        nonce: 0,
        target: [0xFF; 32],
    }
}

/// Finality proof for `hdr`: one precommit per key in `keys`,
/// round 0, signed over the documented vote payload.
fn proof_for(hdr: &BlockHeader, keys: &[SigningKey]) -> FinalityProof {
    let block_hash = hdr.hash();
    let precommits = keys
        .iter()
        .map(|k| {
            let pk = k.verifying_key().to_bytes();
            let voter = Address::from_pubkey(&pk);
            let mut payload = b"sicash-vote-v1".to_vec();
            payload.extend_from_slice(&hdr.chain_id.to_be_bytes());
            payload.extend_from_slice(&voter.0);
            payload.extend_from_slice(&hdr.height.to_be_bytes());
            payload.extend_from_slice(&0u32.to_be_bytes()); // round
            payload.push(1); // precommit
            payload.push(1); // block hash present
            payload.extend_from_slice(&block_hash.0);
            LightPrecommit {
                voter,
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

/// A complete mint/release certificate, built the way a relayer
/// would build it from a finalized source block containing the
/// single lock/burn transaction.
struct Cert {
    message: BridgeMessage,
    header: BlockHeader,
    inclusion: MerkleProof,
    source_tx: SignedTransaction,
    finality: FinalityProof,
}

#[allow(clippy::too_many_arguments)]
fn make_cert(
    kind: BridgeMessageKind,
    src_chain_id: u64,
    dest_chain_id: u64,
    sender_key: &SigningKey,
    sender_nonce: u64,
    recipient: Address,
    amount: u128,
    height: u64,
    validator_keys: &[SigningKey],
) -> Cert {
    let sender = addr_of(sender_key);
    let op = match kind {
        BridgeMessageKind::Lock => BridgeOp::Lock {
            src_chain_id,
            dest_chain_id,
            recipient,
            amount: Amount(amount),
        },
        BridgeMessageKind::Burn => BridgeOp::Burn {
            src_chain_id,
            dest_chain_id,
            recipient,
            amount: Amount(amount),
        },
    };
    let tx = Transaction {
        sender,
        nonce: sender_nonce,
        memo: Vec::new(),
        body: TxBody::Bridge(op),
    };
    let source_tx = SignedTransaction::sign(src_chain_id, tx, sender_key);
    let hdr = header(src_chain_id, height, merkle_root(&[source_tx.hash()]));
    let message = BridgeMessage {
        kind,
        src_chain_id,
        dest_chain_id,
        sender,
        sender_nonce,
        recipient,
        amount: Amount(amount),
        src_height: height,
        src_tx_hash: source_tx.hash(),
    };
    let inclusion = merkle_proof(&[source_tx.hash()], 0).unwrap();
    let finality = proof_for(&hdr, validator_keys);
    Cert {
        message,
        header: hdr,
        inclusion,
        source_tx,
        finality,
    }
}

fn mint_body(cert: &Cert) -> TxBody {
    TxBody::Bridge(BridgeOp::Mint {
        message: cert.message.clone(),
        source_header: cert.header.clone(),
        inclusion: cert.inclusion.clone(),
        source_tx: Box::new(cert.source_tx.clone()),
        finality: cert.finality.clone(),
    })
}

fn release_body(cert: &Cert) -> TxBody {
    TxBody::Bridge(BridgeOp::Release {
        message: cert.message.clone(),
        source_header: cert.header.clone(),
        inclusion: cert.inclusion.clone(),
        source_tx: Box::new(cert.source_tx.clone()),
        finality: cert.finality.clone(),
    })
}

fn set_update_body(
    src_chain_id: u64,
    new_set: TrackedValidatorSet,
    header: BlockHeader,
    finality: FinalityProof,
    set_attestation: SetUpdateAttestation,
) -> TxBody {
    TxBody::Bridge(BridgeOp::SetUpdate {
        src_chain_id,
        new_set,
        header,
        finality,
        set_attestation,
    })
}

// ----------------------------------------------------------------
// E-09 [CRITICAL if bridge live] SetUpdate needs the tracked
// set's attestation over the new set's hash
// ----------------------------------------------------------------

#[test]
fn regression_e09_setupdate_takeover_is_refused() {
    let attacker = key(0xE9);
    let attacker_addr = addr_of(&attacker);
    let honest_keys: Vec<SigningKey> = (0xA0u8..0xA4).map(key).collect();

    let mut dst = state_with(DST_CHAIN, &[(attacker_addr, 1_000)]);
    dst.bridge.tracked_sets.insert(
        SRC_CHAIN,
        tracked_set(SRC_CHAIN, 0, &honest_keys, 100),
    );

    // The PoC attack: a real finalized header + its public
    // finality proof, with new_set = [attacker]. Pre-fix this
    // installed the attacker's set. Now the attestation is
    // missing/forged, so the update is refused and the tracked
    // set is untouched.
    let honest_header = header(SRC_CHAIN, 10, Hash([0x02; 32]));
    let honest_finality = proof_for(&honest_header, &honest_keys[..3]);
    let attacker_set = tracked_set(SRC_CHAIN, 10, std::slice::from_ref(&attacker), 100);

    // (a) Empty attestation.
    assert_eq!(
        apply_signed(
            &mut dst,
            DST_CHAIN,
            &attacker,
            set_update_body(
                SRC_CHAIN,
                attacker_set.clone(),
                honest_header.clone(),
                honest_finality.clone(),
                SetUpdateAttestation::default(),
            ),
        ),
        Err(StateError::BridgeSetAttestationInvalid(
            "set attestation is empty"
        ))
    );
    // (b) Attestation signed by the attacker (not a tracked
    // validator).
    let forged = SetUpdateAttestation::sign(
        SRC_CHAIN,
        &honest_header,
        &attacker_set,
        std::slice::from_ref(&attacker),
    );
    assert_eq!(
        apply_signed(
            &mut dst,
            DST_CHAIN,
            &attacker,
            set_update_body(
                SRC_CHAIN,
                attacker_set.clone(),
                honest_header.clone(),
                honest_finality.clone(),
                forged,
            ),
        ),
        Err(StateError::BridgeSetAttestationInvalid(
            "a set attestation comes from outside the tracked validator set"
        ))
    );
    // (c) Genuine attestation by the honest set — but for a
    // DIFFERENT set than the one submitted: the payload binds
    // the set hash, so the signatures do not verify.
    let honest_set = tracked_set(SRC_CHAIN, 10, &honest_keys, 100);
    let wrong_set_attestation =
        SetUpdateAttestation::sign(SRC_CHAIN, &honest_header, &honest_set, &honest_keys);
    assert_eq!(
        apply_signed(
            &mut dst,
            DST_CHAIN,
            &attacker,
            set_update_body(
                SRC_CHAIN,
                attacker_set,
                honest_header.clone(),
                honest_finality.clone(),
                wrong_set_attestation,
            ),
        ),
        Err(StateError::BridgeSetAttestationInvalid(
            "a set attestation signature does not verify"
        ))
    );
    // (d) Attestation below quorum (2 of 4 honest keys = 200 <
    // 267) for the attacker's set hash is not even reachable —
    // honest keys never signed it; the quorum check itself is
    // exercised by attesting the honest set with 2 keys.
    let short_attestation =
        SetUpdateAttestation::sign(SRC_CHAIN, &honest_header, &honest_set, &honest_keys[..2]);
    assert_eq!(
        apply_signed(
            &mut dst,
            DST_CHAIN,
            &attacker,
            set_update_body(
                SRC_CHAIN,
                honest_set.clone(),
                honest_header.clone(),
                honest_finality.clone(),
                short_attestation,
            ),
        ),
        Err(StateError::BridgeSetAttestationInvalid(
            "set attestation power does not reach quorum"
        ))
    );

    // The tracked set never moved, and the forged mint the PoC
    // chained after the takeover fails: the attacker's key is
    // not a tracked validator.
    let tracked = &dst.bridge.tracked_sets[&SRC_CHAIN];
    assert_eq!(tracked.validators.len(), 4);
    assert_eq!(tracked.power_of(&attacker_addr), 0);
    let forged_mint = make_cert(
        BridgeMessageKind::Lock,
        SRC_CHAIN,
        DST_CHAIN,
        &attacker,
        0,
        attacker_addr,
        1_000_000_000,
        11,
        std::slice::from_ref(&attacker),
    );
    assert_eq!(
        apply_signed(&mut dst, DST_CHAIN, &attacker, mint_body(&forged_mint)),
        Err(StateError::BridgeFinalityProofInvalid(
            "a precommit comes from outside the tracked validator set"
        ))
    );
    assert_eq!(dst.wrapped_balance(&attacker_addr), Amount(0));
    assert_eq!(dst.bridge.minted_total, Amount(0));
}

#[test]
fn regression_e09_legitimate_rotation_still_works() {
    // Positive control: a rotation attested by the tracked
    // set's quorum installs the new set, and a mint finalized
    // by the new set applies.
    let relayer = key(0x22);
    let recipient = Address([0x02; 32]);
    let old_keys: Vec<SigningKey> = (0xA0u8..0xA4).map(key).collect();
    let new_keys: Vec<SigningKey> = (0xC0u8..0xC4).map(key).collect();

    let mut dst = state_with(DST_CHAIN, &[(addr_of(&relayer), 1_000)]);
    dst.bridge
        .tracked_sets
        .insert(SRC_CHAIN, tracked_set(SRC_CHAIN, 0, &old_keys, 100));

    let rotation_header = header(SRC_CHAIN, 5, Hash([0x02; 32]));
    let new_set = tracked_set(SRC_CHAIN, 5, &new_keys, 100);
    let attestation =
        SetUpdateAttestation::sign(SRC_CHAIN, &rotation_header, &new_set, &old_keys);
    apply_signed(
        &mut dst,
        DST_CHAIN,
        &relayer,
        set_update_body(
            SRC_CHAIN,
            new_set.clone(),
            rotation_header.clone(),
            proof_for(&rotation_header, &old_keys[..3]),
            attestation,
        ),
    )
    .expect("attested rotation applies");
    assert_eq!(dst.bridge.tracked_sets[&SRC_CHAIN], new_set);

    let cert = make_cert(
        BridgeMessageKind::Lock,
        SRC_CHAIN,
        DST_CHAIN,
        &relayer,
        0,
        recipient,
        400,
        6,
        &new_keys[..3],
    );
    apply_signed(&mut dst, DST_CHAIN, &relayer, mint_body(&cert))
        .expect("mint under the new set applies");
    assert_eq!(dst.wrapped_balance(&recipient), Amount(400));
}

// ----------------------------------------------------------------
// E-10 [High, bridge] Chain binding on every bridge transition
// ----------------------------------------------------------------

#[test]
fn regression_e10_mint_only_on_named_destination() {
    let locker = key(0x21);
    let relayer = key(0x22);
    let recipient = Address([0x02; 32]);
    let src_keys: Vec<SigningKey> = (0xA0u8..0xA4).map(key).collect();

    let cert = make_cert(
        BridgeMessageKind::Lock,
        SRC_CHAIN,
        DST_CHAIN,
        &locker,
        0,
        recipient,
        400,
        1,
        &src_keys[..3],
    );

    let mut dst = state_with(DST_CHAIN, &[(addr_of(&relayer), 1_000)]);
    dst.bridge
        .tracked_sets
        .insert(SRC_CHAIN, tracked_set(SRC_CHAIN, 0, &src_keys, 100));
    let mut third = state_with(THIRD_CHAIN, &[(addr_of(&relayer), 1_000)]);
    third
        .bridge
        .tracked_sets
        .insert(SRC_CHAIN, tracked_set(SRC_CHAIN, 0, &src_keys, 100));

    // The named destination mints.
    apply_signed(&mut dst, DST_CHAIN, &relayer, mint_body(&cert))
        .expect("mint on intended destination applies");
    assert_eq!(dst.wrapped_balance(&recipient), Amount(400));

    // The same certificate on a third chain is refused: the
    // message destination is not that chain. (Pre-fix it
    // minted a second 400 — 800 wrapped from 400 locked.)
    assert_eq!(
        apply_signed(&mut third, THIRD_CHAIN, &relayer, mint_body(&cert)),
        Err(StateError::BridgeCertificateMismatch(
            "message destination is not this chain"
        ))
    );
    assert_eq!(third.wrapped_balance(&recipient), Amount(0));
    assert_eq!(third.bridge.minted_total, Amount(0));
    assert_eq!(dst.bridge.minted_total.0 + third.bridge.minted_total.0, 400);
}

#[test]
fn regression_e10_release_only_on_named_destination() {
    let burner = key(0x31);
    let relayer = key(0x22);
    let recipient = Address([0x07; 32]);
    let dst_keys: Vec<SigningKey> = (0xB0u8..0xB4).map(key).collect();

    // Burn on DST, release destined for SRC.
    let cert = make_cert(
        BridgeMessageKind::Burn,
        DST_CHAIN,
        SRC_CHAIN,
        &burner,
        0,
        recipient,
        400,
        1,
        &dst_keys[..3],
    );

    // THIRD has its own 400 pool and tracks DST's set: pre-fix
    // the release drained THIRD's pool.
    let mut third = state_with(THIRD_CHAIN, &[(addr_of(&relayer), 1_000)]);
    third.bridge.locked_total = Amount(400);
    third.bridge.locked_cumulative = Amount(400);
    third
        .bridge
        .tracked_sets
        .insert(DST_CHAIN, tracked_set(DST_CHAIN, 0, &dst_keys, 100));
    assert_eq!(
        apply_signed(&mut third, THIRD_CHAIN, &relayer, release_body(&cert)),
        Err(StateError::BridgeCertificateMismatch(
            "message destination is not this chain"
        ))
    );
    assert_eq!(third.balance(&recipient), Amount(0));
    assert_eq!(third.bridge.locked_total, Amount(400));
    assert_eq!(third.bridge.released_total, Amount(0));

    // The named destination (SRC) releases normally.
    let mut src = state_with(SRC_CHAIN, &[(addr_of(&relayer), 1_000)]);
    src.bridge.locked_total = Amount(400);
    src.bridge.locked_cumulative = Amount(400);
    src.bridge
        .tracked_sets
        .insert(DST_CHAIN, tracked_set(DST_CHAIN, 0, &dst_keys, 100));
    apply_signed(&mut src, SRC_CHAIN, &relayer, release_body(&cert))
        .expect("release on intended destination applies");
    assert_eq!(src.balance(&recipient), Amount(400));
    assert_eq!(src.bridge.locked_total, Amount(0));
    assert_eq!(src.bridge.released_total, Amount(400));
}

#[test]
fn regression_e10_lock_and_burn_require_this_chain_as_source() {
    let sender = key(0x41);
    let sender_addr = addr_of(&sender);
    let mut state = state_with(DST_CHAIN, &[(sender_addr, 1_000)]);

    // Lock claiming SRC as source, submitted on DST: refused.
    assert_eq!(
        apply_signed(
            &mut state,
            DST_CHAIN,
            &sender,
            TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: SRC_CHAIN,
                dest_chain_id: THIRD_CHAIN,
                recipient: Address([0x02; 32]),
                amount: Amount(100),
            }),
        ),
        Err(StateError::InvalidTransaction(
            ValidationError::InvalidBridgeOp("lock source chain is not this chain")
        ))
    );
    assert_eq!(state.balance(&sender_addr), Amount(1_000));
    assert_eq!(state.bridge.locked_total, Amount(0));

    // Burn claiming SRC as source, submitted on DST: refused
    // (before the wrapped-balance check).
    assert_eq!(
        apply_signed(
            &mut state,
            DST_CHAIN,
            &sender,
            TxBody::Bridge(BridgeOp::Burn {
                src_chain_id: SRC_CHAIN,
                dest_chain_id: THIRD_CHAIN,
                recipient: Address([0x02; 32]),
                amount: Amount(100),
            }),
        ),
        Err(StateError::InvalidTransaction(
            ValidationError::InvalidBridgeOp("burn source chain is not this chain")
        ))
    );

    // A lock naming this chain as source applies.
    apply_signed(
        &mut state,
        DST_CHAIN,
        &sender,
        TxBody::Bridge(BridgeOp::Lock {
            src_chain_id: DST_CHAIN,
            dest_chain_id: SRC_CHAIN,
            recipient: Address([0x02; 32]),
            amount: Amount(100),
        }),
    )
    .expect("lock from this chain applies");
    assert_eq!(state.balance(&sender_addr), Amount(900));
    assert_eq!(state.bridge.locked_total, Amount(100));
}

// ----------------------------------------------------------------
// E-02 [Low-Medium, DoS] Decoders bound declared counts
// ----------------------------------------------------------------

#[test]
fn regression_e02_block_decode_rejects_absurd_tx_count() {
    // Header + tx_count = u32::MAX and nothing else: pre-fix
    // this sized a Vec for ~4 billion transactions. Now it is
    // a fast LengthTooLarge.
    let hdr = header(DEV_CHAIN_ID, 0, Hash::zero());
    let mut bytes = hdr.encode();
    bytes.extend_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(
        Block::decode(&bytes),
        Err(DecodeError::LengthTooLarge {
            declared: u32::MAX as usize,
            remaining: 0,
        })
    );

    // A count that fits the remaining bytes but exceeds the
    // block cap is rejected too: MAX_BLOCK_TXS + 1 minimal
    // signed transactions (CompleteUnbond bodies).
    let k = key(0x42);
    let sender = addr_of(&k);
    let mut txs = Vec::new();
    for nonce in 0..(MAX_BLOCK_TXS as u64 + 1) {
        let tx = Transaction {
            sender,
            nonce,
            memo: Vec::new(),
            body: TxBody::CompleteUnbond,
        };
        txs.push(SignedTransaction::sign(DEV_CHAIN_ID, tx, &k));
    }
    let block = Block {
        header: hdr.clone(),
        transactions: txs,
    };
    assert_eq!(
        Block::decode(&block.encode()),
        Err(DecodeError::InvalidValue(
            "block transaction count exceeds the maximum"
        ))
    );

    // A block at the cap decodes fine.
    let block = Block {
        header: hdr,
        transactions: block.transactions[..MAX_BLOCK_TXS].to_vec(),
    };
    assert!(Block::decode(&block.encode()).is_ok());
}

#[test]
fn regression_e02_set_and_proof_decode_reject_absurd_counts() {
    // TrackedValidatorSet: chain_id || as_of || count=u32::MAX.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&SRC_CHAIN.to_be_bytes());
    bytes.extend_from_slice(&0u64.to_be_bytes());
    bytes.extend_from_slice(&u32::MAX.to_be_bytes());
    let mut r = Reader::new(&bytes);
    assert_eq!(
        TrackedValidatorSet::decode_from(&mut r),
        Err(DecodeError::LengthTooLarge {
            declared: u32::MAX as usize,
            remaining: 0,
        })
    );

    // FinalityProof: round || count=u32::MAX.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(
        FinalityProof::decode(&bytes),
        Err(DecodeError::LengthTooLarge {
            declared: u32::MAX as usize,
            remaining: 0,
        })
    );

    // SetUpdateAttestation: count=u32::MAX.
    let bytes = u32::MAX.to_be_bytes().to_vec();
    assert_eq!(
        SetUpdateAttestation::decode(&bytes),
        Err(DecodeError::LengthTooLarge {
            declared: u32::MAX as usize,
            remaining: 0,
        })
    );
}

// ----------------------------------------------------------------
// E-06 [Medium] Direct transitions are atomic
// ----------------------------------------------------------------

#[test]
fn regression_e06_transfer_recipient_overflow_is_atomic() {
    let alice = key(0xA1);
    let bob_addr = Address([0xB0; 32]);
    let mut state = state_with(DEV_CHAIN_ID, &[(addr_of(&alice), 1_000)]);
    state.accounts.insert(
        bob_addr,
        Account {
            balance: Amount(u128::MAX - 10),
            nonce: 0,
        },
    );
    let root_before = state.state_root();
    assert_eq!(
        apply_signed(
            &mut state,
            DEV_CHAIN_ID,
            &alice,
            TxBody::Transfer {
                recipient: bob_addr,
                amount: Amount(100),
            },
        ),
        Err(StateError::AmountOverflow)
    );
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.balance(&addr_of(&alice)), Amount(1_000));
    assert_eq!(state.nonce(&addr_of(&alice)), 0);
}

#[test]
fn regression_e06_bond_overflow_is_atomic() {
    let bonder = key(0x51);
    let bonder_addr = addr_of(&bonder);
    let pubkey = bonder.verifying_key().to_bytes();
    let mut state = state_with(DEV_CHAIN_ID, &[(bonder_addr, 1_000)]);
    state.bond(&bonder_addr, &pubkey, Amount(100)).unwrap();
    // Crafted near-max bonded stake: the next bond's addition
    // overflows. Pre-fix the balance was debited before the
    // checked_add failed.
    state.validators.get_mut(&bonder_addr).unwrap().bonded_stake = Amount(u128::MAX - 10);
    let root_before = state.state_root();
    assert_eq!(
        apply_signed(
            &mut state,
            DEV_CHAIN_ID,
            &bonder,
            TxBody::Bond {
                pubkey,
                amount: Amount(100),
            },
        ),
        Err(StateError::AmountOverflow)
    );
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.balance(&bonder_addr), Amount(900));

    // A failed first bond creates no validator record.
    let other = key(0x52);
    let other_addr = addr_of(&other);
    state.accounts.insert(
        other_addr,
        Account {
            balance: Amount(50),
            nonce: 0,
        },
    );
    assert!(matches!(
        apply_signed(
            &mut state,
            DEV_CHAIN_ID,
            &other,
            TxBody::Bond {
                pubkey: other.verifying_key().to_bytes(),
                amount: Amount(100),
            },
        ),
        Err(StateError::InsufficientBalance { .. })
    ));
    assert!(!state.validators.contains_key(&other_addr));
}

#[test]
fn regression_e06_claim_verify_points_overflow_is_atomic() {
    // Claimant points at u64::MAX: the award's checked_add
    // fails. Pre-fix the claim was already marked Verified
    // (and the burn debited) before the failure surfaced.
    let creator = key(0x11);
    let claimant = key(0x22);
    let verifier = key(0x33);
    let (creator_addr, claimant_addr, verifier_addr) =
        (addr_of(&creator), addr_of(&claimant), addr_of(&verifier));
    let mut state = state_with(
        DEV_CHAIN_ID,
        &[
            (creator_addr, 1_000),
            (claimant_addr, 1_000),
            (verifier_addr, 1_000),
        ],
    );
    state.current_epoch = 4;
    state.points.insert(claimant_addr, u64::MAX);

    let evidence = b"answer-x".to_vec();
    let spec = TaskSpec {
        params: TaskParams::KnownAnswer {
            function: known_answer_fn::FIBONACCI,
            input: vec![9],
            expected_output_hash: Hash::of(&evidence),
        },
    };
    let task_id = TaskRecord::derive_id(&creator_addr, state.nonce(&creator_addr), &spec);
    apply_signed(
        &mut state,
        DEV_CHAIN_ID,
        &creator,
        TxBody::Vcr(VcrOp::TaskCreate { spec }),
    )
    .unwrap();
    let claim_id = ClaimRecord::derive_id(&task_id, &claimant_addr, &evidence);
    apply_signed(
        &mut state,
        DEV_CHAIN_ID,
        &claimant,
        TxBody::Vcr(VcrOp::ClaimSubmit {
            task_id,
            evidence,
        }),
    )
    .unwrap();

    let root_before = state.state_root();
    assert_eq!(
        apply_signed(
            &mut state,
            DEV_CHAIN_ID,
            &verifier,
            TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
        ),
        Err(StateError::AmountOverflow)
    );
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.claims[&claim_id].status, ClaimStatus::Submitted);
    assert_eq!(state.balance(&claimant_addr), Amount(1_000));
    assert_eq!(state.burns.mining, Amount(0));
    assert_eq!(state.nonce(&verifier_addr), 0);
}

#[test]
fn regression_e06_bridge_lock_overflow_is_atomic() {
    let sender = key(0x41);
    let sender_addr = addr_of(&sender);
    let mut state = state_with(DST_CHAIN, &[(sender_addr, 1_000)]);
    // Crafted near-max locked totals (invariant-consistent:
    // cumulative - released == locked_total, minted == sum).
    state.bridge.locked_total = Amount(u128::MAX - 10);
    state.bridge.locked_cumulative = Amount(u128::MAX - 10);
    let root_before = state.state_root();
    assert_eq!(
        apply_signed(
            &mut state,
            DST_CHAIN,
            &sender,
            TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: DST_CHAIN,
                dest_chain_id: SRC_CHAIN,
                recipient: Address([0x02; 32]),
                amount: Amount(100),
            }),
        ),
        Err(StateError::AmountOverflow)
    );
    // Pre-fix the sender was debited before the locked-total
    // addition failed.
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.balance(&sender_addr), Amount(1_000));
    assert!(state.bridge.locks.is_empty());
}

#[test]
fn regression_e06_bridge_mint_overflow_is_atomic() {
    let relayer = key(0x22);
    let recipient = Address([0x02; 32]);
    let src_keys: Vec<SigningKey> = (0xA0u8..0xA4).map(key).collect();
    let cert = make_cert(
        BridgeMessageKind::Lock,
        SRC_CHAIN,
        DST_CHAIN,
        &key(0x21),
        0,
        recipient,
        100,
        1,
        &src_keys[..3],
    );
    let mut dst = state_with(DST_CHAIN, &[(addr_of(&relayer), 1_000)]);
    dst.bridge
        .tracked_sets
        .insert(SRC_CHAIN, tracked_set(SRC_CHAIN, 0, &src_keys, 100));
    // Crafted near-max minted/locked-seen (invariant holds).
    dst.bridge.minted_total = Amount(u128::MAX - 10);
    dst.bridge.locked_seen = Amount(u128::MAX - 10);
    dst.bridge
        .wrapped
        .insert(recipient, Amount(u128::MAX - 10));
    let root_before = dst.state_root();
    assert_eq!(
        apply_signed(&mut dst, DST_CHAIN, &relayer, mint_body(&cert)),
        Err(StateError::AmountOverflow)
    );
    // Pre-fix locked_seen/minted_total were already assigned
    // when the wrapped addition failed.
    assert_eq!(dst.state_root(), root_before);
    assert!(dst.bridge.processed.is_empty());
}

#[test]
fn regression_e06_settlement_overflow_is_atomic() {
    // Two earners in epoch 0; one's balance is crafted near
    // max so its settlement credit overflows. The other
    // earner must not be credited either, and the epoch must
    // not advance.
    let rich = Address([0x01; 32]);
    let poor = Address([0x02; 32]);
    let mut state = state_with(DEV_CHAIN_ID, &[(rich, 1_000), (poor, 1_000)]);
    state.accounts.get_mut(&rich).unwrap().balance = Amount(u128::MAX - 10);
    state.epoch_points.insert((0, rich), 1);
    state.epoch_points.insert((0, poor), 1);
    state.advance_epoch(1, 100).unwrap();
    state.advance_epoch(2, 200).unwrap();
    let root_before = state.state_root();
    assert_eq!(
        state.advance_epoch(3, 300),
        Err(StateError::AmountOverflow)
    );
    assert_eq!(state.state_root(), root_before);
    assert_eq!(state.current_epoch, 2);
    assert_eq!(state.balance(&poor), Amount(1_000));
    assert_eq!(state.issued_total, Amount(0));
}

// ----------------------------------------------------------------
// E-07 [Medium] apply_block checks version and tx count
// ----------------------------------------------------------------

#[test]
fn regression_e07_apply_block_rejects_wrong_protocol_version() {
    let proposer = key(0x09);
    let mut state = state_with(DEV_CHAIN_ID, &[(addr_of(&proposer), 1_000)]);
    let ctx = BlockContext {
        chain_id: DEV_CHAIN_ID,
        prev_height: None,
        prev_hash: Hash::zero(),
    };
    // Positive control: the well-formed block applies.
    let block = build_block(&state, vec![], 0, Hash::zero(), &proposer);
    let mut ok_state = state.clone();
    ok_state.apply_block(&block, &ctx).expect("valid block applies");

    // The same block with protocol_version bumped: rejected
    // at the version check, state untouched.
    let mut bad = block.clone();
    bad.header.protocol_version = PROTOCOL_VERSION + 1;
    let root_before = state.state_root();
    assert_eq!(
        state.apply_block(&bad, &ctx),
        Err(BlockError::WrongProtocolVersion {
            expected: PROTOCOL_VERSION,
            got: PROTOCOL_VERSION + 1,
        })
    );
    assert_eq!(state.state_root(), root_before);
}

#[test]
fn regression_e07_apply_block_rejects_too_many_transactions() {
    let proposer = key(0x09);
    let sender = key(0x0A);
    let mut state = state_with(
        DEV_CHAIN_ID,
        &[(addr_of(&proposer), 1_000), (addr_of(&sender), 1_000_000)],
    );
    let ctx = BlockContext {
        chain_id: DEV_CHAIN_ID,
        prev_height: None,
        prev_hash: Hash::zero(),
    };
    let mut txs = Vec::new();
    for nonce in 0..(MAX_BLOCK_TXS as u64 + 1) {
        let tx = Transaction {
            sender: addr_of(&sender),
            nonce,
            memo: Vec::new(),
            body: TxBody::Transfer {
                recipient: addr_of(&proposer),
                amount: Amount(1),
            },
        };
        txs.push(SignedTransaction::sign(DEV_CHAIN_ID, tx, &sender));
    }
    let block = Block {
        header: BlockHeader {
            protocol_version: PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height: 0,
            prev_hash: Hash::zero(),
            tx_root: Block::compute_tx_root(&txs),
            state_root: Hash::zero(),
            timestamp: 1_800_000_000,
            proposer: addr_of(&proposer),
            proposer_pubkey: proposer.verifying_key().to_bytes(),
            nonce: 0,
            target: [0xFF; 32],
        },
        transactions: txs,
    };
    let root_before = state.state_root();
    assert_eq!(
        state.apply_block(&block, &ctx),
        Err(BlockError::TooManyTransactions {
            count: MAX_BLOCK_TXS + 1,
            max: MAX_BLOCK_TXS,
        })
    );
    assert_eq!(state.state_root(), root_before);
}

#[test]
fn regression_e10_signed_tx_for_another_chain_is_refused() {
    // A transaction signed under a foreign chain id never
    // applies here, even when the caller presents that chain
    // id as the verification chain.
    let alice = key(0xA1);
    let mut state = state_with(DEV_CHAIN_ID, &[(addr_of(&alice), 1_000)]);
    let tx = Transaction {
        sender: addr_of(&alice),
        nonce: 0,
        memo: Vec::new(),
        body: TxBody::Transfer {
            recipient: Address([0x02; 32]),
            amount: Amount(10),
        },
    };
    let foreign = DEV_CHAIN_ID + 999;
    let stx = SignedTransaction::sign(foreign, tx, &alice);
    assert_eq!(
        state.apply_signed_transaction(&stx, foreign),
        Err(StateError::WrongChainId {
            expected: DEV_CHAIN_ID,
            got: foreign,
        })
    );
    assert_eq!(state.balance(&addr_of(&alice)), Amount(1_000));
}
