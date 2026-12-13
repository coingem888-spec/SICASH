//! Pending-transaction pool (Phase 6, ADR-032).
//!
//! The mempool is the node's waiting room for signed transactions
//! that have been accepted for inclusion but are not yet in a
//! finalized block. It is a node-local structure: it is NOT part
//! of consensus state, it is NOT committed to by the state root,
//! and two honest nodes may hold different pools. What the pool
//! guarantees is admission discipline — a transaction that enters
//! the pool is well-formed, correctly signed, and not a replay —
//! and a deterministic drain order for block building.
//!
//! Rules (see ADR-032 for the reasoning):
//!
//! - **Admission** checks, in order: size bound, signature,
//!   semantic validity (`Transaction::validate`), duplicate
//!   signed-transaction hash, duplicate (sender, nonce), sender
//!   exists in state (or is a validator with no account yet
//!   submitting an unbond/complete-unbond — audit fix E-05),
//!   nonce not stale (nonce >= the sender's current nonce — a
//!   future nonce is admitted, it just cannot be included
//!   until the gap fills).
//! - **Ordering** is first-in, first-out by arrival sequence.
//!   There is no fee market in Phase 6, so there is nothing to
//!   order by except arrival.
//! - **Drain** (`candidates`) returns a snapshot in arrival
//!   order; the block builder applies each candidate to a scratch
//!   state and includes only the ones that apply. A candidate
//!   that fails at build time stays in the pool — it may become
//!   valid later (a future nonce whose gap fills, a claim for a
//!   task that does not exist yet).
//! - **Removal** happens when a block containing the transaction
//!   finalizes (`remove_many`, by signed-transaction hash).
//! - **Pruning** (`prune`) drops transactions that can never
//!   become valid: a nonce below the sender's current nonce, a
//!   claim for a task that is closed or missing, a verification
//!   for a claim that is no longer `Submitted`, a dispute for a
//!   claim that is no longer `Verified` or whose dispute window
//!   has closed, a task creation whose task id already exists.
//!   Pruning runs after every finalized block.
//! - **Capacity**: when the pool is full (transaction count or
//!   total bytes), a new submission is rejected with
//!   [`MempoolError::MempoolFull`] — the pool never silently
//!   evicts a valid transaction to make room. The caller retries
//!   later; pruning and finalization drain the pool.
//! - **No persistence**: the pool lives in memory only. A
//!   restarted node starts with an empty pool; unfinalized
//!   transactions must be resubmitted. (Persistence is a later
//!   phase, if wanted at all — resubmission is the honest
//!   default for a prototype.)
//!
//! The pool holds no keys and signs nothing. Submission is by
//! pre-signed transaction only.

use std::collections::{HashSet, VecDeque};

use sicash_core::{
    Address, ClaimRecord, Hash, SignedTransaction, State, TaskRecord, TxBody, ValidationError,
    VcrOp, DISPUTE_WINDOW_EPOCHS,
};

/// Default maximum number of transactions in the pool.
pub const DEFAULT_MAX_TXS: usize = 1000;
/// Default maximum total encoded bytes in the pool.
pub const DEFAULT_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Maximum encoded size of one signed transaction. A signed
/// transaction is at most a 256-byte memo + a 1024-byte evidence
/// + fixed fields, so 16 KiB is far above anything legal — it
/// only guards against absurd inputs.
pub const MAX_TX_BYTES: usize = 16 * 1024;
/// Maximum transactions the node takes from the pool into one
/// block (ADR-032). Bounds block size and build time. The
/// number itself is the consensus cap in `sicash-core`
/// (enforced by `Block::decode` and `State::apply_block`,
/// audit fixes E-02/E-07); re-exported here so the pool's
/// drain limit can never drift from the cap validators
/// enforce.
pub use sicash_core::MAX_BLOCK_TXS;

/// Why a transaction was refused by the pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MempoolError {
    /// The signed transaction's encoded size exceeds
    /// [`MAX_TX_BYTES`].
    TxTooLarge { len: usize },
    /// The Ed25519 signature does not verify (or the key does
    /// not derive to the sender).
    InvalidSignature(String),
    /// The transaction fails semantic validation
    /// (`Transaction::validate`).
    InvalidTransaction(ValidationError),
    /// This exact signed transaction is already in the pool.
    DuplicateTx { tx_hash: Hash },
    /// A different transaction with the same (sender, nonce) is
    /// already in the pool. The first one wins: there is no fee
    /// market in Phase 6, so there is no replacement rule.
    DuplicateNonce { sender: Address, nonce: u64 },
    /// The sender has no account in the current state.
    UnknownSender { sender: Address },
    /// The nonce is below the sender's current nonce: this
    /// transaction can never apply again (a replay).
    StaleNonce { expected: u64, got: u64 },
    /// The pool is at capacity (count or bytes). Retry later;
    /// finalization and pruning drain the pool.
    MempoolFull,
}

impl std::fmt::Display for MempoolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MempoolError::TxTooLarge { len } => {
                write!(
                    f,
                    "transaction is {len} bytes, over the {MAX_TX_BYTES} limit"
                )
            }
            MempoolError::InvalidSignature(m) => write!(f, "invalid signature: {m}"),
            MempoolError::InvalidTransaction(e) => write!(f, "invalid transaction: {e}"),
            MempoolError::DuplicateTx { tx_hash } => {
                write!(f, "duplicate transaction {tx_hash} already in mempool")
            }
            MempoolError::DuplicateNonce { sender, nonce } => write!(
                f,
                "a transaction from {sender} with nonce {nonce} is already in the mempool"
            ),
            MempoolError::UnknownSender { sender } => {
                write!(f, "unknown sender {sender}: no account in state")
            }
            MempoolError::StaleNonce { expected, got } => {
                write!(f, "stale nonce: expected at least {expected}, got {got}")
            }
            MempoolError::MempoolFull => write!(f, "mempool is full; retry later"),
        }
    }
}

impl std::error::Error for MempoolError {}

/// One pooled transaction.
#[derive(Clone, Debug)]
struct Entry {
    stx: SignedTransaction,
}

/// The pending-transaction pool.
#[derive(Debug)]
pub struct Mempool {
    max_txs: usize,
    max_bytes: usize,
    /// Arrival order (FIFO). `candidates` returns this order.
    entries: VecDeque<Entry>,
    /// Signed-transaction hashes in the pool (dedup).
    by_hash: HashSet<Hash>,
    /// (sender, nonce) pairs in the pool (dedup).
    by_sender_nonce: HashSet<(Address, u64)>,
    /// Total encoded bytes of the pooled transactions.
    bytes: usize,
}

impl Mempool {
    /// Create an empty pool with the given limits.
    pub fn new(max_txs: usize, max_bytes: usize) -> Self {
        Self {
            max_txs,
            max_bytes,
            entries: VecDeque::new(),
            by_hash: HashSet::new(),
            by_sender_nonce: HashSet::new(),
            bytes: 0,
        }
    }

    /// Create an empty pool with the default limits.
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_MAX_TXS, DEFAULT_MAX_BYTES)
    }

    /// Number of pooled transactions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the pool is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total encoded bytes of the pooled transactions.
    pub fn bytes_used(&self) -> usize {
        self.bytes
    }

    /// Whether this exact signed transaction is in the pool.
    pub fn contains(&self, tx_hash: &Hash) -> bool {
        self.by_hash.contains(tx_hash)
    }

    /// The pooled transaction with this signed-transaction hash,
    /// if present. A linear scan over the pool (bounded by
    /// `max_txs`); used by the RPC transaction lookup to report
    /// a pending transaction's fields, not just its existence.
    pub fn get(&self, tx_hash: &Hash) -> Option<&SignedTransaction> {
        if !self.by_hash.contains(tx_hash) {
            return None;
        }
        self.entries
            .iter()
            .find(|e| e.stx.hash() == *tx_hash)
            .map(|e| &e.stx)
    }

    /// How many pooled transactions the sender has (used by the
    /// agent runtime to compute its next nonce: the state nonce
    /// plus the transactions it already has pending).
    pub fn pending_count_for(&self, sender: &Address) -> usize {
        self.entries
            .iter()
            .filter(|e| e.stx.tx.sender == *sender)
            .count()
    }

    /// The next nonce the sender should use: the smallest nonce
    /// at or above the state nonce that is not already pending.
    /// When the sender's pending nonces form a contiguous run
    /// from the state nonce this is `state_nonce + pending`,
    /// but when a pending transaction was pruned (it could never
    /// apply — e.g. a claim for a task that closed before the
    /// claim was included), the run has a gap, and the next
    /// transaction must fill the gap instead of piling a higher
    /// nonce on top of it. Without this rule a pruned
    /// transaction would jam the sender's nonce sequence
    /// forever: the sender could never again submit the missing
    /// nonce, and every later transaction would sit in the pool
    /// as a future nonce that never becomes current.
    pub fn next_nonce_for(&self, sender: &Address, state_nonce: u64) -> u64 {
        let pending: HashSet<u64> = self
            .entries
            .iter()
            .filter(|e| e.stx.tx.sender == *sender)
            .map(|e| e.stx.tx.nonce)
            .collect();
        let mut nonce = state_nonce;
        while pending.contains(&nonce) {
            nonce += 1;
        }
        nonce
    }

    /// Admit a signed transaction, validating it against the
    /// current state. On success returns the signed-transaction
    /// hash. On failure the pool is unchanged.
    pub fn submit(
        &mut self,
        stx: SignedTransaction,
        chain_id: u64,
        state: &State,
    ) -> Result<Hash, MempoolError> {
        let encoded_len = stx.encode().len();
        if encoded_len > MAX_TX_BYTES {
            return Err(MempoolError::TxTooLarge { len: encoded_len });
        }
        stx.verify(chain_id)
            .map_err(|e| MempoolError::InvalidSignature(e.to_string()))?;
        stx.tx
            .validate()
            .map_err(MempoolError::InvalidTransaction)?;
        let tx_hash = stx.hash();
        if self.by_hash.contains(&tx_hash) {
            return Err(MempoolError::DuplicateTx { tx_hash });
        }
        let sender = stx.tx.sender;
        let nonce = stx.tx.nonce;
        if self.by_sender_nonce.contains(&(sender, nonce)) {
            return Err(MempoolError::DuplicateNonce { sender, nonce });
        }
        if !state.accounts.contains_key(&sender) {
            // Unbond/complete-unbond from a validator with no
            // account yet (audit fix E-05): a miner whose PoW
            // rewards auto-bonded holds a validator record but
            // may hold no account, and its unbond transactions
            // are how the account comes to exist. The state
            // machine admits exactly this case (nonce 0 against
            // the missing account), so the pool does too. Every
            // other body from an unknown sender is refused.
            let accountless_validator_unbond = matches!(
                stx.tx.body,
                TxBody::Unbond { .. } | TxBody::CompleteUnbond
            ) && state.validators.contains_key(&sender);
            if !accountless_validator_unbond {
                return Err(MempoolError::UnknownSender { sender });
            }
        }
        let expected = state.nonce(&sender);
        if nonce < expected {
            return Err(MempoolError::StaleNonce {
                expected,
                got: nonce,
            });
        }
        if self.entries.len() >= self.max_txs || self.bytes + encoded_len > self.max_bytes {
            return Err(MempoolError::MempoolFull);
        }
        self.by_hash.insert(tx_hash);
        self.by_sender_nonce.insert((sender, nonce));
        self.bytes += encoded_len;
        self.entries.push_back(Entry { stx });
        Ok(tx_hash)
    }

    /// The next candidates for block building, in arrival order,
    /// at most `limit`. This returns a snapshot (cloned): the
    /// caller applies each candidate to a scratch state and
    /// includes only the ones that apply. Nothing is removed
    /// here — removal happens when a block containing the
    /// transaction finalizes.
    pub fn candidates(&self, limit: usize) -> Vec<SignedTransaction> {
        self.entries
            .iter()
            .take(limit)
            .map(|e| e.stx.clone())
            .collect()
    }

    /// Remove one transaction by signed-transaction hash.
    /// Returns true when something was removed.
    pub fn remove(&mut self, tx_hash: &Hash) -> bool {
        if !self.by_hash.contains(tx_hash) {
            return false;
        }
        self.remove_many(std::slice::from_ref(tx_hash));
        true
    }

    /// Remove several transactions by signed-transaction hash
    /// (the ones a finalized block contained).
    pub fn remove_many(&mut self, tx_hashes: &[Hash]) {
        if tx_hashes.is_empty() {
            return;
        }
        let wanted: HashSet<&Hash> = tx_hashes.iter().collect();
        let mut kept = VecDeque::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            let hash = entry.stx.hash();
            if wanted.contains(&hash) {
                self.by_hash.remove(&hash);
                self.by_sender_nonce
                    .remove(&(entry.stx.tx.sender, entry.stx.tx.nonce));
                self.bytes -= entry.stx.encode().len();
            } else {
                kept.push_back(entry);
            }
        }
        self.entries = kept;
    }

    /// Drop transactions that can never become valid against the
    /// current state (see the module docs). Returns the number
    /// dropped. Runs after every finalized block.
    pub fn prune(&mut self, state: &State) -> usize {
        let before = self.entries.len();
        let mut kept = VecDeque::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if Self::is_permanently_invalid(&entry.stx, state) {
                let hash = entry.stx.hash();
                self.by_hash.remove(&hash);
                self.by_sender_nonce
                    .remove(&(entry.stx.tx.sender, entry.stx.tx.nonce));
                self.bytes -= entry.stx.encode().len();
            } else {
                kept.push_back(entry);
            }
        }
        self.entries = kept;
        before - self.entries.len()
    }

    /// Whether a pooled transaction can never apply against this
    /// state, whatever happens later. Stale nonces, claims for
    /// closed/missing tasks, verifications for claims that are no
    /// longer `Submitted`, disputes for claims that are no longer
    /// `Verified` or whose dispute window has closed, and task
    /// creations whose task id already exists. Everything else
    /// stays: a transfer to an underfunded account may become
    /// valid when the account is funded, a future-nonce
    /// transaction may become valid when the gap fills, and a
    /// claim for a not-yet-created task may become valid when
    /// the task is created.
    fn is_permanently_invalid(stx: &SignedTransaction, state: &State) -> bool {
        let tx = &stx.tx;
        // A nonce below the sender's current nonce can never
        // apply again.
        if tx.nonce < state.nonce(&tx.sender) {
            return true;
        }
        match &tx.body {
            TxBody::Transfer { .. } => false,
            // A bond can never apply twice (the nonce is
            // consumed), and whether it applies depends on the
            // balance at build time, not on any record the
            // mempool can see — so it stays, like a transfer.
            TxBody::Bond { .. } => false,
            // Unbond/complete-unbond (audit fix E-05): whether
            // they apply depends on the validator record at
            // build time (bonded stake, a pending unbond, its
            // maturity epoch) — an unbond that cannot apply now
            // may apply after a bond or a block reward, and a
            // complete-unbond submitted before maturity applies
            // when the unbond matures. Neither is provably dead
            // from the mempool's view, so both stay, like a
            // bond. The stale-nonce rule above still drops them
            // once their nonce is consumed.
            TxBody::Unbond { .. } | TxBody::CompleteUnbond => false,
            // Bridge transactions are never pruned by these
            // VCR-shaped rules (Phase 8, ADR-040): a mint or
            // release for an already-processed message fails at
            // build time and stays in the pool like any other
            // candidate that fails at build time (ADR-032) — it
            // is not provably dead from the mempool's view, and
            // the state machine is the authority on replay.
            TxBody::Bridge(_) => false,
            TxBody::Vcr(op) => match op {
                VcrOp::TaskCreate { spec } => {
                    let id = TaskRecord::derive_id(&tx.sender, tx.nonce, spec);
                    state.tasks.contains_key(&id)
                }
                VcrOp::ClaimSubmit { task_id, evidence } => {
                    match state.tasks.get(task_id) {
                        None => true,
                        Some(task) => {
                            if task.status != sicash_core::TaskStatus::Open {
                                return true;
                            }
                            // The claim itself already exists:
                            // resubmitting it can never apply.
                            let claim_id = ClaimRecord::derive_id(task_id, &tx.sender, evidence);
                            state.claims.contains_key(&claim_id)
                        }
                    }
                }
                VcrOp::ClaimVerify { claim_id } => match state.claims.get(claim_id) {
                    None => true,
                    Some(claim) => claim.status != sicash_core::ClaimStatus::Submitted,
                },
                VcrOp::ClaimDispute { claim_id, .. } => match state.claims.get(claim_id) {
                    None => true,
                    Some(claim) => {
                        if claim.status != sicash_core::ClaimStatus::Verified {
                            return true;
                        }
                        // The dispute window has closed: the
                        // claim is final and can never be
                        // disputed again. Same fallback as the
                        // state machine (ADR-028): a verified
                        // claim with no recorded verification
                        // epoch uses its creation epoch.
                        let verified_epoch = claim.verified_epoch.unwrap_or(claim.created_epoch);
                        state.current_epoch > verified_epoch + DISPUTE_WINDOW_EPOCHS
                    }
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_core::{
        Address, Amount, Genesis, Hash, TaskParams, TaskSpec, Transaction, TxBody, DEV_CHAIN_ID,
    };

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn addr_of(k: &SigningKey) -> Address {
        Address::from_pubkey(&k.verifying_key().to_bytes())
    }

    /// A state with two funded accounts (a, b). No validators.
    fn funded_state() -> (State, SigningKey, SigningKey) {
        let ka = key(0x11);
        let kb = key(0x22);
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        genesis
            .initial_balances
            .insert(addr_of(&ka), Amount(1_000_000));
        genesis
            .initial_balances
            .insert(addr_of(&kb), Amount(1_000_000));
        (genesis.into_state(), ka, kb)
    }

    fn transfer_tx(sender: &Address, nonce: u64, recipient: Address, amount: u128) -> Transaction {
        Transaction {
            sender: *sender,
            nonce,
            memo: Vec::new(),
            body: TxBody::Transfer {
                recipient,
                amount: Amount(amount),
            },
        }
    }

    fn signed(tx: Transaction, k: &SigningKey) -> SignedTransaction {
        SignedTransaction::sign(DEV_CHAIN_ID, tx, k)
    }

    fn puzzle_spec() -> TaskSpec {
        TaskSpec {
            params: TaskParams::HashPuzzle {
                // The floor target: 8 leading zero bits.
                target: Hash(sicash_core::floor_target()),
            },
        }
    }

    #[test]
    fn submit_accepts_a_valid_transfer() {
        let (state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let stx = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 100), &ka);
        let hash = pool.submit(stx, DEV_CHAIN_ID, &state).unwrap();
        assert_eq!(pool.len(), 1);
        assert!(pool.contains(&hash));
        assert_eq!(pool.pending_count_for(&addr_of(&ka)), 1);
        assert_eq!(pool.pending_count_for(&addr_of(&kb)), 0);
    }

    #[test]
    fn submit_accepts_a_valid_bond() {
        // Phase 10 (ADR-051): a Bond transaction flows through
        // the mempool like any other transaction, and is not
        // pruned as permanently invalid (its validity depends
        // on the balance at build time).
        let (state, ka, _kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let bond_tx = Transaction {
            sender: addr_of(&ka),
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bond {
                pubkey: ka.verifying_key().to_bytes(),
                amount: Amount(500),
            },
        };
        let stx = signed(bond_tx, &ka);
        let hash = pool.submit(stx, DEV_CHAIN_ID, &state).unwrap();
        assert_eq!(pool.len(), 1);
        assert!(pool.contains(&hash));
        // Still pooled after a prune pass: a bond is never
        // "permanently invalid" from the mempool's view.
        assert_eq!(pool.prune(&state), 0);
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn submit_accepts_unbond_from_a_miner_without_an_account() {
        // Audit fix E-05: a miner whose PoW rewards auto-bonded
        // holds a validator record but no account. Its unbond
        // transaction (nonce 0) must be admitted — it is how
        // the account comes to exist — and must survive pruning
        // (its applicability depends on the record at build
        // time). A transfer from the same account-less sender
        // is still an unknown sender.
        let (mut state, _ka, kb) = funded_state();
        let miner = key(0xE5);
        let miner_addr = addr_of(&miner);
        state
            .credit_block_reward(&miner_addr, &miner.verifying_key().to_bytes(), Amount(5_000))
            .unwrap();
        assert!(!state.accounts.contains_key(&miner_addr));
        let mut pool = Mempool::with_defaults();
        let unbond_tx = Transaction {
            sender: miner_addr,
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Unbond {
                amount: Amount(5_000),
            },
        };
        let stx = signed(unbond_tx, &miner);
        let hash = pool.submit(stx, DEV_CHAIN_ID, &state).unwrap();
        assert_eq!(pool.len(), 1);
        assert!(pool.contains(&hash));
        assert_eq!(pool.prune(&state), 0);
        // The same sender's transfer is refused: no account.
        let transfer = signed(transfer_tx(&miner_addr, 1, addr_of(&kb), 10), &miner);
        assert_eq!(
            pool.submit(transfer, DEV_CHAIN_ID, &state),
            Err(MempoolError::UnknownSender {
                sender: miner_addr
            })
        );
        // And an unbond from a sender with neither account nor
        // validator record is refused too.
        let stranger = key(0x66);
        let stranger_unbond = signed(
            Transaction {
                sender: addr_of(&stranger),
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::CompleteUnbond,
            },
            &stranger,
        );
        assert_eq!(
            pool.submit(stranger_unbond, DEV_CHAIN_ID, &state),
            Err(MempoolError::UnknownSender {
                sender: addr_of(&stranger)
            })
        );
    }

    #[test]
    fn submit_rejects_a_bond_with_the_wrong_pubkey() {
        let (state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let bond_tx = Transaction {
            sender: addr_of(&ka),
            nonce: 0,
            memo: Vec::new(),
            body: TxBody::Bond {
                pubkey: kb.verifying_key().to_bytes(),
                amount: Amount(500),
            },
        };
        let stx = signed(bond_tx, &ka);
        assert!(matches!(
            pool.submit(stx, DEV_CHAIN_ID, &state),
            Err(MempoolError::InvalidTransaction(_))
        ));
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn duplicate_signed_tx_is_rejected() {
        let (state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let stx = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 100), &ka);
        pool.submit(stx.clone(), DEV_CHAIN_ID, &state).unwrap();
        assert_eq!(
            pool.submit(stx, DEV_CHAIN_ID, &state),
            Err(MempoolError::DuplicateTx {
                tx_hash: signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 100), &ka).hash()
            })
        );
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn same_sender_nonce_with_different_body_is_rejected() {
        let (state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let first = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 100), &ka);
        pool.submit(first, DEV_CHAIN_ID, &state).unwrap();
        // A different amount, same sender and nonce: a
        // replacement attempt. There is no fee market, so the
        // first one wins and this is rejected, not swapped in.
        let second = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 200), &ka);
        assert_eq!(
            pool.submit(second, DEV_CHAIN_ID, &state),
            Err(MempoolError::DuplicateNonce {
                sender: addr_of(&ka),
                nonce: 0
            })
        );
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn replay_after_inclusion_is_a_stale_nonce() {
        let (mut state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let stx = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 100), &ka);
        pool.submit(stx.clone(), DEV_CHAIN_ID, &state).unwrap();
        // The transaction is included in a block: the state
        // nonce moves on. Resubmitting the same signed bytes is
        // now a stale nonce, not just a duplicate.
        state.apply_signed_transaction(&stx, DEV_CHAIN_ID).unwrap();
        pool.remove_many(&[stx.hash()]);
        assert_eq!(pool.len(), 0);
        assert_eq!(
            pool.submit(stx, DEV_CHAIN_ID, &state),
            Err(MempoolError::StaleNonce {
                expected: 1,
                got: 0
            })
        );
    }

    #[test]
    fn bad_signature_is_rejected() {
        let (state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let mut stx = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 100), &ka);
        // Tamper with the amount after signing.
        if let TxBody::Transfer { amount, .. } = &mut stx.tx.body {
            *amount = Amount(999);
        }
        assert!(matches!(
            pool.submit(stx, DEV_CHAIN_ID, &state),
            Err(MempoolError::InvalidSignature(_))
        ));
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn unknown_sender_is_rejected() {
        let (state, ka, kb) = funded_state();
        let stranger = key(0x33);
        let mut pool = Mempool::with_defaults();
        let stx = signed(
            transfer_tx(&addr_of(&stranger), 0, addr_of(&kb), 100),
            &stranger,
        );
        let _ = ka;
        assert_eq!(
            pool.submit(stx, DEV_CHAIN_ID, &state),
            Err(MempoolError::UnknownSender {
                sender: addr_of(&stranger)
            })
        );
    }

    #[test]
    fn future_nonce_is_admitted_and_becomes_valid_when_the_gap_fills() {
        let (mut state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        // Nonce 1 arrives before nonce 0: admitted (future
        // nonce), but it cannot be applied yet.
        let future = signed(transfer_tx(&addr_of(&ka), 1, addr_of(&kb), 100), &ka);
        pool.submit(future.clone(), DEV_CHAIN_ID, &state).unwrap();
        let mut scratch = state.clone();
        assert!(scratch
            .apply_signed_transaction(&future, DEV_CHAIN_ID)
            .is_err());
        // The gap fills: nonce 0 applies, and now the future
        // transaction applies against the new state.
        let gap = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 50), &ka);
        state.apply_signed_transaction(&gap, DEV_CHAIN_ID).unwrap();
        let mut scratch = state.clone();
        assert!(scratch
            .apply_signed_transaction(&future, DEV_CHAIN_ID)
            .is_ok());
        // And pruning keeps the future transaction: its nonce
        // is not stale.
        assert_eq!(pool.prune(&state), 0);
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn next_nonce_fills_a_gap_left_by_a_pruned_transaction() {
        let (mut state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        // Two transfers from a, nonces 0 and 1.
        let first = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 10), &ka);
        let second = signed(transfer_tx(&addr_of(&ka), 1, addr_of(&kb), 10), &ka);
        pool.submit(first.clone(), DEV_CHAIN_ID, &state).unwrap();
        pool.submit(second.clone(), DEV_CHAIN_ID, &state).unwrap();
        assert_eq!(pool.next_nonce_for(&addr_of(&ka), 0), 2);
        // The first transaction applies; the second is somehow
        // dropped from the pool (simulating a prune of a
        // transaction that could never apply). The next nonce
        // must be 1 — the gap — not 2.
        state
            .apply_signed_transaction(&first, DEV_CHAIN_ID)
            .unwrap();
        pool.remove(&second.hash());
        assert_eq!(pool.next_nonce_for(&addr_of(&ka), 1), 1);
        // A new transaction can now take nonce 1 and apply.
        let replacement = signed(transfer_tx(&addr_of(&ka), 1, addr_of(&kb), 20), &ka);
        pool.submit(replacement.clone(), DEV_CHAIN_ID, &state)
            .unwrap();
        state
            .apply_signed_transaction(&replacement, DEV_CHAIN_ID)
            .unwrap();
        assert_eq!(state.nonce(&addr_of(&ka)), 2);
    }

    #[test]
    fn capacity_full_rejects_new_submissions() {
        let (state, ka, kb) = funded_state();
        let mut pool = Mempool::new(2, usize::MAX);
        for nonce in 0..2 {
            let stx = signed(transfer_tx(&addr_of(&ka), nonce, addr_of(&kb), 10), &ka);
            pool.submit(stx, DEV_CHAIN_ID, &state).unwrap();
        }
        // A third transaction from b (fresh sender, valid
        // nonce) is rejected for capacity, not for validity.
        let stx = signed(transfer_tx(&addr_of(&kb), 0, addr_of(&ka), 10), &kb);
        assert_eq!(
            pool.submit(stx, DEV_CHAIN_ID, &state),
            Err(MempoolError::MempoolFull)
        );
        assert_eq!(pool.len(), 2);
    }

    #[test]
    fn candidates_are_fifo() {
        let (state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let mut hashes = Vec::new();
        for nonce in 0..3 {
            let stx = signed(transfer_tx(&addr_of(&ka), nonce, addr_of(&kb), 10), &ka);
            hashes.push(stx.hash());
            pool.submit(stx, DEV_CHAIN_ID, &state).unwrap();
        }
        let got: Vec<Hash> = pool.candidates(10).iter().map(|t| t.hash()).collect();
        assert_eq!(got, hashes);
        // The limit is respected.
        assert_eq!(pool.candidates(2).len(), 2);
    }

    #[test]
    fn prune_drops_stale_nonces_but_keeps_valid_ones() {
        let (mut state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let first = signed(transfer_tx(&addr_of(&ka), 0, addr_of(&kb), 10), &ka);
        let second = signed(transfer_tx(&addr_of(&ka), 1, addr_of(&kb), 10), &ka);
        pool.submit(first.clone(), DEV_CHAIN_ID, &state).unwrap();
        pool.submit(second.clone(), DEV_CHAIN_ID, &state).unwrap();
        // Nonce 0 applies in a block (but the pool is not told
        // via remove_many — prune alone must catch it).
        state
            .apply_signed_transaction(&first, DEV_CHAIN_ID)
            .unwrap();
        assert_eq!(pool.prune(&state), 1);
        assert_eq!(pool.len(), 1);
        assert!(pool.contains(&second.hash()));
    }

    #[test]
    fn prune_drops_claim_verify_for_a_claim_that_is_no_longer_submitted() {
        let (mut state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        // a creates a puzzle task; b submits a claim; the claim
        // is verified by a (via the state machine, not the
        // pool). A ClaimVerify transaction for that claim, still
        // sitting in the pool, can never apply again.
        let create = signed(
            Transaction {
                sender: addr_of(&ka),
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Vcr(VcrOp::TaskCreate {
                    spec: puzzle_spec(),
                }),
            },
            &ka,
        );
        state
            .apply_signed_transaction(&create, DEV_CHAIN_ID)
            .unwrap();
        let task_id = *state.tasks.keys().next().unwrap();
        // Solve the puzzle: brute-force a preimage at the floor.
        let mut preimage: u64 = 0;
        let evidence = loop {
            let ev = preimage.to_be_bytes().to_vec();
            if sicash_core::verify_claim(state.tasks.get(&task_id).unwrap(), &ev).is_ok() {
                break ev;
            }
            preimage += 1;
        };
        let submit = signed(
            Transaction {
                sender: addr_of(&kb),
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Vcr(VcrOp::ClaimSubmit {
                    task_id,
                    evidence: evidence.clone(),
                }),
            },
            &kb,
        );
        state
            .apply_signed_transaction(&submit, DEV_CHAIN_ID)
            .unwrap();
        let claim_id = *state.claims.keys().next().unwrap();
        // A verify tx for this claim enters the pool...
        let verify = signed(
            Transaction {
                sender: addr_of(&ka),
                nonce: 1,
                memo: Vec::new(),
                body: TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
            },
            &ka,
        );
        pool.submit(verify, DEV_CHAIN_ID, &state).unwrap();
        // ...then the claim is verified through another path
        // (a second verify tx applied directly to the state).
        state
            .apply_signed_transaction(
                &signed(
                    Transaction {
                        sender: addr_of(&ka),
                        nonce: 1,
                        memo: Vec::new(),
                        body: TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
                    },
                    &ka,
                ),
                DEV_CHAIN_ID,
            )
            .unwrap();
        assert_eq!(state.points(&addr_of(&kb)), 1);
        assert_eq!(pool.prune(&state), 1);
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn prune_drops_claim_submit_for_a_closed_task() {
        let (mut state, ka, kb) = funded_state();
        let mut pool = Mempool::with_defaults();
        let create = signed(
            Transaction {
                sender: addr_of(&ka),
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Vcr(VcrOp::TaskCreate {
                    spec: puzzle_spec(),
                }),
            },
            &ka,
        );
        state
            .apply_signed_transaction(&create, DEV_CHAIN_ID)
            .unwrap();
        let task_id = *state.tasks.keys().next().unwrap();
        // A claim-submit for the task enters the pool...
        let submit = signed(
            Transaction {
                sender: addr_of(&kb),
                nonce: 0,
                memo: Vec::new(),
                body: TxBody::Vcr(VcrOp::ClaimSubmit {
                    task_id,
                    evidence: vec![1, 2, 3],
                }),
            },
            &kb,
        );
        pool.submit(submit, DEV_CHAIN_ID, &state).unwrap();
        // ...then the task closes (another claim is submitted
        // and verified directly against the state).
        let mut preimage: u64 = 0;
        let evidence = loop {
            let ev = preimage.to_be_bytes().to_vec();
            if sicash_core::verify_claim(state.tasks.get(&task_id).unwrap(), &ev).is_ok() {
                break ev;
            }
            preimage += 1;
        };
        state
            .apply_signed_transaction(
                &signed(
                    Transaction {
                        sender: addr_of(&ka),
                        nonce: 1,
                        memo: Vec::new(),
                        body: TxBody::Vcr(VcrOp::ClaimSubmit {
                            task_id,
                            evidence: evidence.clone(),
                        }),
                    },
                    &ka,
                ),
                DEV_CHAIN_ID,
            )
            .unwrap();
        let claim_id = state
            .claims
            .iter()
            .find(|(_, c)| c.claimant == addr_of(&ka))
            .map(|(id, _)| *id)
            .unwrap();
        state
            .apply_signed_transaction(
                &signed(
                    Transaction {
                        sender: addr_of(&kb),
                        nonce: 0,
                        memo: Vec::new(),
                        body: TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
                    },
                    &kb,
                ),
                DEV_CHAIN_ID,
            )
            .unwrap();
        assert_eq!(
            state.tasks.get(&task_id).unwrap().status,
            sicash_core::TaskStatus::Closed
        );
        assert_eq!(pool.prune(&state), 1);
        assert_eq!(pool.len(), 0);
    }
}
