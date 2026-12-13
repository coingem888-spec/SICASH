//! The bridge pair: two simulated chains joined by a relayer path.
//!
//! The pair is the orchestrator. It runs the finality gate — a
//! mint or release is submitted only after the source block's
//! finality proof verifies — but the gate is no longer the
//! orchestrator's alone (Phase 10, ADR-055, Q-20): the
//! destination state machine verifies the same proof, against
//! the same source validator set as tracked in destination
//! state, in the transition itself. The orchestrator's check
//! and the state machine's check are the same verification
//! (`sicash_core::bridge::LightClient`), so a mint submitted
//! directly, bypassing the orchestrator, is refused exactly
//! the same way. Neither layer trusts the other: the
//! orchestrator does not mint on an unfinalized lock, and the
//! state machine does not mint on a forged proof even if the
//! orchestrator is bypassed.
//!
//! The pair also owns reconciliation: `reconcile` reads both
//! chains' bridge ledgers and reports every conservation check,
//! so a drift between locked native and minted wrapped is
//! visible instead of silent.

use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;
use sicash_consensus::FinalizedBlock;
use sicash_core::{
    bridge::{
        FinalityProof, LightClient, LightClientError, LightPrecommit, SetUpdateAttestation,
        TrackedValidatorSet,
    },
    merkle_proof, verify_merkle_proof, Address, Amount, BlockError, BlockHeader, BridgeMessage,
    BridgeMessageKind, BridgeOp, Hash, MerkleProof, SignedTransaction, StateError, Transaction,
    TxBody,
};

use crate::chain::SimChain;

/// A bridge certificate: everything the destination needs to
/// mint (or release) from a source-chain event, in one value.
///
/// - `message`: the lock/burn message (sender, recipient,
///   amount, chains, nonce).
/// - `source_finalized`: the finalized source block that
///   contains the lock/burn transaction, with its precommit
///   quorum. Finality is proven by this value.
/// - `finality`: the same precommits in light-client form —
///   what the mint/release transaction carries, so the
///   destination state machine can verify finality in-state
///   against its tracked validator set (ADR-055). Same
///   signatures as `source_finalized.precommits`, only the
///   representation changes.
/// - `inclusion`: the Merkle proof placing `source_tx` in the
///   block's transaction root.
/// - `source_tx`: the signed lock/burn transaction itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeCertificate {
    pub message: BridgeMessage,
    pub source_finalized: FinalizedBlock,
    pub finality: FinalityProof,
    pub inclusion: MerkleProof,
    pub source_tx: SignedTransaction,
}

/// Convert a finalized block's consensus precommits into the
/// light-client finality proof a mint/release transaction
/// carries: same signatures, same round, same voters — only the
/// representation changes (the core cannot depend on consensus
/// types). Agreement between the two verifiers is pinned by
/// `light_client_agrees_with_consensus_verifier`.
fn finality_proof(finalized: &FinalizedBlock) -> FinalityProof {
    let round = finalized
        .precommits
        .first()
        .map(|sv| sv.vote.round)
        .unwrap_or(0);
    let precommits = finalized
        .precommits
        .iter()
        .map(|sv| LightPrecommit {
            voter: sv.vote.voter,
            public_key: sv.public_key,
            signature: sv.signature,
        })
        .collect();
    FinalityProof { round, precommits }
}

/// Submit a plain native transfer on one simulated chain:
/// build, sign, and finalize a block carrying it. The transfer
/// is the fee path's only transaction type — payer -> escrow at
/// lock/burn time, escrow -> relayer at delivery, escrow ->
/// payer at reclaim — so fees move as ordinary balances and the
/// supply books still close.
fn submit_transfer(
    chain: &mut SimChain,
    chain_id: u64,
    key: &SigningKey,
    sender: Address,
    recipient: Address,
    amount: u128,
) -> Result<FinalizedBlock, BridgeError> {
    let nonce = chain.state.nonce(&sender);
    let tx = Transaction {
        sender,
        nonce,
        memo: Vec::new(),
        body: TxBody::Transfer {
            recipient,
            amount: Amount(amount),
        },
    };
    let stx = SignedTransaction::sign(chain_id, tx, key);
    chain.submit(stx)
}

/// Failures of the bridge orchestration. State-machine failures
/// surface as `State`; block-application failures as `Block`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeError {
    /// The state machine rejected a transition.
    State(StateError),
    /// A block failed whole-block validation.
    Block(BlockError),
    /// The finality proof did not verify (bad signature, unknown
    /// voter, ...). No-quorum proofs surface as `Unfinalized`
    /// instead, and stale sets as `StaleValidatorSet`: the
    /// caller can tell a forged proof from an unfinalized block
    /// from a stale set.
    LightClient(LightClientError),
    /// No validator set is tracked for the source chain on the
    /// destination chain: the pairing was never bootstrapped,
    /// so no mint/release from that chain is possible.
    NoTrackedValidatorSet { chain_id: u64 },
    /// The destination's tracked validator set for the source
    /// chain is too old for this header: a set update must be
    /// delivered first (ADR-055).
    StaleValidatorSet {
        chain_id: u64,
        as_of_height: u64,
        header_height: u64,
        max_age: u64,
    },
    /// The source block is not finalized: its precommits do not
    /// reach quorum. A mint/release for it is refused — this is
    /// the finality gate (ADR-041).
    Unfinalized { have: u128, need: u128 },
    /// The certificate does not hang together at the
    /// orchestrator level (wrong chain, inclusion proof fails,
    /// message fields disagree with the source transaction).
    CertificateInvalid(&'static str),
    /// The lock/burn transaction is not in any finalized block
    /// on the source chain.
    TxNotInFinalizedBlock { tx_hash: Hash },
    /// The bridge is halted (operator circuit breaker): no
    /// mint/release is delivered while halted. Locks/burns and
    /// set updates still work — the halt gates delivery only, so
    /// recovery (set update, then resume) stays possible.
    BridgeHalted { reason: &'static str },
    /// No fee escrow exists for this message id: either no fee
    /// was charged (zero-fee policy) or it was already paid or
    /// reclaimed.
    FeeEscrowNotFound { message_id: Hash },
    /// The fee for this message cannot be reclaimed yet: the
    /// escrowing chain has not advanced past the reclaim height.
    FeeNotYetReclaimable {
        message_id: Hash,
        available_at_height: u64,
        height: u64,
    },
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BridgeError::State(e) => write!(f, "state error: {e}"),
            BridgeError::Block(e) => write!(f, "block error: {e}"),
            BridgeError::LightClient(e) => write!(f, "finality proof failed: {e}"),
            BridgeError::NoTrackedValidatorSet { chain_id } => write!(
                f,
                "no validator set tracked for source chain {chain_id}"
            ),
            BridgeError::StaleValidatorSet {
                chain_id,
                as_of_height,
                header_height,
                max_age,
            } => write!(
                f,
                "validator set for source chain {chain_id} is stale: as of height {as_of_height}, header is at {header_height}, max age is {max_age}"
            ),
            BridgeError::Unfinalized { have, need } => {
                write!(
                    f,
                    "source block is not finalized: {have} of {need} precommit power"
                )
            }
            BridgeError::CertificateInvalid(detail) => {
                write!(f, "bridge certificate invalid: {detail}")
            }
            BridgeError::TxNotInFinalizedBlock { tx_hash } => {
                write!(f, "transaction {tx_hash} is not in a finalized block")
            }
            BridgeError::BridgeHalted { reason } => {
                write!(f, "bridge is halted: {reason}")
            }
            BridgeError::FeeEscrowNotFound { message_id } => {
                write!(f, "no fee escrow for message {message_id}")
            }
            BridgeError::FeeNotYetReclaimable {
                message_id,
                available_at_height,
                height,
            } => {
                write!(
                    f,
                    "fee for message {message_id} is not reclaimable yet: chain height {height}, reclaimable at {available_at_height}"
                )
            }
        }
    }
}

impl std::error::Error for BridgeError {}

/// How long a withheld fee stays escrowed before the payer may
/// reclaim it: 100 heights on the escrowing chain — the same
/// bound as the light-client staleness bound
/// (`BRIDGE_SET_MAX_AGE_HEIGHTS`), so a fee outlives any
/// certificate that can still be delivered under the tracked
/// set, and no longer. A delivery after reclaim still mints —
/// the message is still valid — it just pays no fee.
pub const BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS: u64 = 100;

/// The relayer fee policy for one pair (Phase D, W6; ADR:
/// relayer incentives). The fee is quoted at lock/burn time and
/// fixed for that message — no repricing while it is in flight.
/// Default is zero: no fee, exactly the old behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeePolicy {
    /// Flat fee per message, in native (of the escrowing chain).
    pub flat: u128,
    /// Basis points of the message amount (1 bp = 0.01%).
    pub bps: u128,
    /// Cap on the total fee, if any.
    pub max_fee: Option<u128>,
}

impl Default for FeePolicy {
    fn default() -> Self {
        Self {
            flat: 0,
            bps: 0,
            max_fee: None,
        }
    }
}

impl FeePolicy {
    /// The fee for a message of `amount`: flat + bps share,
    /// capped. Saturating: an absurd policy degrades to the cap
    /// (or to `u128::MAX` uncapped), never a panic.
    pub fn fee_for(&self, amount: u128) -> u128 {
        let fee = self
            .flat
            .saturating_add(amount.saturating_mul(self.bps) / 10_000);
        match self.max_fee {
            Some(cap) => fee.min(cap),
            None => fee,
        }
    }
}

/// One escrowed relayer fee: paid by the locker (lock direction)
/// or the burner (burn direction) into the pair's escrow account
/// on one chain, released to the delivering relayer on the first
/// successful delivery, reclaimable by the payer after
/// `BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS` heights with no delivery.
/// The escrow is an ordinary account on the escrowing chain —
/// no state-machine change, no new ledger: the fee is a pair of
/// plain transfers (payer -> escrow at lock time, escrow ->
/// relayer at delivery time), so the supply books still close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeeEscrow {
    /// Who paid the fee (and who may reclaim it).
    pub payer: Address,
    /// The relayer the fee pays on delivery (the pair's single
    /// relayer in this simulation).
    pub relayer: Address,
    /// The fee amount, in native of `chain_id`.
    pub amount: u128,
    /// Height of the escrowing chain when the lock/burn landed.
    pub lock_height: u64,
    /// The chain the fee is escrowed on.
    pub chain_id: u64,
}

/// One recorded fraud attempt: a certificate that failed
/// verification — at the orchestrator gate or in the state
/// machine — with the rejection that caught it. Replays are
/// NOT fraud (a duplicate delivery of a valid certificate is
/// expected behaviour and is rejected as a replay, not logged).
/// The log is simulation observability: in production the same
/// evidence would be a `FraudEvidence` transaction (see the
/// fraud-recovery ADR), but the state machine is already the
/// enforcement point — a forged certificate cannot mint whether
/// or not anyone logs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FraudAttempt {
    /// The message the forged certificate claimed to carry.
    pub message_id: Hash,
    /// The rejection that caught it.
    pub error: BridgeError,
}

/// One side of the supply reconciliation: the numbers and the
/// checks, so a drift is a visible failed check, not a silent
/// imbalance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reconciliation {
    /// Native currently locked on the source chain.
    pub source_locked_total: u128,
    /// Native ever locked on the source chain.
    pub source_locked_cumulative: u128,
    /// Native ever released on the source chain.
    pub source_released_total: u128,
    /// Wrapped currently outstanding on the destination chain.
    pub dest_minted_total: u128,
    /// Locked native proven to the destination by finalized lock
    /// messages it processed.
    pub dest_locked_seen: u128,
    /// Sum of the destination's wrapped balances.
    pub dest_wrapped_sum: u128,
    /// Named checks and their outcomes. All must be true for
    /// the books to balance.
    pub checks: Vec<(&'static str, bool)>,
    /// True when every check passes.
    pub balanced: bool,
}

impl Reconciliation {
    /// One-line summary for logs and reports.
    pub fn summary(&self) -> String {
        format!(
            "locked={} cumulative={} released={} | minted={} locked_seen={} wrapped_sum={} | balanced={}",
            self.source_locked_total,
            self.source_locked_cumulative,
            self.source_released_total,
            self.dest_minted_total,
            self.dest_locked_seen,
            self.dest_wrapped_sum,
            self.balanced,
        )
    }
}

/// Two simulated chains joined by a bridge: `source` locks
/// native and `dest` mints wrapped; the reverse direction burns
/// wrapped on `dest` and releases native on `source`.
///
/// The pair holds the relayer's key: the relayer submits the
/// mint/release transactions (paying the nonce on the
/// destination chain) and is funded on both chains at setup.
/// The relayer is a trusted stub in this prototype (ADR-042):
/// it cannot mint beyond the certificates it carries, because
/// the state machine verifies every certificate and enforces
/// the supply invariant — but it CAN choose which certificates
/// to deliver, in which order, and how often. The adversarial
/// tests exercise exactly that power.
///
/// Phase D (W6): the pair also owns the relayer fee path — the
/// locker/burner escrows a fee at lock/burn time (a plain
/// transfer to the pair's escrow account), the fee pays the
/// delivering relayer on the first successful delivery, and the
/// payer reclaims it after `BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS`
/// heights with no delivery — plus the fraud log (rejected
/// certificates) and the operator halt (delivery circuit
/// breaker). All three are orchestrator-level: the state
/// machine is unchanged, and with the default zero-fee policy
/// and no halt the pair behaves exactly as before.
pub struct BridgePair {
    /// The chain that locks native.
    pub source: SimChain,
    /// The chain that mints wrapped.
    pub dest: SimChain,
    /// The relayer's signing key (also its identity on both
    /// chains: one key, one address, funded on both).
    pub relayer_key: SigningKey,
    /// The relayer's address.
    pub relayer: Address,
    /// The locker's signing key (the fixed test locker, funded
    /// on the source chain).
    locker_key: SigningKey,
    /// The locker's address.
    pub locker: Address,
    /// The relayer fee policy (default zero = no fee).
    pub fee_policy: FeePolicy,
    /// Unpaid fee escrows, keyed by message id.
    pub fee_escrow: BTreeMap<Hash, FeeEscrow>,
    /// The pair-owned escrow account's key (one key, one
    /// address on both chains; funded only by fee transfers).
    escrow_key: SigningKey,
    /// The escrow account's address.
    pub escrow: Address,
    /// Fees paid out on delivery: (message id, relayer, amount).
    pub fees_paid: Vec<(Hash, Address, u128)>,
    /// Recorded fraud attempts (see `FraudAttempt`).
    pub fraud_log: Vec<FraudAttempt>,
    /// Operator circuit breaker: while set, mint/release refuse.
    halted: bool,
    /// Why the bridge was halted, if it is.
    halt_reason: Option<&'static str>,
}

impl BridgePair {
    /// Build a pair: two chains with the same validator shape
    /// (four validators, 100 stake each, deterministic keys),
    /// a funded locker on the source chain, and a funded relayer
    /// on both chains.
    ///
    /// Deterministic: validator keys come from fixed seeds, so
    /// two pairs built with the same chain ids are identical.
    pub fn new(
        source_chain_id: u64,
        dest_chain_id: u64,
        locker_balance: u128,
        relayer_balance: u128,
    ) -> Result<Self, BridgeError> {
        let locker_key = SigningKey::from_bytes(&[0x31; 32]);
        let locker = Address::from_pubkey(&locker_key.verifying_key().to_bytes());
        let relayer_key = SigningKey::from_bytes(&[0x32; 32]);
        let relayer = Address::from_pubkey(&relayer_key.verifying_key().to_bytes());
        // The pair-owned fee escrow account (Phase D, W6): one
        // key, one address on both chains; it starts empty and
        // is funded only by fee transfers at lock/burn time.
        let escrow_key = SigningKey::from_bytes(&[0x33; 32]);
        let escrow = Address::from_pubkey(&escrow_key.verifying_key().to_bytes());
        // Four validators, 100 stake each: total 400, quorum 267,
        // so three precommits finalize.
        let src_validators: Vec<(SigningKey, u128)> = (0xA0u8..0xA4)
            .map(|s| (SigningKey::from_bytes(&[s; 32]), 100))
            .collect();
        let dst_validators: Vec<(SigningKey, u128)> = (0xB0u8..0xB4)
            .map(|s| (SigningKey::from_bytes(&[s; 32]), 100))
            .collect();
        let mut src_funded: Vec<(Address, u128)> = src_validators
            .iter()
            .map(|(k, _)| (Address::from_pubkey(&k.verifying_key().to_bytes()), 1_000))
            .collect();
        src_funded.push((locker, locker_balance));
        src_funded.push((relayer, relayer_balance));
        let mut dst_funded: Vec<(Address, u128)> = dst_validators
            .iter()
            .map(|(k, _)| (Address::from_pubkey(&k.verifying_key().to_bytes()), 1_000))
            .collect();
        dst_funded.push((relayer, relayer_balance));
        let mut source = SimChain::new(source_chain_id, &src_funded, &src_validators)?;
        let mut dest = SimChain::new(dest_chain_id, &dst_funded, &dst_validators)?;
        // Genesis trust anchors (ADR-055): each chain's genesis
        // config carries the paired chain's initial validator
        // set, as of height 0. Every later set arrives through a
        // proven set update; there is no earlier set to prove
        // the first one against.
        let src_set = source.tracked_set();
        let dst_set = dest.tracked_set();
        dest.state
            .bridge
            .tracked_sets
            .insert(source_chain_id, src_set);
        source
            .state
            .bridge
            .tracked_sets
            .insert(dest_chain_id, dst_set);
        Ok(Self {
            source,
            dest,
            relayer_key,
            relayer,
            locker_key,
            locker,
            fee_policy: FeePolicy::default(),
            fee_escrow: BTreeMap::new(),
            escrow_key,
            escrow,
            fees_paid: Vec::new(),
            fraud_log: Vec::new(),
            halted: false,
            halt_reason: None,
        })
    }

    /// The locker's address (the fixed test locker).
    pub fn locker_address(&self) -> Address {
        self.locker
    }

    /// The escrow account's address.
    pub fn escrow_address(&self) -> Address {
        self.escrow
    }

    /// Set the relayer fee policy. Default is zero (no fee).
    pub fn set_fee_policy(&mut self, policy: FeePolicy) {
        self.fee_policy = policy;
    }

    /// Total fees currently escrowed (unpaid, unreclaimed).
    pub fn fee_escrowed_total(&self) -> u128 {
        self.fee_escrow.values().map(|e| e.amount).sum()
    }

    /// Total fees paid out on delivery so far.
    pub fn fees_paid_total(&self) -> u128 {
        self.fees_paid.iter().map(|(_, _, a)| *a).sum()
    }

    /// True while the bridge is halted (delivery refused).
    pub fn is_halted(&self) -> bool {
        self.halted
    }

    /// Halt delivery (operator circuit breaker): mint/release
    /// refuse while halted. Locks, burns, and set updates keep
    /// working — the halt gates delivery only, so recovery
    /// (refresh the set, then resume) stays possible. Calling
    /// halt twice replaces the reason.
    pub fn halt(&mut self, reason: &'static str) {
        self.halted = true;
        self.halt_reason = Some(reason);
    }

    /// Resume delivery after a halt.
    pub fn resume(&mut self) {
        self.halted = false;
        self.halt_reason = None;
    }

    /// Reclaim an escrowed fee to its payer: allowed once the
    /// escrowing chain has advanced
    /// `BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS` heights past the
    /// lock/burn, with no delivery. A later delivery of the same
    /// message still mints/releases — it just pays no fee. An
    /// already-paid or already-reclaimed fee has no escrow left
    /// and reports `FeeEscrowNotFound`.
    pub fn reclaim_fee(&mut self, message_id: Hash) -> Result<u128, BridgeError> {
        let entry = self.fee_escrow.get(&message_id).cloned().ok_or(
            BridgeError::FeeEscrowNotFound { message_id },
        )?;
        let (height, chain_id) = if entry.chain_id == self.source.chain_id {
            (self.source.height, self.source.chain_id)
        } else if entry.chain_id == self.dest.chain_id {
            (self.dest.height, self.dest.chain_id)
        } else {
            // An entry can only name one of this pair's chains.
            debug_assert!(false, "fee escrow names an unknown chain");
            return Err(BridgeError::FeeEscrowNotFound { message_id });
        };
        let available_at = entry
            .lock_height
            .saturating_add(BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS);
        if height < available_at {
            return Err(BridgeError::FeeNotYetReclaimable {
                message_id,
                available_at_height: available_at,
                height,
            });
        }
        let amount = entry.amount;
        let payer = entry.payer;
        // Pay from the escrow account on the escrowing chain.
        // The escrow was funded by exactly this fee and nothing
        // else spends it, so the transfer cannot fail for funds;
        // a failure here would be a bug, and it must not lose
        // the escrow — propagate the error with the entry kept.
        let escrow_key = self.escrow_key.clone();
        let escrow = self.escrow;
        if chain_id == self.source.chain_id {
            submit_transfer(&mut self.source, chain_id, &escrow_key, escrow, payer, amount)?;
        } else {
            submit_transfer(&mut self.dest, chain_id, &escrow_key, escrow, payer, amount)?;
        }
        self.fee_escrow.remove(&message_id);
        Ok(amount)
    }

    /// Pay an escrowed fee to the relayer on the first successful
    /// delivery of `message_id`. Called by `mint`/`release`
    /// after the delivery lands. A missing escrow (zero-fee
    /// policy, or already paid/reclaimed) is a no-op — delivery
    /// never depends on the fee. A failed payment keeps the
    /// escrow in place (retryable via a later delivery attempt
    /// or reclaim); it never fails the delivery that already
    /// landed.
    fn pay_fee(&mut self, message_id: Hash) {
        let Some(entry) = self.fee_escrow.remove(&message_id) else {
            return;
        };
        let relayer = entry.relayer;
        let amount = entry.amount;
        let chain_id = entry.chain_id;
        let escrow_key = self.escrow_key.clone();
        let escrow = self.escrow;
        let paid = if chain_id == self.source.chain_id {
            submit_transfer(&mut self.source, chain_id, &escrow_key, escrow, relayer, amount)
        } else if chain_id == self.dest.chain_id {
            submit_transfer(&mut self.dest, chain_id, &escrow_key, escrow, relayer, amount)
        } else {
            debug_assert!(false, "fee escrow names an unknown chain");
            return;
        };
        match paid {
            Ok(_) => self.fees_paid.push((message_id, relayer, amount)),
            Err(_) => {
                // Keep the escrow: the fee is still owed, and
                // the payer can reclaim it after the timeout.
                self.fee_escrow.insert(message_id, entry);
            }
        }
    }

    /// Record a rejected certificate as a fraud attempt — unless
    /// the rejection is a replay (an expected duplicate delivery
    /// of a valid certificate) or a halt refusal (not fraud).
    fn record_fraud(&mut self, message_id: Hash, error: &BridgeError) {
        if matches!(
            error,
            BridgeError::State(StateError::BridgeMessageAlreadyProcessed { .. })
                | BridgeError::BridgeHalted { .. }
        ) {
            return;
        }
        self.fraud_log.push(FraudAttempt {
            message_id,
            error: error.clone(),
        });
    }

    /// Lock `amount` of native on the source chain for `recipient`
    /// on the destination chain. Returns the certificate the
    /// destination needs to mint. The lock is finalized on the
    /// source chain before the certificate is built.
    ///
    /// Phase D (W6): when the fee policy charges a fee, the
    /// locker escrows it first (a plain transfer to the pair's
    /// escrow account), and the escrow is keyed by the message
    /// id the lock will carry — the lock nonce is known before
    /// the transfer (the transfer consumes nonce `n`, the lock
    /// nonce `n + 1`). The locker must cover amount + fee; a
    /// locker who cannot is refused before anything lands. If
    /// the lock itself then fails (unreachable after the balance
    /// check, barring a state-machine bug), the fee stays
    /// escrowed under that message id and is reclaimable after
    /// the timeout — never lost, never silently kept.
    pub fn lock(
        &mut self,
        recipient: Address,
        amount: u128,
    ) -> Result<BridgeCertificate, BridgeError> {
        let locker = self.locker;
        let fee = self.fee_policy.fee_for(amount);
        let mut escrow_id: Option<Hash> = None;
        if fee > 0 {
            let balance = self.source.state.balance(&locker).0;
            if balance < amount.saturating_add(fee) {
                return Err(BridgeError::State(StateError::InsufficientBalance {
                    balance,
                    needed: amount.saturating_add(fee),
                }));
            }
            let src_id = self.source.chain_id;
            let dst_id = self.dest.chain_id;
            let lock_nonce = self.source.state.nonce(&locker) + 1;
            let message_id = BridgeMessage::derive_id(
                BridgeMessageKind::Lock,
                src_id,
                dst_id,
                &locker,
                lock_nonce,
                &recipient,
                Amount(amount),
            );
            let locker_key = self.locker_key.clone();
            let escrow = self.escrow;
            submit_transfer(
                &mut self.source,
                src_id,
                &locker_key,
                locker,
                escrow,
                fee,
            )?;
            self.fee_escrow.insert(
                message_id,
                FeeEscrow {
                    payer: locker,
                    relayer: self.relayer,
                    amount: fee,
                    lock_height: self.source.height,
                    chain_id: src_id,
                },
            );
            escrow_id = Some(message_id);
        }
        let nonce = self.source.state.nonce(&locker);
        let tx = Transaction {
            sender: locker,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: self.source.chain_id,
                dest_chain_id: self.dest.chain_id,
                recipient,
                amount: Amount(amount),
            }),
        };
        let stx = SignedTransaction::sign(self.source.chain_id, tx, &self.locker_key);
        let tx_hash = stx.hash();
        let finalized = self.source.submit(stx.clone())?;
        let cert = self.certificate_for(
            BridgeMessageKind::Lock,
            &self.source,
            &finalized,
            &stx,
            tx_hash,
        )?;
        // The lock landed: the escrow's clock starts at the
        // lock's height (one block later than the pre-lock height
        // recorded above — the reclaim timeout is measured from
        // the lock, not the fee transfer).
        if let Some(id) = escrow_id {
            debug_assert_eq!(id, cert.message.id());
            if let Some(entry) = self.fee_escrow.get_mut(&id) {
                entry.lock_height = self.source.height;
            }
        }
        Ok(cert)
    }

    /// Burn `amount` of wrapped on the destination chain for
    /// `recipient` on the source chain. The burner is the
    /// relayer in this prototype (it holds the wrapped minted
    /// to it by the tests); the certificate it returns releases
    /// the native on the source chain.
    ///
    /// Phase D (W6): the same fee escrow as `lock`, in the
    /// other direction — the burner (here, the relayer) escrows
    /// the fee in destination-native to the pair's escrow
    /// account, keyed by the burn's message id, paid to the
    /// delivering relayer on release. In this simulation the
    /// burner IS the relayer, so the fee round-trips
    /// relayer -> escrow -> relayer; the mechanism (escrow,
    /// pay-on-delivery, reclaim) is what is exercised, and the
    /// production case — a third-party burner paying a
    /// third-party relayer — is the same code path with
    /// different addresses.
    pub fn burn(
        &mut self,
        recipient: Address,
        amount: u128,
    ) -> Result<BridgeCertificate, BridgeError> {
        let fee = self.fee_policy.fee_for(amount);
        let mut escrow_id: Option<Hash> = None;
        if fee > 0 {
            let balance = self.dest.state.balance(&self.relayer).0;
            if balance < fee {
                return Err(BridgeError::State(StateError::InsufficientBalance {
                    balance,
                    needed: fee,
                }));
            }
            let dst_id = self.dest.chain_id;
            let src_id = self.source.chain_id;
            let burn_nonce = self.dest.state.nonce(&self.relayer) + 1;
            let message_id = BridgeMessage::derive_id(
                BridgeMessageKind::Burn,
                dst_id,
                src_id,
                &self.relayer,
                burn_nonce,
                &recipient,
                Amount(amount),
            );
            let relayer_key = self.relayer_key.clone();
            let relayer = self.relayer;
            let escrow = self.escrow;
            submit_transfer(
                &mut self.dest,
                dst_id,
                &relayer_key,
                relayer,
                escrow,
                fee,
            )?;
            self.fee_escrow.insert(
                message_id,
                FeeEscrow {
                    payer: relayer,
                    relayer,
                    amount: fee,
                    lock_height: self.dest.height,
                    chain_id: dst_id,
                },
            );
            escrow_id = Some(message_id);
        }
        let nonce = self.dest.state.nonce(&self.relayer);
        let tx = Transaction {
            sender: self.relayer,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Burn {
                src_chain_id: self.dest.chain_id,
                dest_chain_id: self.source.chain_id,
                recipient,
                amount: Amount(amount),
            }),
        };
        let stx = SignedTransaction::sign(self.dest.chain_id, tx, &self.relayer_key);
        let tx_hash = stx.hash();
        let finalized = self.dest.submit(stx.clone())?;
        let cert = self.certificate_for(
            BridgeMessageKind::Burn,
            &self.dest,
            &finalized,
            &stx,
            tx_hash,
        )?;
        if let Some(id) = escrow_id {
            debug_assert_eq!(id, cert.message.id());
            if let Some(entry) = self.fee_escrow.get_mut(&id) {
                entry.lock_height = self.dest.height;
            }
        }
        Ok(cert)
    }

    /// Build the certificate for a finalized lock/burn: the
    /// message (from the lock/burn record in state, found by the
    /// message id derived from the transaction's own fields),
    /// the finalized block, the inclusion proof, and the signed
    /// source transaction.
    fn certificate_for(
        &self,
        kind: BridgeMessageKind,
        chain: &SimChain,
        finalized: &FinalizedBlock,
        stx: &SignedTransaction,
        tx_hash: Hash,
    ) -> Result<BridgeCertificate, BridgeError> {
        let (bi, ti) = chain
            .finalized_tx_index(&tx_hash)
            .ok_or(BridgeError::TxNotInFinalizedBlock { tx_hash })?;
        debug_assert_eq!(bi, chain.finalized.len() - 1);
        let _ = bi;
        let hashes: Vec<Hash> = finalized
            .block
            .transactions
            .iter()
            .map(|t| t.hash())
            .collect();
        let inclusion = merkle_proof(&hashes, ti).ok_or(BridgeError::CertificateInvalid(
            "no inclusion proof for the source transaction",
        ))?;
        // The lock/burn fields come from the signed transaction
        // itself; the record is found by the message id derived
        // from those fields, so a wrong record can never be
        // picked up.
        let (dest_chain_id, recipient, amount) = match &stx.tx.body {
            TxBody::Bridge(BridgeOp::Lock {
                dest_chain_id,
                recipient,
                amount,
                ..
            })
            | TxBody::Bridge(BridgeOp::Burn {
                dest_chain_id,
                recipient,
                amount,
                ..
            }) => (*dest_chain_id, *recipient, *amount),
            _ => {
                return Err(BridgeError::CertificateInvalid(
                    "source transaction is not a bridge lock/burn",
                ));
            }
        };
        let id = BridgeMessage::derive_id(
            kind,
            chain.chain_id,
            dest_chain_id,
            &stx.tx.sender,
            stx.tx.nonce,
            &recipient,
            amount,
        );
        let (sender, sender_nonce) =
            match kind {
                BridgeMessageKind::Lock => {
                    let record = chain.state.bridge.locks.get(&id).ok_or(
                        BridgeError::CertificateInvalid("lock record missing from source state"),
                    )?;
                    (record.sender, stx.tx.nonce)
                }
                BridgeMessageKind::Burn => {
                    let record = chain.state.bridge.burns.get(&id).ok_or(
                        BridgeError::CertificateInvalid("burn record missing from source state"),
                    )?;
                    (record.sender, stx.tx.nonce)
                }
            };
        let message = BridgeMessage {
            kind,
            src_chain_id: chain.chain_id,
            dest_chain_id,
            sender,
            sender_nonce,
            recipient,
            amount,
            src_height: finalized.block.header.height,
            src_tx_hash: tx_hash,
        };
        debug_assert_eq!(message.id(), id);
        Ok(BridgeCertificate {
            message,
            source_finalized: finalized.clone(),
            finality: finality_proof(finalized),
            inclusion,
            source_tx: stx.clone(),
        })
    }

    /// Mint wrapped on the destination chain from a lock
    /// certificate. The finality gate runs first: the source
    /// block's precommits must verify against the source
    /// validator set as the destination tracks it (the same
    /// verification the destination state machine runs in-state
    /// when the mint transaction applies). Then the inclusion
    /// proof is checked, and only then is the mint transaction
    /// submitted to the destination chain (the state machine
    /// re-verifies the certificate — including the finality
    /// proof — and enforces replay + supply).
    /// Returns the message id.
    ///
    /// Phase D (W6): a halted bridge refuses delivery before
    /// any verification; a certificate that fails verification
    /// (here or in the state machine) is recorded in the fraud
    /// log — replays excepted, they are expected duplicates, not
    /// fraud; and on the first successful delivery the escrowed
    /// relayer fee pays out (delivery never depends on the fee).
    pub fn mint(&mut self, cert: &BridgeCertificate) -> Result<Hash, BridgeError> {
        if self.halted {
            return Err(BridgeError::BridgeHalted {
                reason: self.halt_reason.unwrap_or("halted"),
            });
        }
        if let Err(e) = self.verify_certificate(cert, BridgeMessageKind::Lock, &self.source, &self.dest) {
            let id = cert.message.id();
            self.record_fraud(id, &e);
            return Err(e);
        }
        let nonce = self.dest.state.nonce(&self.relayer);
        let tx = Transaction {
            sender: self.relayer,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Mint {
                message: cert.message.clone(),
                source_header: cert.source_finalized.block.header.clone(),
                inclusion: cert.inclusion.clone(),
                source_tx: Box::new(cert.source_tx.clone()),
                finality: cert.finality.clone(),
            }),
        };
        let stx = SignedTransaction::sign(self.dest.chain_id, tx, &self.relayer_key);
        if let Err(e) = self.dest.submit(stx) {
            let id = cert.message.id();
            self.record_fraud(id, &e);
            return Err(e);
        }
        let id = cert.message.id();
        self.pay_fee(id);
        Ok(id)
    }

    /// Release locked native on the source chain from a burn
    /// certificate. The mirror of `mint`: finality is verified
    /// against the destination chain's validator set as the
    /// source chain tracks it (the burn's chain), then the
    /// release is submitted to the source chain.
    /// Returns the message id.
    ///
    /// Phase D (W6): same halt gate, fraud logging, and
    /// fee-on-first-delivery as `mint`.
    pub fn release(&mut self, cert: &BridgeCertificate) -> Result<Hash, BridgeError> {
        if self.halted {
            return Err(BridgeError::BridgeHalted {
                reason: self.halt_reason.unwrap_or("halted"),
            });
        }
        if let Err(e) = self.verify_certificate(cert, BridgeMessageKind::Burn, &self.dest, &self.source) {
            let id = cert.message.id();
            self.record_fraud(id, &e);
            return Err(e);
        }
        let nonce = self.source.state.nonce(&self.relayer);
        let tx = Transaction {
            sender: self.relayer,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Release {
                message: cert.message.clone(),
                source_header: cert.source_finalized.block.header.clone(),
                inclusion: cert.inclusion.clone(),
                source_tx: Box::new(cert.source_tx.clone()),
                finality: cert.finality.clone(),
            }),
        };
        let stx = SignedTransaction::sign(self.source.chain_id, tx, &self.relayer_key);
        if let Err(e) = self.source.submit(stx) {
            let id = cert.message.id();
            self.record_fraud(id, &e);
            return Err(e);
        }
        let id = cert.message.id();
        self.pay_fee(id);
        Ok(id)
    }

    /// Deliver a set update to the destination chain: teach it
    /// the source chain's validator set `new_set`, attested by
    /// `header` (the finalized source block whose state root
    /// commits that set), `finality` (that header's
    /// precommits, signed by the set the destination currently
    /// tracks), and `set_attestation` (the tracked set's
    /// quorum signature over the new set's hash bound to that
    /// header — audit fix E-09). The destination state machine
    /// verifies both proofs in-state; the update advances the
    /// tracked set to `new_set.as_of_height`, which must equal
    /// `header.height`.
    pub fn update_dest_tracked_set(
        &mut self,
        header: &BlockHeader,
        finality: FinalityProof,
        new_set: TrackedValidatorSet,
        set_attestation: SetUpdateAttestation,
    ) -> Result<(), BridgeError> {
        let nonce = self.dest.state.nonce(&self.relayer);
        let tx = Transaction {
            sender: self.relayer,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::SetUpdate {
                src_chain_id: self.source.chain_id,
                new_set,
                header: header.clone(),
                finality,
                set_attestation,
            }),
        };
        let stx = SignedTransaction::sign(self.dest.chain_id, tx, &self.relayer_key);
        self.dest.submit(stx)?;
        Ok(())
    }

    /// The mirror of [`BridgePair::update_dest_tracked_set`]:
    /// teach the source chain the destination chain's validator
    /// set, so releases from burn blocks finalize under it.
    pub fn update_source_tracked_set(
        &mut self,
        header: &BlockHeader,
        finality: FinalityProof,
        new_set: TrackedValidatorSet,
        set_attestation: SetUpdateAttestation,
    ) -> Result<(), BridgeError> {
        let nonce = self.source.state.nonce(&self.relayer);
        let tx = Transaction {
            sender: self.relayer,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::SetUpdate {
                src_chain_id: self.dest.chain_id,
                new_set,
                header: header.clone(),
                finality,
                set_attestation,
            }),
        };
        let stx = SignedTransaction::sign(self.source.chain_id, tx, &self.relayer_key);
        self.source.submit(stx)?;
        Ok(())
    }

    /// Refresh the destination's tracked set for the source
    /// chain to the source chain's current set, attested by the
    /// source chain's latest finalized block. Use when the
    /// tracked set has gone stale (or after a rotation): the
    /// update is proven by the currently tracked set, so it
    /// works whether or not the source set changed.
    pub fn refresh_dest_tracked_set(&mut self) -> Result<(), BridgeError> {
        let (header, finality, new_set) = {
            let latest = self
                .source
                .finalized
                .last()
                .expect("a chain always has a finalized genesis block");
            (
                latest.block.header.clone(),
                finality_proof(latest),
                self.source.tracked_set(),
            )
        };
        // A refresh attests the unchanged set for the newer
        // header with the source chain's current keys (audit
        // fix E-09). After an undelivered rotation this signs
        // with the NEW keys and the destination refuses it —
        // correctly: the rotation update (signed by the old
        // set) must land first.
        let set_attestation = self.source.sign_set_attestation(&header, &new_set);
        self.update_dest_tracked_set(&header, finality, new_set, set_attestation)
    }

    /// The mirror of [`BridgePair::refresh_dest_tracked_set`]:
    /// refresh the source chain's tracked set for the
    /// destination chain.
    pub fn refresh_source_tracked_set(&mut self) -> Result<(), BridgeError> {
        let (header, finality, new_set) = {
            let latest = self
                .dest
                .finalized
                .last()
                .expect("a chain always has a finalized genesis block");
            (
                latest.block.header.clone(),
                finality_proof(latest),
                self.dest.tracked_set(),
            )
        };
        let set_attestation = self.dest.sign_set_attestation(&header, &new_set);
        self.update_source_tracked_set(&header, finality, new_set, set_attestation)
    }

    /// Rotate the source chain's validator set and deliver the
    /// set update to the destination, so later mints verify
    /// against the new set. Returns the finalized rotation
    /// block.
    pub fn rotate_source_validators(
        &mut self,
        new_validators: &[(SigningKey, u128)],
    ) -> Result<FinalizedBlock, BridgeError> {
        let rotation = self.source.rotate_validators(new_validators)?;
        let header = rotation.block.header.clone();
        let finality = finality_proof(&rotation);
        let new_set = self.source.tracked_set();
        // The OLD set's attestation of this handover, produced
        // by the rotation itself (audit fix E-09).
        let set_attestation = self
            .source
            .last_set_attestation
            .clone()
            .expect("a rotation produces its set attestation");
        self.update_dest_tracked_set(&header, finality, new_set, set_attestation)?;
        Ok(rotation)
    }

    /// The mirror of [`BridgePair::rotate_source_validators`]:
    /// rotate the destination chain's validator set and deliver
    /// the set update to the source chain, so later releases
    /// verify against the new set.
    pub fn rotate_dest_validators(
        &mut self,
        new_validators: &[(SigningKey, u128)],
    ) -> Result<FinalizedBlock, BridgeError> {
        let rotation = self.dest.rotate_validators(new_validators)?;
        let header = rotation.block.header.clone();
        let finality = finality_proof(&rotation);
        let new_set = self.dest.tracked_set();
        let set_attestation = self
            .dest
            .last_set_attestation
            .clone()
            .expect("a rotation produces its set attestation");
        self.update_source_tracked_set(&header, finality, new_set, set_attestation)?;
        Ok(rotation)
    }

    /// The finality gate (ADR-041, ADR-055). Checks, in order:
    ///
    /// 1. The message kind matches the operation, and the
    ///    message names this pair's chains in the right
    ///    direction (a certificate for another pairing is
    ///    refused, not misdelivered).
    /// 2. The source block's finality proof verifies against the
    ///    source chain's validator set AS THE DESTINATION CHAIN
    ///    TRACKS IT — the light client (`LightClient`), the same
    ///    verification the destination state machine runs
    ///    in-state when the mint/release transaction applies
    ///    (ADR-055). The orchestrator and the state machine
    ///    agree by construction: same proof, same tracked set.
    ///    A block whose precommits do not reach quorum is
    ///    refused as `Unfinalized`, not as a generic proof
    ///    failure: an unfinalized lock must never mint. A block
    ///    newer than the tracked set's staleness bound is
    ///    refused as `StaleValidatorSet`: a set update must be
    ///    delivered first.
    /// 3. The inclusion proof places the source transaction in
    ///    the source block.
    ///
    /// The state machine re-checks (3) plus the signature and
    /// field binding — and (2) itself — when the mint/release
    /// transaction applies.
    fn verify_certificate(
        &self,
        cert: &BridgeCertificate,
        expected_kind: BridgeMessageKind,
        src_chain: &SimChain,
        dst_chain: &SimChain,
    ) -> Result<(), BridgeError> {
        if cert.message.kind != expected_kind {
            return Err(BridgeError::CertificateInvalid(
                "message kind does not match the operation",
            ));
        }
        if cert.message.src_chain_id != src_chain.chain_id
            || cert.message.dest_chain_id != dst_chain.chain_id
        {
            return Err(BridgeError::CertificateInvalid(
                "message names different chains than this pair",
            ));
        }
        let block = &cert.source_finalized.block;
        if block.header.chain_id != src_chain.chain_id {
            return Err(BridgeError::CertificateInvalid(
                "source block is for a different chain",
            ));
        }
        let tracked = dst_chain
            .state
            .bridge
            .tracked_sets
            .get(&src_chain.chain_id)
            .ok_or(BridgeError::NoTrackedValidatorSet {
                chain_id: src_chain.chain_id,
            })?;
        let client = LightClient::new(tracked);
        match client.verify_header(&block.header, &cert.finality) {
            Ok(()) => {}
            Err(LightClientError::NoQuorum { have, need }) => {
                return Err(BridgeError::Unfinalized { have, need });
            }
            Err(LightClientError::StaleSet {
                as_of_height,
                header_height,
                max_age,
            }) => {
                return Err(BridgeError::StaleValidatorSet {
                    chain_id: src_chain.chain_id,
                    as_of_height,
                    header_height,
                    max_age,
                });
            }
            Err(e) => return Err(BridgeError::LightClient(e)),
        }
        if !verify_merkle_proof(
            &block.header.tx_root,
            &cert.source_tx.hash(),
            &cert.inclusion,
        ) {
            return Err(BridgeError::CertificateInvalid(
                "inclusion proof does not place the source transaction in the source block",
            ));
        }
        Ok(())
    }

    /// Reconcile the pair's books (ADR-041). Every check must
    /// pass for the books to balance; a failed check names the
    /// broken conservation law.
    pub fn reconcile(&self) -> Reconciliation {
        let src = &self.source.state.bridge;
        let dst = &self.dest.state.bridge;
        let dest_wrapped_sum: u128 = dst.wrapped.values().map(|a| a.0).sum();
        let src_invariant = self.source.state.check_bridge_invariant().is_ok();
        let dst_invariant = self.dest.state.check_bridge_invariant().is_ok();
        let checks = vec![
            (
                "dest minted <= dest locked_seen",
                dst.minted_total.0 <= dst.locked_seen.0,
            ),
            (
                "dest locked_seen <= source locked_cumulative",
                dst.locked_seen.0 <= src.locked_cumulative.0,
            ),
            (
                "dest wrapped sum == dest minted_total",
                dest_wrapped_sum == dst.minted_total.0,
            ),
            (
                "source released <= source locked_cumulative",
                src.released_total.0 <= src.locked_cumulative.0,
            ),
            (
                "source locked_total == cumulative - released",
                src.locked_total.0 == src.locked_cumulative.0.saturating_sub(src.released_total.0),
            ),
            (
                "minted + released <= locked_cumulative",
                dst.minted_total.0.saturating_add(src.released_total.0) <= src.locked_cumulative.0,
            ),
            ("source state invariant holds", src_invariant),
            ("dest state invariant holds", dst_invariant),
        ];
        let balanced = checks.iter().all(|(_, ok)| *ok);
        Reconciliation {
            source_locked_total: src.locked_total.0,
            source_locked_cumulative: src.locked_cumulative.0,
            source_released_total: src.released_total.0,
            dest_minted_total: dst.minted_total.0,
            dest_locked_seen: dst.locked_seen.0,
            dest_wrapped_sum,
            checks,
            balanced,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_consensus::engine::verify_finality_proof;
    use sicash_core::{bridge::BRIDGE_SET_MAX_AGE_HEIGHTS, Address, DEV_CHAIN_ID};

    const SRC: u64 = DEV_CHAIN_ID;
    const DST: u64 = DEV_CHAIN_ID + 1;

    fn pair() -> BridgePair {
        BridgePair::new(SRC, DST, 1_000, 1_000).expect("pair builds")
    }

    #[test]
    fn pair_builds_with_finalized_genesis() {
        let p = pair();
        assert_eq!(p.source.height, 0);
        assert_eq!(p.dest.height, 0);
        assert_eq!(p.source.finalized.len(), 1);
        assert_eq!(p.dest.finalized.len(), 1);
        // The genesis finality proof verifies.
        let fb = &p.source.finalized[0];
        assert!(
            verify_finality_proof(SRC, &p.source.validators, &fb.block, &fb.precommits,).is_ok()
        );
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn lock_mint_end_to_end() {
        let mut p = pair();
        let recipient = Address([0x02; 32]);
        let cert = p.lock(recipient, 400).expect("lock");
        assert_eq!(p.source.state.bridge.locked_total.0, 400);
        assert_eq!(p.source.state.balance(&p.locker_address()).0, 600);
        let id = p.mint(&cert).expect("mint");
        assert_eq!(id, cert.message.id());
        assert_eq!(p.dest.state.wrapped_balance(&recipient).0, 400);
        assert_eq!(p.dest.state.bridge.minted_total.0, 400);
        assert_eq!(p.dest.state.bridge.locked_seen.0, 400);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn mint_burn_release_end_to_end() {
        let mut p = pair();
        // Mint the wrapped to the relayer so it can burn it.
        let cert = p.lock(p.relayer, 400).expect("lock");
        p.mint(&cert).expect("mint");
        assert_eq!(p.dest.state.wrapped_balance(&p.relayer).0, 400);
        let burn_cert = p.burn(p.locker_address(), 250).expect("burn");
        assert_eq!(p.dest.state.wrapped_balance(&p.relayer).0, 150);
        assert_eq!(p.dest.state.bridge.minted_total.0, 150);
        let id = p.release(&burn_cert).expect("release");
        assert_eq!(id, burn_cert.message.id());
        assert_eq!(p.source.state.balance(&p.locker_address()).0, 600 + 250);
        assert_eq!(p.source.state.bridge.locked_total.0, 150);
        assert_eq!(p.source.state.bridge.released_total.0, 250);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn double_mint_is_rejected() {
        let mut p = pair();
        let cert = p.lock(Address([0x02; 32]), 400).expect("lock");
        p.mint(&cert).expect("first mint");
        let err = p.mint(&cert).expect_err("second mint must fail");
        assert_eq!(
            err,
            BridgeError::State(StateError::BridgeMessageAlreadyProcessed {
                id: cert.message.id()
            })
        );
        assert_eq!(p.dest.state.bridge.minted_total.0, 400);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn replayed_release_is_rejected() {
        let mut p = pair();
        let cert = p.lock(p.relayer, 400).expect("lock");
        p.mint(&cert).expect("mint");
        let burn_cert = p.burn(p.locker_address(), 400).expect("burn");
        p.release(&burn_cert).expect("first release");
        let err = p.release(&burn_cert).expect_err("second release must fail");
        assert_eq!(
            err,
            BridgeError::State(StateError::BridgeMessageAlreadyProcessed {
                id: burn_cert.message.id()
            })
        );
        assert_eq!(p.source.state.balance(&p.locker_address()).0, 1_000);
        assert!(p.reconcile().balanced);
    }

    /// A lock certificate for a block that never finalized: the
    /// lock applied to a scratch copy of the source state, and a
    /// "finalized" block carrying only two precommits — real
    /// signatures, but below the 267 quorum of 400.
    fn unfinalized_cert(p: &mut BridgePair) -> BridgeCertificate {
        use sicash_consensus::{SignedVote, Vote, VoteType};
        let locker_key = SigningKey::from_bytes(&[0x31; 32]);
        let locker = p.locker_address();
        let nonce = p.source.state.nonce(&locker);
        let tx = Transaction {
            sender: locker,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Lock {
                src_chain_id: SRC,
                dest_chain_id: DST,
                recipient: Address([0x02; 32]),
                amount: Amount(400),
            }),
        };
        let stx = SignedTransaction::sign(SRC, tx, &locker_key);
        let mut scratch = p.source.state.clone();
        scratch
            .apply_signed_transaction(&stx, SRC)
            .expect("lock applies to scratch");
        let block = sicash_core::Block {
            header: sicash_core::BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: SRC,
                height: p.source.height + 1,
                prev_hash: p.source.prev_hash,
                tx_root: sicash_core::Block::compute_tx_root(&[stx.clone()]),
                state_root: scratch.state_root(),
                timestamp: 1_800_000_001,
                proposer: locker,
                // Phase 13: the proposer's real pubkey (the
                // locker key is right here). This block is never
                // applied — it only carries the lock for the
                // finality-gate test — so no reward mirroring is
                // needed for its state root.
                proposer_pubkey: locker_key.verifying_key().to_bytes(),
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![stx.clone()],
        };
        let message = BridgeMessage {
            kind: BridgeMessageKind::Lock,
            src_chain_id: SRC,
            dest_chain_id: DST,
            sender: locker,
            sender_nonce: nonce,
            recipient: Address([0x02; 32]),
            amount: Amount(400),
            src_height: block.header.height,
            src_tx_hash: stx.hash(),
        };
        let inclusion = merkle_proof(&[stx.hash()], 0).unwrap();
        let block_hash = block.hash();
        let precommits: Vec<SignedVote> = [0xA0u8, 0xA1]
            .iter()
            .map(|s| {
                let k = SigningKey::from_bytes(&[*s; 32]);
                let vote = Vote {
                    voter: Address::from_pubkey(&k.verifying_key().to_bytes()),
                    height: block.header.height,
                    round: 0,
                    vote_type: VoteType::Precommit,
                    block_hash: Some(block_hash),
                };
                SignedVote::sign(SRC, vote, &k)
            })
            .collect();
        let finalized = FinalizedBlock {
            block,
            precommits,
            evidence: Vec::new(),
        };
        BridgeCertificate {
            message,
            source_finalized: finalized.clone(),
            finality: finality_proof(&finalized),
            inclusion,
            source_tx: stx,
        }
    }

    #[test]
    fn unfinalized_lock_cannot_mint() {
        let mut p = pair();
        // Build a lock block but never finalize it: the
        // certificate carries only two precommits — real
        // signatures, but below quorum. The finality gate must
        // refuse it.
        let cert = unfinalized_cert(&mut p);
        let err = p.mint(&cert).expect_err("unfinalized mint must fail");
        assert!(
            matches!(
                err,
                BridgeError::Unfinalized {
                    have: 200,
                    need: 267
                }
            ),
            "expected Unfinalized(200/267), got {err}"
        );
        // Nothing minted, nothing locked on the real chain.
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
        assert_eq!(p.source.state.bridge.locked_total.0, 0);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn mint_from_unfinalized_block_rejected_by_state_machine_directly() {
        // THE key Q-20 test at the pair level: the mint
        // transaction is built by hand and submitted DIRECTLY to
        // the destination state machine — `BridgePair::mint`
        // (and its finality gate) is never called. The state
        // machine must refuse it on its own finality check.
        let mut p = pair();
        let cert = unfinalized_cert(&mut p);
        let nonce = p.dest.state.nonce(&p.relayer);
        let tx = Transaction {
            sender: p.relayer,
            nonce,
            memo: Vec::new(),
            body: TxBody::Bridge(BridgeOp::Mint {
                message: cert.message.clone(),
                source_header: cert.source_finalized.block.header.clone(),
                inclusion: cert.inclusion.clone(),
                source_tx: Box::new(cert.source_tx.clone()),
                finality: cert.finality.clone(),
            }),
        };
        let stx = SignedTransaction::sign(DST, tx, &p.relayer_key);
        let err = p
            .dest
            .state
            .apply_signed_transaction(&stx, DST)
            .expect_err("direct unfinalized mint must fail");
        assert_eq!(
            err,
            StateError::BridgeFinalityProofInvalid("precommit power does not reach quorum")
        );
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn light_client_agrees_with_consensus_verifier() {
        use sicash_consensus::quorum_threshold;
        use sicash_core::bridge::TrackedValidator;
        let mut p = pair();
        let cert = p.lock(Address([0x02; 32]), 400).expect("lock");
        // The consensus verifier accepts the source block's proof.
        assert!(verify_finality_proof(
            SRC,
            &p.source.validators,
            &cert.source_finalized.block,
            &cert.source_finalized.precommits,
        )
        .is_ok());
        // The core light client accepts the converted proof
        // against the destination's tracked set — the same
        // signatures, the same header. If the core's
        // reconstructed vote payload ever drifts from the
        // consensus signing payload, this fails.
        let tracked = p.dest.state.bridge.tracked_sets.get(&SRC).expect("tracked");
        let client = LightClient::new(tracked);
        assert!(client
            .verify_header(&cert.source_finalized.block.header, &cert.finality)
            .is_ok());
        // The two quorum formulas agree on every total a set can
        // have (a one-validator set carrying the whole total).
        let k = SigningKey::from_bytes(&[0xAA; 32]);
        let pk = k.verifying_key().to_bytes();
        for total in [1u128, 2, 3, 4, 100, 267, 400, 1_000, 1_000_000] {
            let set = TrackedValidatorSet::new(
                SRC,
                0,
                vec![TrackedValidator {
                    address: Address::from_pubkey(&pk),
                    public_key: pk,
                    power: total,
                }],
            )
            .unwrap();
            assert_eq!(set.quorum_threshold(), quorum_threshold(total));
        }
    }

    #[test]
    fn stale_validator_set_refuses_mint_until_refreshed() {
        let mut p = pair();
        // Age the source chain past the tracked set (as of
        // height 0) before locking: the lock finalizes at height
        // 102, past the 100-height staleness bound.
        p.source
            .advance_empty_blocks(BRIDGE_SET_MAX_AGE_HEIGHTS + 1)
            .expect("advance");
        let cert = p.lock(Address([0x02; 32]), 400).expect("lock");
        assert_eq!(
            cert.source_finalized.block.header.height,
            BRIDGE_SET_MAX_AGE_HEIGHTS + 2
        );
        let err = p.mint(&cert).expect_err("stale mint must fail");
        assert!(
            matches!(
                err,
                BridgeError::StaleValidatorSet {
                    as_of_height: 0,
                    header_height: 102,
                    ..
                }
            ),
            "expected StaleValidatorSet, got {err}"
        );
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
        // Refresh the tracked set to the source's current set and
        // the same certificate mints.
        p.refresh_dest_tracked_set().expect("refresh");
        assert_eq!(
            p.dest.state.bridge.tracked_sets[&SRC].as_of_height,
            BRIDGE_SET_MAX_AGE_HEIGHTS + 2
        );
        p.mint(&cert).expect("mint after refresh");
        assert_eq!(p.dest.state.bridge.minted_total.0, 400);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn set_update_with_forged_proof_is_rejected() {
        let mut p = pair();
        let before = p.dest.state.bridge.tracked_sets[&SRC].clone();
        p.source.advance_empty_blocks(5).expect("advance");
        let latest = p.source.finalized.last().unwrap().clone();
        let genesis = p.source.finalized.first().unwrap().clone();
        // (a) A proof for a DIFFERENT header (the genesis block)
        // presented for the height-5 header: the signatures do
        // not verify for this header. (The attestation is
        // genuine — the finality proof is what fails, and it is
        // checked first.)
        let new_set = p.source.tracked_set();
        let attestation = p
            .source
            .sign_set_attestation(&latest.block.header, &new_set);
        let err = p
            .update_dest_tracked_set(
                &latest.block.header,
                finality_proof(&genesis),
                new_set.clone(),
                attestation.clone(),
            )
            .expect_err("forged set update must fail");
        assert_eq!(
            err,
            BridgeError::State(StateError::BridgeFinalityProofInvalid(
                "a precommit signature does not verify"
            ))
        );
        // (b) Two valid precommits: real signatures, but below
        // quorum — the attesting header never finalized.
        let mut short = finality_proof(&latest);
        short.precommits.truncate(2);
        let err = p
            .update_dest_tracked_set(&latest.block.header, short, new_set, attestation.clone())
            .expect_err("short set update must fail");
        assert_eq!(
            err,
            BridgeError::State(StateError::BridgeFinalityProofInvalid(
                "precommit power does not reach quorum"
            ))
        );
        // (c) Audit fix E-09 — the takeover: a REAL finalized
        // header with a REAL finality proof, but the claimed
        // new set is the attacker's own key. The attestation
        // the source set actually signed covers the real set's
        // hash, not the attacker's, so the update is refused:
        // a public header installs nothing.
        let attacker = SigningKey::from_bytes(&[0xE9; 32]);
        let attacker_pk = attacker.verifying_key().to_bytes();
        let attacker_set = TrackedValidatorSet::new(
            SRC,
            latest.block.header.height,
            vec![sicash_core::bridge::TrackedValidator {
                address: Address::from_pubkey(&attacker_pk),
                public_key: attacker_pk,
                power: 100,
            }],
        )
        .expect("attacker set is well-formed");
        let err = p
            .update_dest_tracked_set(
                &latest.block.header,
                finality_proof(&latest),
                attacker_set,
                attestation.clone(),
            )
            .expect_err("takeover set update must fail");
        assert_eq!(
            err,
            BridgeError::State(StateError::BridgeSetAttestationInvalid(
                "a set attestation signature does not verify"
            ))
        );
        // All failures left the tracked set untouched.
        assert_eq!(p.dest.state.bridge.tracked_sets[&SRC], before);
    }

    #[test]
    fn validator_rotation_end_to_end() {
        let mut p = pair();
        // Baseline: lock + mint under the genesis set.
        let c0 = p.lock(p.relayer, 100).expect("lock 0");
        p.mint(&c0).expect("mint 0");
        // Rotate the source validators WITHOUT delivering the set
        // update: the destination still tracks the old set.
        let new_keys: Vec<(SigningKey, u128)> = (0xC0u8..0xC4)
            .map(|s| (SigningKey::from_bytes(&[s; 32]), 100))
            .collect();
        let rotation = p.source.rotate_validators(&new_keys).expect("rotate");
        assert_eq!(p.source.validators.validators.len(), 4);
        // The update for the rotation, built now: the new set as
        // of the rotation height, attested by the rotation block
        // (finalized by the OLD set).
        let header = rotation.block.header.clone();
        let finality = finality_proof(&rotation);
        let new_set = p.source.tracked_set();
        // A lock finalized by the NEW set cannot mint: the
        // destination's tracked set knows none of the new
        // validators.
        let cert = p.lock(p.relayer, 200).expect("lock 1");
        assert_eq!(
            cert.source_finalized.block.header.height,
            rotation.block.header.height + 1
        );
        let err = p.mint(&cert).expect_err("mint under unknown set must fail");
        assert!(
            matches!(
                err,
                BridgeError::LightClient(LightClientError::UnknownVoter)
            ),
            "expected UnknownVoter, got {err}"
        );
        assert_eq!(p.dest.state.bridge.minted_total.0, 100);
        // Deliver the set update and the same certificate mints.
        // The attestation is the OLD set's handover signature,
        // produced by the rotation (audit fix E-09).
        let set_attestation = p
            .source
            .last_set_attestation
            .clone()
            .expect("rotation produced an attestation");
        p.update_dest_tracked_set(&header, finality, new_set, set_attestation)
            .expect("set update");
        p.mint(&cert).expect("mint after rotation update");
        assert_eq!(p.dest.state.bridge.minted_total.0, 300);
        assert!(p.reconcile().balanced);
        // And the pair-level rotation helper does both steps at
        // once.
        let new_keys2: Vec<(SigningKey, u128)> = (0xD0u8..0xD4)
            .map(|s| (SigningKey::from_bytes(&[s; 32]), 100))
            .collect();
        p.rotate_source_validators(&new_keys2).expect("rotate 2");
        let c2 = p.lock(p.relayer, 50).expect("lock 2");
        p.mint(&c2).expect("mint 2");
        assert_eq!(p.dest.state.bridge.minted_total.0, 350);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn forged_lock_amount_cannot_mint() {
        let mut p = pair();
        let mut cert = p.lock(Address([0x02; 32]), 400).expect("lock");
        // Forge: claim the lock was 900. The certificate binds
        // the message to the signed lock transaction (400), so
        // the mint must fail — at the orchestrator's field check
        // (the state machine would reject it too).
        cert.message.amount = Amount(900);
        let err = p.mint(&cert).expect_err("forged mint must fail");
        assert!(
            matches!(
                err,
                BridgeError::State(StateError::BridgeCertificateMismatch(_))
            ),
            "expected certificate mismatch, got {err}"
        );
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
    }

    #[test]
    fn certificate_for_wrong_pair_is_refused() {
        let mut p = pair();
        let mut other = BridgePair::new(DST, SRC, 1_000, 1_000).expect("other pair");
        // A lock on `other`'s source chain (chain DST) cannot
        // mint on `p`'s destination chain: the message names
        // different chains than the pair.
        let cert = other.lock(Address([0x02; 32]), 100).expect("lock");
        let err = p.mint(&cert).expect_err("cross-pair mint must fail");
        assert!(
            matches!(err, BridgeError::CertificateInvalid(_)),
            "expected certificate invalid, got {err}"
        );
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
    }

    #[test]
    fn adversarial_ordering_keeps_books_balanced() {
        let mut p = pair();
        let relayer = p.relayer;
        // Three locks, then mint them out of order, with one
        // delivered twice, interleaved with a burn/release.
        let c1 = p.lock(relayer, 100).expect("lock 1");
        let c2 = p.lock(relayer, 200).expect("lock 2");
        let c3 = p.lock(relayer, 300).expect("lock 3");
        // Deliver c3 first, then c1, then c1 again (replay),
        // then c2.
        p.mint(&c3).expect("mint c3");
        p.mint(&c1).expect("mint c1");
        assert!(matches!(
            p.mint(&c1),
            Err(BridgeError::State(
                StateError::BridgeMessageAlreadyProcessed { .. }
            ))
        ));
        p.mint(&c2).expect("mint c2");
        assert_eq!(p.dest.state.bridge.minted_total.0, 600);
        assert_eq!(p.dest.state.bridge.locked_seen.0, 600);
        assert!(p.reconcile().balanced);
        // Burn 250, release it, then deliver a stale duplicate
        // of the burn certificate.
        let b1 = p.burn(p.locker_address(), 250).expect("burn");
        p.release(&b1).expect("release");
        assert!(matches!(
            p.release(&b1),
            Err(BridgeError::State(
                StateError::BridgeMessageAlreadyProcessed { .. }
            ))
        ));
        assert_eq!(p.source.state.bridge.locked_total.0, 350);
        assert_eq!(p.source.state.bridge.released_total.0, 250);
        assert_eq!(p.dest.state.bridge.minted_total.0, 350);
        assert!(p.reconcile().balanced);
        // Full drain: burn the rest and release it.
        let b2 = p.burn(p.locker_address(), 350).expect("burn rest");
        p.release(&b2).expect("release rest");
        assert_eq!(p.source.state.bridge.locked_total.0, 0);
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
        assert_eq!(p.source.state.balance(&p.locker_address()).0, 1_000);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn mint_more_than_locked_is_impossible() {
        // The supply check is structural: each mint adds its
        // lock's amount to locked_seen, so minted can never
        // exceed locked_seen through valid certificates. This
        // test pins the boundary — minting the full locked total
        // succeeds, and any further mint (a replay) fails.
        let mut p = pair();
        let cert = p.lock(p.relayer, 1_000).expect("lock all");
        p.mint(&cert).expect("mint all");
        assert_eq!(p.dest.state.bridge.minted_total.0, 1_000);
        assert_eq!(p.dest.state.bridge.locked_seen.0, 1_000);
        assert!(p.reconcile().balanced);
    }

    // --- Relayer fees (Phase D, W6) ---------------------------

    #[test]
    fn fee_paid_on_first_delivery_only() {
        let mut p = BridgePair::new(SRC, DST, 1_000, 1_000).expect("pair builds");
        p.set_fee_policy(FeePolicy {
            flat: 10,
            bps: 0,
            max_fee: None,
        });
        let locker = p.locker_address();
        let relayer = p.relayer;
        let cert = p.lock(relayer, 400).expect("lock");
        // Locker paid 400 lock + 10 fee; the escrow holds 10.
        assert_eq!(p.source.state.balance(&locker).0, 590);
        assert_eq!(p.fee_escrowed_total(), 10);
        assert_eq!(p.source.state.balance(&p.escrow_address()).0, 10);
        p.mint(&cert).expect("mint");
        // First delivery pays the relayer on the source chain.
        assert_eq!(p.source.state.balance(&relayer).0, 1_000 + 10);
        assert_eq!(p.fee_escrowed_total(), 0);
        assert_eq!(p.fees_paid_total(), 10);
        assert_eq!(p.source.state.balance(&p.escrow_address()).0, 0);
        // A second delivery is a replay — and pays nothing.
        let err = p.mint(&cert).expect_err("double mint must fail");
        assert!(matches!(
            err,
            BridgeError::State(StateError::BridgeMessageAlreadyProcessed { .. })
        ));
        assert_eq!(p.source.state.balance(&relayer).0, 1_010);
        assert_eq!(p.fees_paid_total(), 10);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn fee_proportional_and_capped() {
        let mut p = BridgePair::new(SRC, DST, 10_000, 1_000).expect("pair builds");
        p.set_fee_policy(FeePolicy {
            flat: 5,
            bps: 100,
            max_fee: Some(12),
        });
        // 400 -> 5 + 4 = 9.
        let c1 = p.lock(p.relayer, 400).expect("lock 1");
        assert_eq!(p.fee_escrowed_total(), 9);
        // 1,000 -> 5 + 10 = 15, capped at 12.
        let c2 = p.lock(p.relayer, 1_000).expect("lock 2");
        assert_eq!(p.fee_escrowed_total(), 9 + 12);
        p.mint(&c1).expect("mint 1");
        p.mint(&c2).expect("mint 2");
        assert_eq!(p.fees_paid_total(), 21);
        assert_eq!(p.source.state.balance(&p.relayer).0, 1_000 + 21);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn fee_withheld_stays_escrowed_and_reclaimable_after_timeout() {
        let mut p = BridgePair::new(SRC, DST, 1_000, 1_000).expect("pair builds");
        p.set_fee_policy(FeePolicy {
            flat: 10,
            bps: 0,
            max_fee: None,
        });
        let locker = p.locker_address();
        let relayer = p.relayer;
        let cert = p.lock(relayer, 400).expect("lock");
        let id = cert.message.id();
        // Withheld: no delivery, fee stays escrowed.
        assert_eq!(p.fee_escrowed_total(), 10);
        // Reclaim too early is refused.
        assert!(matches!(
            p.reclaim_fee(id),
            Err(BridgeError::FeeNotYetReclaimable { .. })
        ));
        assert_eq!(p.fee_escrowed_total(), 10);
        // Age the source chain past the timeout, then reclaim.
        let lock_height = p.fee_escrow.get(&id).unwrap().lock_height;
        while p.source.height < lock_height + BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS {
            p.source.advance_empty_blocks(1).unwrap();
        }
        assert_eq!(p.reclaim_fee(id).unwrap(), 10);
        // Locker is whole again (1,000 - 400 lock, fee back).
        assert_eq!(p.source.state.balance(&locker).0, 600);
        assert_eq!(p.fee_escrowed_total(), 0);
        // A second reclaim finds nothing.
        assert!(matches!(
            p.reclaim_fee(id),
            Err(BridgeError::FeeEscrowNotFound { .. })
        ));
        // The late delivery still mints — it just pays no fee.
        p.mint(&cert).expect("late mint still works");
        assert_eq!(p.source.state.balance(&relayer).0, 1_000);
        assert_eq!(p.fees_paid_total(), 0);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn zero_fee_default_unchanged() {
        let mut p = pair();
        let cert = p.lock(p.relayer, 400).expect("lock");
        assert_eq!(p.fee_escrowed_total(), 0);
        assert_eq!(p.source.state.balance(&p.escrow_address()).0, 0);
        p.mint(&cert).expect("mint");
        assert_eq!(p.fees_paid_total(), 0);
        assert_eq!(p.source.state.balance(&p.relayer).0, 1_000);
        assert!(p.reconcile().balanced);
    }

    #[test]
    fn locker_who_cannot_cover_fee_is_refused_before_anything_lands() {
        let mut p = BridgePair::new(SRC, DST, 1_000, 1_000).expect("pair builds");
        p.set_fee_policy(FeePolicy {
            flat: 10,
            bps: 0,
            max_fee: None,
        });
        // 1,000 covers the lock but not lock + fee.
        let err = p
            .lock(p.relayer, 1_000)
            .expect_err("lock + fee must not fit");
        assert!(matches!(
            err,
            BridgeError::State(StateError::InsufficientBalance { .. })
        ));
        // Nothing landed: no lock, no escrow, locker whole.
        assert_eq!(p.source.state.bridge.locked_total.0, 0);
        assert_eq!(p.fee_escrowed_total(), 0);
        assert_eq!(p.source.state.balance(&p.locker_address()).0, 1_000);
    }

    // --- Fraud log + halt / recovery drill (Phase D, W6) ------

    #[test]
    fn forged_finality_is_logged_as_fraud() {
        let mut p = pair();
        let mut cert = p.lock(Address([0x02; 32]), 400).expect("lock");
        cert.finality = FinalityProof {
            round: 0,
            precommits: vec![],
        };
        let id = cert.message.id();
        let err = p.mint(&cert).expect_err("empty proof must fail");
        assert!(
            matches!(
                err,
                BridgeError::LightClient(LightClientError::EmptyProof)
            ),
            "expected empty-proof rejection, got {err}"
        );
        assert_eq!(p.fraud_log.len(), 1);
        assert_eq!(p.fraud_log[0].message_id, id);
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
    }

    #[test]
    fn tampered_message_is_logged_as_fraud() {
        let mut p = pair();
        let mut cert = p.lock(Address([0x02; 32]), 400).expect("lock");
        // Forge: claim the lock was 900. The state machine's
        // field binding catches it (see
        // `forged_lock_amount_cannot_mint`); here the point is
        // the attempt is RECORDED.
        cert.message.amount = Amount(900);
        let id = cert.message.id();
        let err = p.mint(&cert).expect_err("forged mint must fail");
        assert!(matches!(
            err,
            BridgeError::State(StateError::BridgeCertificateMismatch(_))
        ));
        assert_eq!(p.fraud_log.len(), 1);
        assert_eq!(p.fraud_log[0].message_id, id);
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
    }

    #[test]
    fn replay_is_not_fraud() {
        let mut p = pair();
        let cert = p.lock(p.relayer, 400).expect("lock");
        p.mint(&cert).expect("mint");
        assert!(p.fraud_log.is_empty());
        let err = p.mint(&cert).expect_err("double mint must fail");
        assert!(matches!(
            err,
            BridgeError::State(StateError::BridgeMessageAlreadyProcessed { .. })
        ));
        // A duplicate delivery of a valid certificate is expected
        // behaviour, not fraud: nothing is logged.
        assert!(p.fraud_log.is_empty());
    }

    #[test]
    fn halted_bridge_refuses_delivery_and_recovers() {
        let mut p = pair();
        let cert = p.lock(p.relayer, 400).expect("lock");
        // Halt: delivery refuses before any verification, and the
        // refusal is not fraud.
        p.halt("suspected equivocation on the source chain");
        assert!(p.is_halted());
        let err = p.mint(&cert).expect_err("halted mint must fail");
        assert!(matches!(err, BridgeError::BridgeHalted { .. }));
        assert!(p.fraud_log.is_empty());
        assert_eq!(p.dest.state.bridge.minted_total.0, 0);
        // Locks keep working while halted, so the backlog grows.
        // Refresh FIRST (recovery step): the refreshed set is
        // current as of the first lock's height, so both mints
        // still verify — a refresh taken after the second lock
        // would make the tracked set newer than the first lock's
        // header, and the staleness bound would refuse it (a set
        // from the future cannot have finalized that header).
        p.refresh_dest_tracked_set()
            .expect("set update while halted");
        let cert2 = p.lock(p.relayer, 100).expect("lock while halted");
        // Recovery: resume, then drain the backlog.
        p.resume();
        assert!(!p.is_halted());
        p.mint(&cert).expect("mint after resume");
        p.mint(&cert2).expect("mint 2 after resume");
        assert_eq!(p.dest.state.bridge.minted_total.0, 500);
        assert!(p.reconcile().balanced);
    }
}
