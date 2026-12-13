//! SICASH canonical core: types, deterministic encoding, hashing,
//! Merkle trees, staking records, and the state machine.
//!
//! This crate has exactly two external dependencies (`sha2`,
//! `ed25519-dalek`). It must never depend on consensus, networking,
//! or the node CLI: the core is the bottom layer and everything else
//! builds on it.
//!
//! See PROTOCOL_SPEC.md for the wire format this code implements.

pub mod block_daa;
pub mod bridge;
pub mod difficulty;
pub mod encoding;
pub mod epoch;
pub mod hash;
pub mod merkle;
pub mod module_store;
pub mod modules;
pub mod payout;
pub mod sandbox;
pub mod stake;
pub mod state;
pub mod types;
pub mod vcr;

pub use block_daa::{
    asert_next_difficulty, lwma_next_difficulty, median_time_past, pow_target_for_height,
    target_from_difficulty, LwmaBlock, ASERT_HALFLIFE_SECS, BLOCK_TARGET_SPACING_SECS,
    DAA_FUTURE_LIMIT_SECS, DIFFICULTY_SCALE, GENESIS_BLOCK_DIFFICULTY, LWMA_MAX_ADJUST_FACTOR,
    LWMA_MAX_SOLVE_TIME_FACTOR, LWMA_WINDOW, MTP_WINDOW,
};
pub use bridge::{
    BridgeBurnRecord, BridgeLedger, BridgeLockRecord, BridgeMessage, BridgeMessageKind, BridgeOp,
    BRIDGE_MESSAGE_DOMAIN,
};
pub use epoch::{
    epoch_end_height, epoch_of, epoch_of_blocks, epoch_start_height, is_burn_effective,
    is_burn_suspended, pool_for_epoch, settle_epoch, EpochTracker, BURN_SUSPENSION_EPOCHS,
    EPOCH_LENGTH_BLOCKS, EVIDENCE_WINDOW_EPOCHS, HALVING_INTERVAL_EPOCHS, INITIAL_POOL_PER_DAY,
    SETTLEMENT_DELAY_EPOCHS, TOTAL_SUPPLY_CONVERGED,
};
pub use merkle::MAX_MERKLE_PROOF_SIBLINGS;
pub use payout::{
    burn_due_for_solutions, burn_suspended, charge_burn, credit_block_reward, daily_pool_for_epoch,
    daily_pool_for_epoch_with_params, distribute_epoch_rewards, distribute_point_reward,
    epoch_duration_seconds, is_active_validator, is_settled, max_solutions_for_balance,
    settlement_epoch, solver_pool, transition_height_reached, transition_threshold_reached,
    transition_triggered, verifier_share, BlockRewardCredit, BurnCharge, PayoutError,
    BLOCKS_PER_EPOCH, BLOCK_TARGET_SECONDS, BURN_PER_SOLUTION, INITIAL_DAILY_POOL, MAX_VALIDATORS,
    MINIMUM_BOND, POW_BLOCK_REWARD, SUPPLY_CAP, TRANSITION_HEIGHT, TRANSITION_STAKE_THRESHOLD,
    VERIFIER_SHARE_BPS,
};

pub use difficulty::{
    adjust_target, cap_target, difficulty_bits, floor_target, meets_difficulty, target_for_bits,
    DIFFICULTY_CAP_BITS, DIFFICULTY_FLOOR_BITS, MAX_ADJUST_FACTOR, TARGET_SOLUTIONS_PER_EPOCH,
};
pub use encoding::DecodeError;
pub use hash::{from_hex, sha256, sha256_multi, to_hex, HexError};
pub use merkle::{merkle_proof, merkle_root, verify_merkle_proof, MerkleProof};
pub use module_store::{ModuleStore, StoreEntry, StoreError};
pub use modules::{
    builtin_registry, hash_cost, run_with_timeout, solve_known_answer, Budget, BudgetExceeded,
    IsolatedError, IsolatedRunner, ManifestError, ModuleAdapter, ModuleManifest, ModulePermission,
    ModuleRegistry, ModuleVersion, RegistryError, ResourceLimits, SandboxError, SolveOutcome,
    VerificationRule, MODULE_INTERFACE_VERSION,
};
pub use sandbox::{SandboxLevel, SandboxMode};
pub use stake::{EpochRecord, ValidatorRecord, ValidatorStatus, UNBONDING_DELAY_EPOCHS};
pub use state::{
    Account, BlockContext, BlockError, BlockReceipt, BurnCategory, BurnLedgers, Genesis, Receipt,
    State, StateError,
};
pub use types::{
    Address, Amount, Block, BlockHeader, DisputeReason, Hash, SignatureError, SignedTransaction,
    Transaction, TxBody, ValidationError, VcrOp, ADDRESS_DOMAIN, BLOCK_HEADER_LEN,
    COMPLETE_UNBOND_BODY_TAG, DEV_CHAIN_ID, MAX_BLOCK_TXS, MAX_MEMO_LEN, MIN_SIGNED_TX_LEN,
    PROTOCOL_VERSION, PUBLIC_TESTNET_CHAIN_ID, PUBLIC_TESTNET_CHAIN_ID_2, PUBLIC_TESTNET_CHAIN_ID_3,
    PUBLIC_TESTNET_CHAIN_ID_4, TX_SIGN_DOMAIN, UNBOND_BODY_TAG,
};
pub use vcr::{
    known_answer_fn, swu_for_verified_claim, verify_claim, ClaimRecord, ClaimRejectReason,
    ClaimStatus, TaskKind, TaskParams, TaskRecord, TaskSpec, TaskStatus, VerifyError, CLAIM_DOMAIN,
    DISPUTE_WINDOW_EPOCHS, MAX_EVIDENCE_LEN, MAX_KNOWN_ANSWER_INPUT_LEN, MAX_PUZZLE_PREIMAGE_LEN,
    MAX_SCORE_LEN, POINTS_PER_VERIFIED_CLAIM, PUZZLE_DOMAIN, TASK_DOMAIN,
};
