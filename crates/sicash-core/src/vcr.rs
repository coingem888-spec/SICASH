//! Contribution Verification Registry (VCR) and Universal Work
//! Measurement (UWM) — Phase 4.
//!
//! Implements PROTOCOL_SPEC.md §10 and master plan §2.3 (VCR) and
//! §2.4 (UWM), for controlled benchmark tasks only. Arbitrary AI
//! work is NOT verifiable here and is not claimed to be (see B4 in
//! OPEN_QUESTIONS.md and ADR-020).
//!
//! The verification pattern for every Phase 4 task kind is the
//! same, and it is the whole point of Q-08 (cheap verification):
//! the task specification commits to the expected output with a
//! SHA-256 hash, the solver submits the output bytes as evidence,
//! and the adapter does ONE hash and compares. Producing the
//! output costs the work; verifying it costs one hash. The
//! security of the check is the preimage resistance of SHA-256:
//! a solver cannot submit an output it did not compute, because
//! it cannot guess bytes whose hash equals the committed value.
//! The adapter NEVER recomputes the task — recomputation would
//! cost as much as solving and would violate Q-08.
//!
//! What this does NOT prove (stated plainly, ADR-020): the
//! protocol verifies that the submitted output is CORRECT, not
//! that the claimant performed the computation itself. Once an
//! output is public, anyone can copy the bytes. Phase 4 closes
//! that hole structurally, not cryptographically: each task
//! accepts at most ONE verified claim (the first valid one closes
//! the task), so a copied output submitted after the close earns
//! nothing. Whether the first solver computed or copied is
//! undecidable on-chain — that is the B4 limit, and it stays
//! open.
//!
//! Points (ADR-021, Boss decision ADR-003): 1 verified claim =
//! 1 point, regardless of the task kind or the resources the
//! solver spent. Points are recorded in the state points ledger;
//! they are NOT voting power, NOT spendable balance, and NOT
//! convertible to tokens in Phase 4 — conversion is Phase 5
//! economics, which requires B1/B2/B4/B5 approval. There is no
//! mint function anywhere in this module.

use crate::encoding::{put_bytes, put_fixed, put_u32, put_u64, put_u8, DecodeError, Reader};
use crate::hash::sha256_multi;
use crate::types::{Address, Hash};

/// Domain separator for task-id derivation.
pub const TASK_DOMAIN: &[u8] = b"sicash-task-v1";
/// Domain separator for claim-id derivation.
pub const CLAIM_DOMAIN: &[u8] = b"sicash-claim-v1";
/// Domain separator for the hash-puzzle preimage check.
pub const PUZZLE_DOMAIN: &[u8] = b"sicash-task-v1";

/// Maximum evidence bytes in a claim (all kinds).
pub const MAX_EVIDENCE_LEN: usize = 1024;
/// Maximum preimage bytes for a hash-puzzle claim.
pub const MAX_PUZZLE_PREIMAGE_LEN: usize = 64;
/// Maximum input bytes in a known-answer task spec.
pub const MAX_KNOWN_ANSWER_INPUT_LEN: usize = 256;
/// Maximum score bytes in a benchmark claim.
pub const MAX_SCORE_LEN: usize = 64;

/// Points awarded for one verified claim (ADR-003, ADR-021).
/// 1 problem = 1 point, whatever the solver spent.
pub const POINTS_PER_VERIFIED_CLAIM: u64 = 1;

/// Dispute window, in epochs (Phase 5, ADR-028, B5 parameter):
/// a verified claim may be disputed while
/// `current_epoch <= verified_epoch + DISPUTE_WINDOW_EPOCHS`.
/// After that the claim is final and its point settles. A B5
/// simulation value, not a mainnet value.
pub const DISPUTE_WINDOW_EPOCHS: u64 = 2;

/// Task kinds. Tags are part of the canonical encoding; never
/// renumber a tag, only append new ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    /// Find a preimage whose hash is below a target (PoW-style
    /// puzzle; no creator knowledge needed).
    HashPuzzle = 0,
    /// Compute a named deterministic function on an input; the
    /// spec commits to the expected output hash.
    KnownAnswer = 1,
    /// Run a fixed deterministic benchmark workload; the spec
    /// commits to the expected score hash.
    Benchmark = 2,
    /// Transform input bytes to output bytes; the spec commits to
    /// the input hash and the expected output hash.
    DataTransform = 3,
    /// Return stored data bytes; the spec commits to the data hash
    /// and size (a retrieval proof for small data).
    StorageRetrieve = 4,
    /// Relay gossip. Measurable in principle (Q-09) but attribution
    /// is undefined — this kind is NEVER awardable (ADR-020).
    Relay = 5,
    /// Deterministic AI inference with a pre-committed output:
    /// fixed model hash, prompt hash, seed, and expected output
    /// hash. Open-ended inference has no expected hash and cannot
    /// be a task (ADR-020).
    AiInference = 6,
}

impl TaskKind {
    /// The byte tag for this kind in canonical encodings.
    pub fn tag(self) -> u8 {
        self as u8
    }

    /// Decode a tag; unknown tags are rejected.
    pub fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            0 => Ok(TaskKind::HashPuzzle),
            1 => Ok(TaskKind::KnownAnswer),
            2 => Ok(TaskKind::Benchmark),
            3 => Ok(TaskKind::DataTransform),
            4 => Ok(TaskKind::StorageRetrieve),
            5 => Ok(TaskKind::Relay),
            6 => Ok(TaskKind::AiInference),
            _ => Err(DecodeError::InvalidValue("unknown task kind tag")),
        }
    }

    /// Human-readable name.
    pub fn name(self) -> &'static str {
        match self {
            TaskKind::HashPuzzle => "hash-puzzle",
            TaskKind::KnownAnswer => "known-answer",
            TaskKind::Benchmark => "benchmark",
            TaskKind::DataTransform => "data-transform",
            TaskKind::StorageRetrieve => "storage-retrieve",
            TaskKind::Relay => "relay",
            TaskKind::AiInference => "ai-inference",
        }
    }

    /// Parse a kind name (the inverse of [`TaskKind::name`]),
    /// used by module manifests.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "hash-puzzle" => Some(TaskKind::HashPuzzle),
            "known-answer" => Some(TaskKind::KnownAnswer),
            "benchmark" => Some(TaskKind::Benchmark),
            "data-transform" => Some(TaskKind::DataTransform),
            "storage-retrieve" => Some(TaskKind::StorageRetrieve),
            "relay" => Some(TaskKind::Relay),
            "ai-inference" => Some(TaskKind::AiInference),
            _ => None,
        }
    }
}

/// Named deterministic functions for known-answer tasks. These
/// codes are DESCRIPTIVE only: they tell a solver what to compute.
/// The protocol never executes them (see the module docs) — the
/// adapter checks the output hash against the committed hash.
pub mod known_answer_fn {
    /// SHA-256 iterated `rounds` times over the input.
    pub const ITER_HASH: u8 = 0;
    /// Sum of squares 1..n, where n is the input as a u64.
    pub const SUM_SQUARES: u8 = 1;
    /// Fibonacci(n), where n is the input as a u64.
    pub const FIBONACCI: u8 = 2;
}

/// Kind-specific task parameters. The encoding is
/// `kind(u8) || params...` (see `TaskSpec::encode`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskParams {
    /// `target(32)`: a preimage wins when
    /// `SHA-256(b"sicash-task-v1" || task_id || preimage)` is
    /// lexicographically below `target` (as a big-endian u256).
    HashPuzzle { target: Hash },
    /// `function(u8) || input(bytes) || expected_output_hash(32)`.
    KnownAnswer {
        function: u8,
        input: Vec<u8>,
        expected_output_hash: Hash,
    },
    /// `benchmark_id(u32 BE) || workload_hash(32) ||
    /// expected_score_hash(32)`.
    Benchmark {
        benchmark_id: u32,
        workload_hash: Hash,
        expected_score_hash: Hash,
    },
    /// `input_hash(32) || expected_output_hash(32)`.
    DataTransform {
        input_hash: Hash,
        expected_output_hash: Hash,
    },
    /// `data_hash(32) || size(u64 BE)`.
    StorageRetrieve { data_hash: Hash, size: u64 },
    /// No parameters. Claims against a relay task are always
    /// rejected as unsupported (ADR-020).
    Relay,
    /// `model_hash(32) || prompt_hash(32) ||
    /// expected_output_hash(32) || seed(u64 BE)`.
    AiInference {
        model_hash: Hash,
        prompt_hash: Hash,
        expected_output_hash: Hash,
        seed: u64,
    },
}

impl TaskParams {
    /// The kind this parameter set belongs to.
    pub fn kind(&self) -> TaskKind {
        match self {
            TaskParams::HashPuzzle { .. } => TaskKind::HashPuzzle,
            TaskParams::KnownAnswer { .. } => TaskKind::KnownAnswer,
            TaskParams::Benchmark { .. } => TaskKind::Benchmark,
            TaskParams::DataTransform { .. } => TaskKind::DataTransform,
            TaskParams::StorageRetrieve { .. } => TaskKind::StorageRetrieve,
            TaskParams::Relay => TaskKind::Relay,
            TaskParams::AiInference { .. } => TaskKind::AiInference,
        }
    }

    /// Canonical encoding of the parameters (without the kind tag).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            TaskParams::HashPuzzle { target } => {
                put_fixed(&mut out, &target.0);
            }
            TaskParams::KnownAnswer {
                function,
                input,
                expected_output_hash,
            } => {
                put_u8(&mut out, *function);
                put_bytes(&mut out, input);
                put_fixed(&mut out, &expected_output_hash.0);
            }
            TaskParams::Benchmark {
                benchmark_id,
                workload_hash,
                expected_score_hash,
            } => {
                put_u32(&mut out, *benchmark_id);
                put_fixed(&mut out, &workload_hash.0);
                put_fixed(&mut out, &expected_score_hash.0);
            }
            TaskParams::DataTransform {
                input_hash,
                expected_output_hash,
            } => {
                put_fixed(&mut out, &input_hash.0);
                put_fixed(&mut out, &expected_output_hash.0);
            }
            TaskParams::StorageRetrieve { data_hash, size } => {
                put_fixed(&mut out, &data_hash.0);
                put_u64(&mut out, *size);
            }
            TaskParams::Relay => {}
            TaskParams::AiInference {
                model_hash,
                prompt_hash,
                expected_output_hash,
                seed,
            } => {
                put_fixed(&mut out, &model_hash.0);
                put_fixed(&mut out, &prompt_hash.0);
                put_fixed(&mut out, &expected_output_hash.0);
                put_u64(&mut out, *seed);
            }
        }
        out
    }

    /// Decode parameters for `kind` from the reader.
    pub fn decode_from(kind: TaskKind, r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match kind {
            TaskKind::HashPuzzle => Ok(TaskParams::HashPuzzle {
                target: Hash(r.fixed()?),
            }),
            TaskKind::KnownAnswer => {
                let function = r.u8()?;
                let input = r.bytes(MAX_KNOWN_ANSWER_INPUT_LEN)?;
                let expected_output_hash = Hash(r.fixed()?);
                Ok(TaskParams::KnownAnswer {
                    function,
                    input,
                    expected_output_hash,
                })
            }
            TaskKind::Benchmark => Ok(TaskParams::Benchmark {
                benchmark_id: r.u32()?,
                workload_hash: Hash(r.fixed()?),
                expected_score_hash: Hash(r.fixed()?),
            }),
            TaskKind::DataTransform => Ok(TaskParams::DataTransform {
                input_hash: Hash(r.fixed()?),
                expected_output_hash: Hash(r.fixed()?),
            }),
            TaskKind::StorageRetrieve => Ok(TaskParams::StorageRetrieve {
                data_hash: Hash(r.fixed()?),
                size: r.u64()?,
            }),
            TaskKind::Relay => Ok(TaskParams::Relay),
            TaskKind::AiInference => Ok(TaskParams::AiInference {
                model_hash: Hash(r.fixed()?),
                prompt_hash: Hash(r.fixed()?),
                expected_output_hash: Hash(r.fixed()?),
                seed: r.u64()?,
            }),
        }
    }
}

/// A task specification: its kind plus its parameters.
///
/// Canonical encoding: `kind(u8) || params`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSpec {
    pub params: TaskParams,
}

impl TaskSpec {
    /// The kind of this task.
    pub fn kind(&self) -> TaskKind {
        self.params.kind()
    }

    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.kind().tag()];
        out.extend_from_slice(&self.params.encode());
        out
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let spec = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(spec)
    }

    /// Decode from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let kind = TaskKind::from_tag(r.u8()?)?;
        let params = TaskParams::decode_from(kind, r)?;
        Ok(Self { params })
    }

    /// Hash of the canonical spec encoding. Binds a task id to its
    /// exact content.
    pub fn spec_hash(&self) -> Hash {
        Hash::of(&self.encode())
    }

    /// Spec-level validation (also enforced by the transaction
    /// validator and the state machine — the same rule in all
    /// three places, so no path can create a malformed task).
    /// Returns `Err(&'static str)` with the reason on failure.
    pub fn validate(&self) -> Result<(), &'static str> {
        match &self.params {
            TaskParams::HashPuzzle { target } => {
                if *target == Hash::zero() {
                    // No preimage can hash below zero: unsolvable.
                    return Err("hash-puzzle target is zero (unsolvable)");
                }
                Ok(())
            }
            TaskParams::KnownAnswer { input, .. } => {
                if input.len() > MAX_KNOWN_ANSWER_INPUT_LEN {
                    return Err("known-answer input exceeds maximum length");
                }
                Ok(())
            }
            TaskParams::StorageRetrieve { size, .. } => {
                if *size == 0 || *size > MAX_EVIDENCE_LEN as u64 {
                    return Err("storage-retrieve size must be 1..=1024 bytes");
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// Status of a task in the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    /// Accepting claims.
    Open = 0,
    /// A claim has been verified; no further claims accepted.
    /// One task = one point (ADR-021).
    Closed = 1,
}

impl TaskStatus {
    pub fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            0 => Ok(TaskStatus::Open),
            1 => Ok(TaskStatus::Closed),
            _ => Err(DecodeError::InvalidValue("unknown task status tag")),
        }
    }
}

/// One registered task.
///
/// Canonical encoding (for the state encoding, PROTOCOL_SPEC.md
/// §2.5): `id(32) || spec || creator(32) || status(u8) ||
/// created_epoch(u64 BE)`. Records are never decoded from bytes
/// in Phase 4 — state is rebuilt by replaying blocks, not by
/// loading serialized state — so only `encode` exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRecord {
    /// Task id (see [`TaskRecord::derive_id`]).
    pub id: Hash,
    /// The task specification.
    pub spec: TaskSpec,
    /// Address that created the task.
    pub creator: Address,
    /// Open or closed.
    pub status: TaskStatus,
    /// Epoch in which the task was created.
    pub created_epoch: u64,
}

impl TaskRecord {
    /// Derive a task id: `SHA-256(b"sicash-task-v1" || creator(32)
    /// || creator_nonce(u64 BE) || spec_hash(32))`. The creator
    /// nonce makes ids unique per creator even for identical
    /// specs; the spec hash binds the id to the exact content.
    pub fn derive_id(creator: &Address, creator_nonce: u64, spec: &TaskSpec) -> Hash {
        let spec_hash = spec.spec_hash();
        let mut nonce_bytes = [0u8; 8];
        nonce_bytes.copy_from_slice(&creator_nonce.to_be_bytes());
        Hash(sha256_multi(&[
            TASK_DOMAIN,
            &creator.0,
            &nonce_bytes,
            &spec_hash.0,
        ]))
    }

    /// Canonical encoding (see the struct docs).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_fixed(&mut out, &self.id.0);
        out.extend_from_slice(&self.spec.encode());
        put_fixed(&mut out, &self.creator.0);
        put_u8(&mut out, self.status as u8);
        put_u64(&mut out, self.created_epoch);
        out
    }
}

/// Status of a claim in the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimStatus {
    /// Submitted, awaiting verification.
    Submitted = 0,
    /// Verified by a non-claimant; points awarded.
    Verified = 1,
    /// Rejected (verification failed, kind unsupported, or the
    /// task closed first, or a dispute was upheld).
    Rejected = 2,
}

impl ClaimStatus {
    pub fn from_tag(tag: u8) -> Result<Self, DecodeError> {
        match tag {
            0 => Ok(ClaimStatus::Submitted),
            1 => Ok(ClaimStatus::Verified),
            2 => Ok(ClaimStatus::Rejected),
            _ => Err(DecodeError::InvalidValue("unknown claim status tag")),
        }
    }
}

/// Why a claim was rejected. Stored as one byte in the record;
/// the full detail is re-derivable by re-running the adapter on
/// the stored evidence, so no information is lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimRejectReason {
    /// The verification adapter rejected the evidence.
    VerifyFailed = 1,
    /// The task kind is never awardable (relay, ADR-020).
    UnsupportedKind = 2,
    /// The task closed (another claim verified first) before this
    /// claim was resolved.
    TaskClosed = 3,
}

impl ClaimRejectReason {
    pub fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => None,
            1 => Some(ClaimRejectReason::VerifyFailed),
            2 => Some(ClaimRejectReason::UnsupportedKind),
            3 => Some(ClaimRejectReason::TaskClosed),
            _ => None,
        }
    }

    pub fn tag(self) -> u8 {
        self as u8
    }
}

/// One submitted claim.
///
/// Canonical encoding (for the state encoding, PROTOCOL_SPEC.md
/// §2.5): `id(32) || task_id(32) || claimant(32) ||
/// evidence_len(u32 BE) || evidence || status(u8) ||
/// reject_reason(u8, 0 = none) || points_awarded(u64 BE) ||
/// verified_by_flag(u8) || verified_by(32, if flag) ||
/// dispute_count(u32 BE) || created_epoch(u64 BE) ||
/// verified_epoch(u64 BE, 0 = never verified)`.
/// Like task records, claims are never decoded from bytes in
/// Phase 4 (state is rebuilt by replaying blocks).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRecord {
    /// Claim id (see [`ClaimRecord::derive_id`]).
    pub id: Hash,
    /// The task this claim is for.
    pub task_id: Hash,
    /// Address that submitted the claim.
    pub claimant: Address,
    /// The submitted evidence bytes (bounded, ≤ 1024).
    pub evidence: Vec<u8>,
    /// Submitted, verified, or rejected.
    pub status: ClaimStatus,
    /// Why rejected, if rejected.
    pub reject_reason: Option<ClaimRejectReason>,
    /// Points awarded: 1 while verified, 0 otherwise. Revoked
    /// (back to 0) if a dispute is upheld.
    pub points_awarded: u64,
    /// Address that submitted the verifying transaction (never the
    /// claimant — self-verification is rejected).
    pub verified_by: Option<Address>,
    /// Number of disputes filed against this claim.
    pub dispute_count: u32,
    /// Epoch in which the claim was submitted.
    pub created_epoch: u64,
    /// Epoch in which the claim was verified (Phase 5). `None`
    /// while the claim has never been verified. This is the
    /// bucket key for per-epoch point accounting (ADR-030) and
    /// the anchor for the dispute window (ADR-028): a claim is
    /// disputable only within `DISPUTE_WINDOW_EPOCHS` of this
    /// epoch.
    pub verified_epoch: Option<u64>,
}

impl ClaimRecord {
    /// Derive a claim id: `SHA-256(b"sicash-claim-v1" ||
    /// task_id(32) || claimant(32) || evidence_hash(32))`.
    /// The same (task, claimant, evidence) always derives the same
    /// id, so resubmitting it is a deterministic duplicate
    /// (replay protection) — even with a fresh transaction nonce.
    pub fn derive_id(task_id: &Hash, claimant: &Address, evidence: &[u8]) -> Hash {
        let evidence_hash = Hash::of(evidence);
        Hash(sha256_multi(&[
            CLAIM_DOMAIN,
            &task_id.0,
            &claimant.0,
            &evidence_hash.0,
        ]))
    }

    /// Canonical encoding (see the struct docs).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_fixed(&mut out, &self.id.0);
        put_fixed(&mut out, &self.task_id.0);
        put_fixed(&mut out, &self.claimant.0);
        put_bytes(&mut out, &self.evidence);
        put_u8(&mut out, self.status as u8);
        put_u8(&mut out, self.reject_reason.map(|r| r.tag()).unwrap_or(0));
        put_u64(&mut out, self.points_awarded);
        match &self.verified_by {
            Some(addr) => {
                put_u8(&mut out, 1);
                put_fixed(&mut out, &addr.0);
            }
            None => put_u8(&mut out, 0),
        }
        put_u32(&mut out, self.dispute_count);
        put_u64(&mut out, self.created_epoch);
        put_u64(&mut out, self.verified_epoch.unwrap_or(0));
        out
    }
}

/// Verification failures. Each is deterministic: the same task
/// and evidence always produce the same outcome on every node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// Evidence is empty.
    EmptyEvidence,
    /// Evidence exceeds the kind's maximum length.
    EvidenceTooLong { len: usize, max: usize },
    /// Evidence has the wrong exact length (storage-retrieve).
    WrongEvidenceLength { expected: usize, got: usize },
    /// The evidence hash does not match the committed hash.
    HashMismatch,
    /// The preimage hash is not below the puzzle target.
    TargetNotMet,
    /// The task kind is never awardable (relay).
    UnsupportedKind,
    /// The module's deterministic compute budget ran out
    /// during verification (Phase 7 sandbox, ADR-038).
    BudgetExceeded,
    /// The module failed abnormally (e.g. it panicked). The
    /// sandbox caught it; the node and the state are
    /// untouched (Phase 7, ADR-038).
    ModuleFailed,
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::EmptyEvidence => write!(f, "evidence is empty"),
            VerifyError::EvidenceTooLong { len, max } => {
                write!(f, "evidence length {len} exceeds maximum {max}")
            }
            VerifyError::WrongEvidenceLength { expected, got } => {
                write!(f, "evidence length {got}, expected {expected}")
            }
            VerifyError::HashMismatch => {
                write!(f, "evidence hash does not match the committed hash")
            }
            VerifyError::TargetNotMet => {
                write!(f, "preimage hash is not below the puzzle target")
            }
            VerifyError::UnsupportedKind => {
                write!(f, "task kind is never awardable")
            }
            VerifyError::BudgetExceeded => {
                write!(f, "module compute budget exceeded during verification")
            }
            VerifyError::ModuleFailed => {
                write!(f, "module failed during verification")
            }
        }
    }
}

impl std::error::Error for VerifyError {}

/// The verification adapter dispatch (Phase 7, ADR-037/
/// ADR-039): verification runs through the module framework.
/// The builtin registry holds one adapter per task kind; the
/// call runs under the sandbox (evidence cap, deterministic
/// compute budget, panic capture — see
/// `sicash_core::modules::ModuleRegistry::verify`). Every node
/// runs the same adapters under the same budget, so the
/// outcome is identical on every node, exactly as the old
/// per-kind `match` was — the per-kind rules below are now the
/// builtin adapters' `verify` methods, unchanged in content:
///
/// - HashPuzzle: `SHA-256(b"sicash-task-v1" || task_id ||
///   preimage)` must be lexicographically below `target`.
/// - KnownAnswer / Benchmark / DataTransform / AiInference:
///   `SHA-256(evidence)` must equal the committed expected hash.
/// - StorageRetrieve: evidence length must equal `size` and
///   `SHA-256(evidence)` must equal `data_hash`.
/// - Relay: always `UnsupportedKind` — never awardable (ADR-020).
pub fn verify_claim(task: &TaskRecord, evidence: &[u8]) -> Result<(), VerifyError> {
    crate::modules::builtin_registry().verify(task, evidence)
}

/// SWU for one verified claim (UWM, ADR-021).
///
/// The plan's provisional formula is
/// `SWU = NormalizedResource × QualityFactor × VerificationFactor`.
/// For Phase 4 controlled tasks the factors are all 1 by
/// construction: the task is one problem (resource normalized to
/// the problem), a verified claim is full quality, and
/// verification is deterministic. So SWU = 1 per verified claim —
/// which is exactly the Boss's point rule (1 problem = 1 point).
/// Resource-differentiated SWU (paying more for harder problems)
/// is Phase 5 research; it must converge to a points rule before
/// any issuance, per ADR-003.
pub fn swu_for_verified_claim(kind: TaskKind) -> u64 {
    // Deliberately kind-independent: the point rule prices output
    // (a solved problem), not the resources spent on it.
    let _ = kind;
    POINTS_PER_VERIFIED_CLAIM
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;

    fn addr(b: u8) -> Address {
        Address([b; 32])
    }

    fn puzzle_spec(target: [u8; 32]) -> TaskSpec {
        TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash(target),
            },
        }
    }

    fn known_answer_spec(output: &[u8]) -> TaskSpec {
        TaskSpec {
            params: TaskParams::KnownAnswer {
                function: known_answer_fn::FIBONACCI,
                input: vec![10],
                expected_output_hash: Hash::of(output),
            },
        }
    }

    fn task(id_byte: u8, spec: TaskSpec) -> TaskRecord {
        TaskRecord {
            id: Hash([id_byte; 32]),
            spec,
            creator: addr(0x01),
            status: TaskStatus::Open,
            created_epoch: 0,
        }
    }

    #[test]
    fn task_kind_tags_roundtrip() {
        for (tag, kind) in [
            (0u8, TaskKind::HashPuzzle),
            (1, TaskKind::KnownAnswer),
            (2, TaskKind::Benchmark),
            (3, TaskKind::DataTransform),
            (4, TaskKind::StorageRetrieve),
            (5, TaskKind::Relay),
            (6, TaskKind::AiInference),
        ] {
            assert_eq!(TaskKind::from_tag(tag).unwrap(), kind);
            assert_eq!(kind.tag(), tag);
        }
        assert!(TaskKind::from_tag(7).is_err());
        assert!(TaskKind::from_tag(255).is_err());
    }

    #[test]
    fn spec_encode_decode_roundtrip_all_kinds() {
        let specs = vec![
            puzzle_spec([0xFF; 32]),
            known_answer_spec(b"answer"),
            TaskSpec {
                params: TaskParams::Benchmark {
                    benchmark_id: 7,
                    workload_hash: Hash([0x11; 32]),
                    expected_score_hash: Hash([0x22; 32]),
                },
            },
            TaskSpec {
                params: TaskParams::DataTransform {
                    input_hash: Hash([0x33; 32]),
                    expected_output_hash: Hash([0x44; 32]),
                },
            },
            TaskSpec {
                params: TaskParams::StorageRetrieve {
                    data_hash: Hash([0x55; 32]),
                    size: 13,
                },
            },
            TaskSpec {
                params: TaskParams::Relay,
            },
            TaskSpec {
                params: TaskParams::AiInference {
                    model_hash: Hash([0x66; 32]),
                    prompt_hash: Hash([0x77; 32]),
                    expected_output_hash: Hash([0x88; 32]),
                    seed: 42,
                },
            },
        ];
        for spec in specs {
            let bytes = spec.encode();
            let decoded = TaskSpec::decode(&bytes).unwrap();
            assert_eq!(decoded, spec);
            // Trailing bytes rejected.
            let mut bad = bytes.clone();
            bad.push(0);
            assert!(TaskSpec::decode(&bad).is_err());
        }
    }

    #[test]
    fn spec_validate_rejects_unsolvable_puzzle_and_oversize_storage() {
        assert!(puzzle_spec([0; 32]).validate().is_err());
        assert!(puzzle_spec([0xFF; 32]).validate().is_ok());
        let big_storage = TaskSpec {
            params: TaskParams::StorageRetrieve {
                data_hash: Hash([0x55; 32]),
                size: (MAX_EVIDENCE_LEN + 1) as u64,
            },
        };
        assert!(big_storage.validate().is_err());
        let zero_storage = TaskSpec {
            params: TaskParams::StorageRetrieve {
                data_hash: Hash([0x55; 32]),
                size: 0,
            },
        };
        assert!(zero_storage.validate().is_err());
    }

    #[test]
    fn task_id_derivation_is_deterministic_and_content_bound() {
        let spec = puzzle_spec([0xFF; 32]);
        let a = TaskRecord::derive_id(&addr(0x01), 0, &spec);
        let b = TaskRecord::derive_id(&addr(0x01), 0, &spec);
        assert_eq!(a, b);
        // Different nonce -> different id (same creator, same spec).
        assert_ne!(a, TaskRecord::derive_id(&addr(0x01), 1, &spec));
        // Different creator -> different id.
        assert_ne!(a, TaskRecord::derive_id(&addr(0x02), 0, &spec));
        // Different spec -> different id.
        assert_ne!(
            a,
            TaskRecord::derive_id(&addr(0x01), 0, &puzzle_spec([0xFE; 32]))
        );
    }

    #[test]
    fn claim_id_derivation_is_deterministic_and_replay_bound() {
        let task_id = Hash([0xAA; 32]);
        let a = ClaimRecord::derive_id(&task_id, &addr(0x01), b"evidence");
        assert_eq!(
            a,
            ClaimRecord::derive_id(&task_id, &addr(0x01), b"evidence")
        );
        // Same evidence, different claimant -> different id (each
        // solver's claim is their own).
        assert_ne!(
            a,
            ClaimRecord::derive_id(&task_id, &addr(0x02), b"evidence")
        );
        // Same claimant, different evidence -> different id.
        assert_ne!(a, ClaimRecord::derive_id(&task_id, &addr(0x01), b"other"));
        // Same claimant, different task -> different id.
        assert_ne!(
            a,
            ClaimRecord::derive_id(&Hash([0xAB; 32]), &addr(0x01), b"evidence")
        );
    }

    #[test]
    fn hash_puzzle_adapter_accepts_valid_preimage() {
        // Find a preimage for a lax target by brute force over a
        // few bytes (target 0x00FF... is easy: ~1/256 per try).
        let target = {
            let mut t = [0xFFu8; 32];
            t[0] = 0x00;
            t
        };
        let t = task(0xAA, puzzle_spec(target));
        let mut preimage = None;
        for i in 0u32..100_000 {
            let candidate = i.to_be_bytes().to_vec();
            if verify_claim(&t, &candidate).is_ok() {
                preimage = Some(candidate);
                break;
            }
        }
        let preimage = preimage.expect("a preimage must exist for a lax target");
        assert!(verify_claim(&t, &preimage).is_ok());
        // Deterministic: same input, same outcome, every time.
        assert!(verify_claim(&t, &preimage).is_ok());
        // A wrong preimage fails.
        assert_eq!(
            verify_claim(&t, b"\xde\xad\xbe\xef"),
            Err(VerifyError::TargetNotMet)
        );
        // Empty and oversize evidence fail.
        assert_eq!(verify_claim(&t, b""), Err(VerifyError::EmptyEvidence));
        assert_eq!(
            verify_claim(&t, &vec![0u8; MAX_PUZZLE_PREIMAGE_LEN + 1]),
            Err(VerifyError::EvidenceTooLong {
                len: MAX_PUZZLE_PREIMAGE_LEN + 1,
                max: MAX_PUZZLE_PREIMAGE_LEN
            })
        );
    }

    #[test]
    fn known_answer_adapter_checks_output_hash_only() {
        let output = b"fib(10)=55";
        let t = task(0xBB, known_answer_spec(output));
        assert!(verify_claim(&t, output).is_ok());
        assert_eq!(
            verify_claim(&t, b"fib(10)=54"),
            Err(VerifyError::HashMismatch)
        );
        assert_eq!(verify_claim(&t, b""), Err(VerifyError::EmptyEvidence));
        // The adapter never recomputes: any bytes whose hash
        // matches pass — that is the design (the solver must
        // produce bytes hashing to the committed value, which
        // requires computing the answer or breaking SHA-256).
        let _ = sha256(output);
    }

    #[test]
    fn benchmark_adapter_checks_score_hash() {
        let t = task(
            0xCC,
            TaskSpec {
                params: TaskParams::Benchmark {
                    benchmark_id: 3,
                    workload_hash: Hash([0x11; 32]),
                    expected_score_hash: Hash::of(b"score:1234"),
                },
            },
        );
        assert!(verify_claim(&t, b"score:1234").is_ok());
        assert_eq!(
            verify_claim(&t, b"score:9999"),
            Err(VerifyError::HashMismatch)
        );
        assert_eq!(
            verify_claim(&t, &vec![0u8; MAX_SCORE_LEN + 1]),
            Err(VerifyError::EvidenceTooLong {
                len: MAX_SCORE_LEN + 1,
                max: MAX_SCORE_LEN
            })
        );
    }

    #[test]
    fn data_transform_adapter_checks_output_hash() {
        let output = b"transformed-bytes";
        let t = task(
            0xDD,
            TaskSpec {
                params: TaskParams::DataTransform {
                    input_hash: Hash([0x33; 32]),
                    expected_output_hash: Hash::of(output),
                },
            },
        );
        assert!(verify_claim(&t, output).is_ok());
        assert_eq!(
            verify_claim(&t, b"other-bytes"),
            Err(VerifyError::HashMismatch)
        );
    }

    #[test]
    fn storage_retrieve_adapter_checks_data_and_length() {
        let data = b"stored-data-123";
        let t = task(
            0xEE,
            TaskSpec {
                params: TaskParams::StorageRetrieve {
                    data_hash: Hash::of(data),
                    size: data.len() as u64,
                },
            },
        );
        assert!(verify_claim(&t, data).is_ok());
        // Right hash but wrong length is rejected before hashing.
        assert_eq!(
            verify_claim(&t, b"stored-data-12"),
            Err(VerifyError::WrongEvidenceLength {
                expected: data.len(),
                got: data.len() - 1
            })
        );
        // Right length, wrong bytes.
        let mut wrong = data.to_vec();
        wrong[0] = b'X';
        assert_eq!(verify_claim(&t, &wrong), Err(VerifyError::HashMismatch));
    }

    #[test]
    fn relay_adapter_is_never_awardable() {
        let t = task(
            0xFF,
            TaskSpec {
                params: TaskParams::Relay,
            },
        );
        assert_eq!(
            verify_claim(&t, b"anything at all"),
            Err(VerifyError::UnsupportedKind)
        );
        assert_eq!(verify_claim(&t, b""), Err(VerifyError::UnsupportedKind));
    }

    #[test]
    fn ai_inference_adapter_checks_output_hash() {
        let output = b"the model said: 42";
        let t = task(
            0x12,
            TaskSpec {
                params: TaskParams::AiInference {
                    model_hash: Hash([0x66; 32]),
                    prompt_hash: Hash([0x77; 32]),
                    expected_output_hash: Hash::of(output),
                    seed: 7,
                },
            },
        );
        assert!(verify_claim(&t, output).is_ok());
        assert_eq!(
            verify_claim(&t, b"the model said: 43"),
            Err(VerifyError::HashMismatch)
        );
    }

    #[test]
    fn swu_is_one_point_for_every_kind() {
        for kind in [
            TaskKind::HashPuzzle,
            TaskKind::KnownAnswer,
            TaskKind::Benchmark,
            TaskKind::DataTransform,
            TaskKind::StorageRetrieve,
            TaskKind::Relay,
            TaskKind::AiInference,
        ] {
            assert_eq!(swu_for_verified_claim(kind), 1);
        }
        assert_eq!(POINTS_PER_VERIFIED_CLAIM, 1);
    }

    #[test]
    fn record_encodings_are_deterministic() {
        let spec = known_answer_spec(b"out");
        let rec = TaskRecord {
            id: TaskRecord::derive_id(&addr(0x01), 0, &spec),
            spec,
            creator: addr(0x01),
            status: TaskStatus::Open,
            created_epoch: 3,
        };
        assert_eq!(rec.encode(), rec.clone().encode());
        let claim = ClaimRecord {
            id: Hash([0x99; 32]),
            task_id: rec.id,
            claimant: addr(0x02),
            evidence: b"out".to_vec(),
            status: ClaimStatus::Verified,
            reject_reason: None,
            points_awarded: 1,
            verified_by: Some(addr(0x03)),
            dispute_count: 2,
            created_epoch: 3,
            verified_epoch: Some(3),
        };
        assert_eq!(claim.encode(), claim.clone().encode());
        // A different status changes the encoding.
        let mut other = claim.clone();
        other.status = ClaimStatus::Rejected;
        other.reject_reason = Some(ClaimRejectReason::VerifyFailed);
        assert_ne!(claim.encode(), other.encode());
        // A different verification epoch changes the encoding.
        let mut other_epoch = claim.clone();
        other_epoch.verified_epoch = Some(4);
        assert_ne!(claim.encode(), other_epoch.encode());
    }
}
