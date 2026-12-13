//! One simulated chain: a real `State` plus a real validator set,
//! producing real finalized blocks with real precommit quorums.
//!
//! A `SimChain` is the smallest honest stand-in for a chain: it
//! applies transactions through the real state machine
//! (`State::apply_block`, whole-block validation), builds blocks
//! with real Merkle transaction roots, and finalizes them with
//! real Ed25519 precommits from its validators. Nothing here is
//! mocked: a certificate built from a `SimChain` block verifies
//! through the same `verify_finality_proof` and
//! `verify_merkle_proof` a real node would use. The only
//! simulation is the consensus step itself — validators sign
//! immediately, with no rounds, no gossip, and no network —
//! which is exactly the Phase 2 sim harness's model, minus the
//! harness.

use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;
use sicash_consensus::{
    quorum_threshold, FinalizedBlock, SignedVote, ValidatorSet, Vote, VoteType,
};
use sicash_core::{
    bridge::{SetUpdateAttestation, TrackedValidator, TrackedValidatorSet},
    Address, Amount, Block, BlockContext, BlockError, BlockHeader, Genesis, Hash,
    SignedTransaction, State, StateError,
};

use crate::pair::BridgeError;

/// A simulated chain: state + validator set + finalized history.
///
/// Heights start at 0 (an empty finalized genesis block). Block
/// timestamps are deterministic (`1_800_000_000 + height`): no
/// wall clock anywhere in the simulation.
#[derive(Debug)]
pub struct SimChain {
    /// Chain id (part of every block header and signature).
    pub chain_id: u64,
    /// The chain's state. Bridge accounting lives here and is
    /// committed to by the state root.
    pub state: State,
    /// The validator set, snapshotted from the state at setup
    /// and refreshed by [`SimChain::rotate_validators`]. The
    /// set in effect at a height is what finalizes that
    /// height's blocks; a set change takes effect at the next
    /// height boundary (ADR-002 model), so the block that
    /// commits a rotation is still finalized by the old set.
    pub validators: ValidatorSet,
    /// Validator signing keys, by validator address. The set is
    /// in address order; the keys are keyed the same way, so the
    /// i-th validator's vote is always signed by the i-th
    /// validator's key (signing with the wrong key is exactly the
    /// failure `verify_finality_proof` catches).
    validator_keys: BTreeMap<Address, SigningKey>,
    /// Height of the last finalized block.
    pub height: u64,
    /// Hash of the last finalized block.
    pub prev_hash: Hash,
    /// Finalized blocks, in height order (genesis first).
    pub finalized: Vec<FinalizedBlock>,
    /// The set-update attestation for the most recent rotation
    /// (audit fix E-09): the OLD validator set's quorum
    /// signature over the new set's hash bound to the rotation
    /// header, produced inside `rotate_validators` while the
    /// old keys are still at hand. `None` until the first
    /// rotation. The pair delivers it with the set update; a
    /// destination rejects a rotation update without it.
    pub last_set_attestation: Option<SetUpdateAttestation>,
}

impl SimChain {
    /// Build a chain: fund `funded` accounts, bond `validators`
    /// (each a key plus a stake, funded from its own balance —
    /// fund the validator addresses in `funded` first), snapshot
    /// the validator set, and finalize an empty genesis block.
    pub fn new(
        chain_id: u64,
        funded: &[(Address, u128)],
        validators: &[(SigningKey, u128)],
    ) -> Result<Self, BridgeError> {
        let mut genesis = Genesis::empty(chain_id);
        for (addr, amount) in funded {
            genesis.initial_balances.insert(*addr, Amount(*amount));
        }
        let mut state = genesis.into_state();
        for (key, stake) in validators {
            let pubkey = key.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pubkey);
            state
                .bond(&addr, &pubkey, Amount(*stake))
                .map_err(BridgeError::State)?;
        }
        let validator_set = ValidatorSet::from_state(&state);
        let keys = validators
            .iter()
            .map(|(k, _)| {
                (
                    Address::from_pubkey(&k.verifying_key().to_bytes()),
                    k.clone(),
                )
            })
            .collect();
        let mut chain = Self {
            chain_id,
            state,
            validators: validator_set,
            validator_keys: keys,
            height: 0,
            prev_hash: Hash::zero(),
            finalized: Vec::new(),
            last_set_attestation: None,
        };
        // Empty finalized genesis block at height 0, so every
        // later block has a parent.
        let genesis_block = chain.build_block_at(0, vec![])?;
        chain.finalize_block(genesis_block)?;
        Ok(chain)
    }

    /// The chain's total voting power.
    pub fn total_power(&self) -> u128 {
        self.validators.total_power()
    }

    /// The validator set currently in effect on this chain, in
    /// light-client (tracked) form: address, public key, and
    /// power, as of this height. What a destination chain stores
    /// when it tracks this chain (ADR-055).
    pub fn tracked_set(&self) -> TrackedValidatorSet {
        let validators = self
            .validators
            .validators
            .iter()
            .map(|v| {
                let key = self
                    .validator_keys
                    .get(&v.address)
                    .expect("every validator has its signing key");
                TrackedValidator {
                    address: v.address,
                    public_key: key.verifying_key().to_bytes(),
                    power: v.bonded_stake.0,
                }
            })
            .collect();
        TrackedValidatorSet::new(self.chain_id, self.height, validators)
            .expect("a sim chain's own validator set is well-formed")
    }

    /// Advance the chain by `n` empty finalized blocks (no
    /// transactions). Used by tests to age the chain past the
    /// light-client staleness bound without doing real work.
    pub fn advance_empty_blocks(&mut self, n: u64) -> Result<(), BridgeError> {
        for _ in 0..n {
            let block = self.build_block(vec![])?;
            self.finalize_block(block)?;
        }
        Ok(())
    }

    /// Rotate the validator set: replace the bonded set with
    /// `new_validators` (key + stake each). The rotation is
    /// applied to the state immediately, and the next finalized
    /// block's state root commits it — but that block is still
    /// finalized by the OLD set (set changes take effect at the
    /// next height boundary, ADR-002 model), so a destination
    /// tracking this chain can learn the new set from that block
    /// through a proven set update. Returns the finalized
    /// rotation block. The caller must deliver the set update
    /// before mints from post-rotation blocks can verify.
    ///
    /// Simulation note: there is no staking transaction type,
    /// so the bond/unbond happens directly in state here, and
    /// the rotation block itself is empty — the header's state
    /// root is the attestation, not a transaction. The old
    /// validators are unbonded in full (their stake enters the
    /// unbonding delay; it is not returned).
    pub fn rotate_validators(
        &mut self,
        new_validators: &[(SigningKey, u128)],
    ) -> Result<FinalizedBlock, BridgeError> {
        // Unbond the old validators IN FULL — by their CURRENT
        // bonded stake in the state, not the snapshot's amounts:
        // the snapshot predates the blocks finalized since setup,
        // and each finalized block's proposer earned the Phase 13
        // PoW block reward (+5) into bonded stake, so the
        // snapshot amount is stale (unbonding only 100 would
        // leave the proposer with 5+ bonded and still in the
        // set). A zero current stake unbond is skipped (there is
        // nothing to unbond).
        let old: Vec<Address> = self
            .validators
            .validators
            .iter()
            .map(|v| v.address)
            .collect();
        for addr in &old {
            let current = self
                .state
                .validators
                .get(addr)
                .map(|r| r.bonded_stake)
                .unwrap_or(Amount(0));
            if current.0 > 0 {
                self.state
                    .unbond(addr, current)
                    .map_err(BridgeError::State)?;
            }
        }
        for (key, stake) in new_validators {
            let addr = Address::from_pubkey(&key.verifying_key().to_bytes());
            let acc = self.state.accounts.entry(addr).or_default();
            acc.balance = Amount(acc.balance.0 + stake + 1_000);
            self.state
                .bond(&addr, &key.verifying_key().to_bytes(), Amount(*stake))
                .map_err(BridgeError::State)?;
        }
        // Finalized by the OLD set (`self.validators` is still
        // the old set here); the new set takes effect afterwards.
        // The rotation block is proposed by a NEW validator (see
        // `build_block_at_as`): the PoW block reward (+5) then
        // lands on the new set, and no old validator is
        // re-bonded by proposing it.
        let block = match new_validators.first() {
            Some((key, _)) => {
                let pubkey = key.verifying_key().to_bytes();
                self.build_block_at_as(
                    self.height + 1,
                    Address::from_pubkey(&pubkey),
                    pubkey,
                    vec![],
                )?
            }
            // No new validators: fall back to the default
            // proposer (an old validator may re-bond with the
            // block reward — an empty rotation has no new set to
            // keep clean anyway).
            None => self.build_block(vec![])?,
        };
        let finalized = self.finalize_block(block)?;
        // Audit fix E-09: the OLD set attests the handover.
        // Capture its keys before the refresh below replaces
        // them, then sign the attestation over the new set
        // (as of the rotation height) bound to the rotation
        // header — the signature a destination's state machine
        // now requires before it installs the new set.
        let old_keys: Vec<SigningKey> = self.validator_keys.values().cloned().collect();
        self.validators = ValidatorSet::from_state(&self.state);
        self.validator_keys = new_validators
            .iter()
            .map(|(k, _)| {
                (
                    Address::from_pubkey(&k.verifying_key().to_bytes()),
                    k.clone(),
                )
            })
            .collect();
        let new_set = self.tracked_set();
        self.last_set_attestation = Some(SetUpdateAttestation::sign(
            self.chain_id,
            &finalized.block.header,
            &new_set,
            &old_keys,
        ));
        Ok(finalized)
    }

    /// Sign a set-update attestation with the CURRENT validator
    /// keys (audit fix E-09): for refresh updates, where the
    /// set is unchanged and only its `as_of_height` advances,
    /// the current set attests its own set hash for the newer
    /// header. Rotation updates use `last_set_attestation`
    /// instead — the OLD set signs those.
    pub fn sign_set_attestation(
        &self,
        header: &BlockHeader,
        new_set: &TrackedValidatorSet,
    ) -> SetUpdateAttestation {
        let keys: Vec<SigningKey> = self.validator_keys.values().cloned().collect();
        SetUpdateAttestation::sign(self.chain_id, header, new_set, &keys)
    }

    /// Build a block at the next height carrying `txs`, with the
    /// state root after applying them to a scratch copy. Does not
    /// apply anything to this chain (see `finalize_block`).
    fn build_block(&self, txs: Vec<SignedTransaction>) -> Result<Block, BridgeError> {
        self.build_block_at(self.height + 1, txs)
    }

    /// Build a block at an explicit height (the genesis block is
    /// height 0; every later block is `height + 1`). The proposer
    /// is the first validator of the set in effect.
    fn build_block_at(
        &self,
        height: u64,
        txs: Vec<SignedTransaction>,
    ) -> Result<Block, BridgeError> {
        let proposer = self
            .validators
            .validators
            .first()
            .map(|v| v.address)
            .unwrap_or(Address([0u8; 32]));
        let proposer_pubkey = self
            .validator_keys
            .get(&proposer)
            .map(|k| k.verifying_key().to_bytes())
            .unwrap_or([0u8; 32]);
        self.build_block_at_as(height, proposer, proposer_pubkey, txs)
    }

    /// Build a block at an explicit height with an explicit
    /// proposer. `rotate_validators` uses this to propose the
    /// rotation block with a NEW validator: the PoW block reward
    /// (+5, Phase 13) then lands on the new set instead of
    /// re-bonding an old validator that was just fully unbonded
    /// (an old proposer would come back into the set with 5
    /// bonded, and a second unbond is impossible while the first
    /// is still pending — `UnbondAlreadyPending`).
    fn build_block_at_as(
        &self,
        height: u64,
        proposer: Address,
        proposer_pubkey: [u8; 32],
        txs: Vec<SignedTransaction>,
    ) -> Result<Block, BridgeError> {
        let mut scratch = self.state.clone();
        // Phase 12 (ADR-088) + Phase 13: mirror
        // `State::apply_block` exactly — evaluate the transition
        // from the pre-block state, bring the scratch to the
        // block's epoch, apply the transactions, then credit the
        // PoW block reward (5 in PoW mode, 0 in PoS mode) —
        // otherwise the header's state root differs from what
        // validators compute. The reward credit needs the
        // proposer's REAL pubkey (a zero pubkey would make
        // `finalize_block`'s `apply_block` fail with
        // `PubkeyAddressMismatch` — but only when the reward is
        // positive: a zero reward is a no-op before pubkey
        // validation (ADR-092), so PoS blocks (reward 0) apply
        // with any pubkey. The real pubkey is still required
        // for PoW blocks, where the reward is 5.
        scratch.evaluate_transition_for_height(height);
        scratch
            .advance_to_height(height)
            .map_err(BridgeError::State)?;
        for stx in &txs {
            scratch
                .apply_signed_transaction(stx, self.chain_id)
                .map_err(BridgeError::State)?;
        }
        let reward = scratch.block_reward_for_height(height);
        scratch
            .credit_block_reward(&proposer, &proposer_pubkey, Amount(reward as u128))
            .map_err(BridgeError::State)?;
        Ok(Block {
            header: sicash_core::BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: self.chain_id,
                height,
                prev_hash: self.prev_hash,
                tx_root: Block::compute_tx_root(&txs),
                state_root: scratch.state_root(),
                timestamp: 1_800_000_000 + height,
                proposer,
                proposer_pubkey,
                // Bridge test blocks are BFT, not mined.
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: txs,
        })
    }

    /// Apply a block built by `build_block` and finalize it with
    /// a precommit quorum from this chain's validators (walked in
    /// address order until the quorum threshold is reached).
    /// Returns the finalized block. This is the only path that
    /// advances the chain.
    fn finalize_block(&mut self, block: Block) -> Result<FinalizedBlock, BridgeError> {
        let ctx = if block.header.height == 0 {
            BlockContext {
                chain_id: self.chain_id,
                prev_height: None,
                prev_hash: Hash::zero(),
            }
        } else {
            BlockContext {
                chain_id: self.chain_id,
                prev_height: Some(self.height),
                prev_hash: self.prev_hash,
            }
        };
        self.state
            .apply_block(&block, &ctx)
            .map_err(BridgeError::Block)?;
        let block_hash = block.hash();
        let need = quorum_threshold(self.validators.total_power());
        let mut power: u128 = 0;
        let mut precommits = Vec::new();
        for validator in self.validators.validators.iter() {
            if power >= need {
                break;
            }
            let key = self
                .validator_keys
                .get(&validator.address)
                .expect("every validator has its signing key");
            let vote = Vote {
                voter: validator.address,
                height: block.header.height,
                round: 0,
                vote_type: VoteType::Precommit,
                block_hash: Some(block_hash),
            };
            precommits.push(SignedVote::sign(self.chain_id, vote, key));
            power += validator.bonded_stake.0;
        }
        debug_assert!(power >= need, "validator set must be able to reach quorum");
        let finalized = FinalizedBlock {
            block,
            precommits,
            evidence: Vec::new(),
        };
        self.height = finalized.block.header.height;
        self.prev_hash = block_hash;
        self.finalized.push(finalized.clone());
        Ok(finalized)
    }

    /// Submit one signed transaction: build a block carrying it,
    /// apply it, and finalize it with a precommit quorum.
    /// Returns the finalized block that contains the transaction.
    pub fn submit(&mut self, stx: SignedTransaction) -> Result<FinalizedBlock, BridgeError> {
        let block = self.build_block(vec![stx])?;
        self.finalize_block(block)
    }

    /// The finalized block containing `tx_hash`, if any.
    pub fn finalized_block_containing(&self, tx_hash: &Hash) -> Option<&FinalizedBlock> {
        self.finalized.iter().find(|fb| {
            fb.block
                .transactions
                .iter()
                .any(|stx| stx.hash() == *tx_hash)
        })
    }

    /// The index of `tx_hash` in its finalized block's
    /// transactions, if the transaction is in a finalized block.
    pub fn finalized_tx_index(&self, tx_hash: &Hash) -> Option<(usize, usize)> {
        self.finalized.iter().enumerate().find_map(|(bi, fb)| {
            fb.block
                .transactions
                .iter()
                .position(|stx| stx.hash() == *tx_hash)
                .map(|ti| (bi, ti))
        })
    }
}

/// Errors that can surface from a chain operation. Re-exported
/// through [`BridgeError`] in `pair.rs`; kept here only so the
/// `State`/`Block` error types stay visible at the call sites.
impl From<StateError> for BridgeError {
    fn from(e: StateError) -> Self {
        BridgeError::State(e)
    }
}

impl From<BlockError> for BridgeError {
    fn from(e: BlockError) -> Self {
        BridgeError::Block(e)
    }
}
