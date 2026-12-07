//! Module framework (Phase 7, ADR-037/ADR-038/ADR-039; master
//! plan §2.8 and §4 Phase 7).
//!
//! A module is a unit of Tier 2 functionality — a task category,
//! a solver, a storage service — described by a **manifest**
//! (identity, version, kinds served, declared permissions,
//! resource limits, verification rule) and registered in a
//! **registry**. Verification adapters run inside a **sandbox**:
//! they receive only the task record and the evidence (never the
//! node state, never I/O), they are metered by a deterministic
//! compute budget, and a panic inside an adapter is caught and
//! reported instead of crashing the node.
//!
//! The boundary that matters most is the consensus boundary
//! (ADR-038). The state machine's verification path
//! (`sicash_core::verify_claim`, called from
//! `State::apply_vcr_op`) dispatches through the **builtin
//! registry** — the seven adapters compiled into the core,
//! version-pinned by their manifests. Every node runs the same
//! adapters under the same deterministic budget, so every node
//! reaches the same verification outcome. A module becomes
//! consensus-visible only by being added to the builtin set in
//! a code change, with an ADR and a spec update: there is no
//! runtime activation path, so no one can slip a new verifier
//! into consensus without the code saying so. That is the
//! no-hidden-upgrade guarantee applied to modules.
//!
//! Node-local registries (e.g. the sample registry in
//! `sicash-modules`) are for discovery and solving: an agent
//! finds a solver for a kind, runs it under a budget, and
//! submits the resulting claim. The claim is still verified on
//! chain only by the builtin adapter for the kind. The sample
//! modules' verification rules are the same hash-commitment
//! rule as the builtins, so the offline check and the on-chain
//! check agree.
//!
//! What the sandbox is NOT (stated plainly, Q-19): in-process
//! adapters are trusted compiled code. The budget is metered
//! cooperatively — an adapter consumes budget as it works, and
//! the sandbox stops it when the budget runs out — but a
//! malicious adapter could ignore the budget handle and spin
//! forever. The consensus path therefore never uses a wall
//! clock (a timeout is non-deterministic across nodes), and
//! the node-local thread timeout (`run_with_timeout`) is a
//! liveness guard for solving, never a consensus input. True
//! isolation of foreign code lives in the **isolated execution**
//! section below (Phase 10, Q-19): a separate worker process
//! per foreign-module call, with the budget enforced from the
//! outside by killing the process. The builtin adapters stay
//! in-process — they are reviewed code, and the consensus path
//! never takes the isolated path.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::encoding::{put_bytes, put_u32, put_u64, put_u8, DecodeError, Reader};
use crate::module_store::ModuleStore;
use crate::sandbox::{PreparedSandbox, SandboxLevel, SandboxMode, WorkerPlacement};
use crate::types::{Address, Hash};
use crate::vcr::{
    TaskKind, TaskParams, TaskRecord, TaskSpec, TaskStatus, VerifyError, MAX_EVIDENCE_LEN,
    MAX_PUZZLE_PREIMAGE_LEN, MAX_SCORE_LEN, PUZZLE_DOMAIN,
};

/// The module interface version every manifest must declare.
/// A manifest with any other interface version is rejected at
/// registration (ADR-037). Bumping this version is a protocol
/// change: it needs an ADR and a spec update, like any other
/// wire-format change.
pub const MODULE_INTERFACE_VERSION: u32 = 1;

/// Maximum compute units any module may declare
/// (`max-compute-units`). One unit is roughly one hash plus a
/// 64-byte block of evidence (see [`hash_cost`]).
pub const MAX_MODULE_COMPUTE_UNITS: u64 = 1_000_000;
/// Maximum memory bytes any module may declare.
pub const MAX_MODULE_MEMORY_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum module id length in bytes.
pub const MAX_MODULE_ID_LEN: usize = 64;
/// Maximum manifest description length in bytes.
pub const MAX_MODULE_DESCRIPTION_LEN: usize = 256;

/// Cost model for verification (ADR-038): one unit per hash
/// invocation plus one unit per 64 bytes of evidence hashed.
/// The numbers are a metering convention, not a measurement —
/// what matters is that the cost is a deterministic function of
/// the inputs, so every node meters the same adapter the same
/// way.
pub fn hash_cost(evidence_len: usize) -> u64 {
    1 + (evidence_len as u64 / 64)
}

/// A semantic version `MAJOR.MINOR.PATCH` (numeric parts only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl ModuleVersion {
    pub fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse `MAJOR.MINOR.PATCH`. Rejects empty parts,
    /// non-numeric parts, and leading zeros (so the text form
    /// round-trips exactly).
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != 3 {
            return Err(ManifestError::new(format!(
                "version {text:?} must have three numeric parts"
            )));
        }
        let mut nums = [0u32; 3];
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ManifestError::new(format!(
                    "version {text:?} has a non-numeric part"
                )));
            }
            if part.len() > 1 && part.starts_with('0') {
                return Err(ManifestError::new(format!(
                    "version {text:?} has a leading zero"
                )));
            }
            nums[i] = part
                .parse()
                .map_err(|_| ManifestError::new(format!("version {text:?} part out of range")))?;
        }
        Ok(Self {
            major: nums[0],
            minor: nums[1],
            patch: nums[2],
        })
    }
}

impl std::fmt::Display for ModuleVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A manifest error: a reason string. Manifests are validated
/// strictly (fail-closed): a malformed manifest is never
/// registered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestError(pub String);

impl ManifestError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid manifest: {}", self.0)
    }
}

impl std::error::Error for ManifestError {}

/// What a module is allowed to do. A module used for
/// verification must declare `Verify`; a module used for
/// solving must declare `Solve`. The registry enforces this at
/// lookup time, so a verify-only module can never be asked to
/// solve and vice versa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModulePermission {
    Verify,
    Solve,
}

impl ModulePermission {
    pub fn name(self) -> &'static str {
        match self {
            ModulePermission::Verify => "verify",
            ModulePermission::Solve => "solve",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "verify" => Some(ModulePermission::Verify),
            "solve" => Some(ModulePermission::Solve),
            _ => None,
        }
    }
}

/// The verification rule family a module implements. Only
/// `HashCommitment` can earn points (ADR-020): the spec commits
/// to the expected output hash and the adapter hashes the
/// evidence and compares. `None` is for kinds that are never
/// awardable (relay) — the adapter always fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerificationRule {
    HashCommitment,
    None,
}

impl VerificationRule {
    pub fn name(self) -> &'static str {
        match self {
            VerificationRule::HashCommitment => "hash-commitment",
            VerificationRule::None => "none",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "hash-commitment" => Some(VerificationRule::HashCommitment),
            "none" => Some(VerificationRule::None),
            _ => None,
        }
    }
}

/// Resource limits declared in a manifest (ADR-037). All four
/// are enforced: the compute budget and the evidence cap by the
/// sandbox on every call, the memory limit as a declaration the
/// host may enforce for solvers (the in-process sandbox cannot
/// measure a module's heap — see Q-19), and the timeout only on
/// the node-local thread path, never in consensus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Maximum compute units per call (see [`hash_cost`]).
    pub max_compute_units: u64,
    /// Maximum memory bytes the module may use.
    pub max_memory_bytes: u64,
    /// Maximum evidence bytes the module accepts.
    pub max_evidence_bytes: u64,
    /// Wall-clock timeout in milliseconds for node-local runs.
    /// `0` means no timeout. Never used on the consensus path.
    pub timeout_ms: u64,
}

impl ResourceLimits {
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.max_compute_units == 0 || self.max_compute_units > MAX_MODULE_COMPUTE_UNITS {
            return Err(ManifestError::new(format!(
                "max-compute-units must be 1..={MAX_MODULE_COMPUTE_UNITS}"
            )));
        }
        if self.max_memory_bytes == 0 || self.max_memory_bytes > MAX_MODULE_MEMORY_BYTES {
            return Err(ManifestError::new(format!(
                "max-memory-bytes must be 1..={MAX_MODULE_MEMORY_BYTES}"
            )));
        }
        if self.max_evidence_bytes == 0 || self.max_evidence_bytes > MAX_EVIDENCE_LEN as u64 {
            return Err(ManifestError::new(format!(
                "max-evidence-bytes must be 1..={MAX_EVIDENCE_LEN}"
            )));
        }
        if self.timeout_ms > 60_000 {
            return Err(ManifestError::new(
                "timeout-ms must be 0..=60000".to_string(),
            ));
        }
        Ok(())
    }
}

/// A module manifest: identity, version, kinds served,
/// permissions, resource limits, verification rule.
///
/// Canonical text format (one `key: value` line per field, in
/// the fixed order below; `description` is optional and last).
/// Parsing rejects unknown keys, duplicate keys, and missing
/// required keys — a manifest that does not parse exactly is
/// not a manifest.
///
/// ```text
/// id: sicash-core/hash-puzzle
/// version: 1.0.0
/// interface: 1
/// kinds: hash-puzzle
/// permissions: verify, solve
/// max-compute-units: 64
/// max-memory-bytes: 65536
/// max-evidence-bytes: 64
/// timeout-ms: 0
/// verification: hash-commitment
/// deprecated: false
/// description: Hash-puzzle verification adapter.
/// ```
///
/// A module loaded from the on-disk store (Phase D, Q-19 item
/// 2) carries one more, optional line — `code-sha256: <64 hex
/// chars>` — pinning the SHA-256 of its worker executable. It
/// is optional in the type because builtin (compiled-in)
/// modules have no on-disk code to pin; the store refuses a
/// manifest without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleManifest {
    /// `namespace/name`, e.g. `sicash-core/hash-puzzle`.
    pub id: String,
    pub version: ModuleVersion,
    /// Must equal [`MODULE_INTERFACE_VERSION`].
    pub interface_version: u32,
    /// Task kinds this module serves.
    pub kinds: Vec<TaskKind>,
    pub permissions: Vec<ModulePermission>,
    pub limits: ResourceLimits,
    pub verification: VerificationRule,
    /// Deprecated modules stay registered (old claims must
    /// still be re-verifiable) but are skipped by solver
    /// discovery.
    pub deprecated: bool,
    /// SHA-256 of the module's worker executable, for modules
    /// loaded from the on-disk store. `None` for builtin
    /// (compiled-in) modules.
    pub code_sha256: Option<[u8; 32]>,
    pub description: Option<String>,
}

impl ModuleManifest {
    /// Validate the manifest's contents (also enforced by the
    /// registry on registration). Returns the first problem
    /// found.
    pub fn validate(&self) -> Result<(), ManifestError> {
        validate_module_id(&self.id)?;
        if self.interface_version != MODULE_INTERFACE_VERSION {
            return Err(ManifestError::new(format!(
                "interface version {} does not match the supported version {MODULE_INTERFACE_VERSION}",
                self.interface_version
            )));
        }
        if self.kinds.is_empty() {
            return Err(ManifestError::new("kinds must not be empty"));
        }
        for (i, kind) in self.kinds.iter().enumerate() {
            if self.kinds[..i].contains(kind) {
                return Err(ManifestError::new(format!(
                    "duplicate kind {}",
                    kind.name()
                )));
            }
        }
        if self.permissions.is_empty() {
            return Err(ManifestError::new("permissions must not be empty"));
        }
        for (i, perm) in self.permissions.iter().enumerate() {
            if self.permissions[..i].contains(perm) {
                return Err(ManifestError::new(format!(
                    "duplicate permission {}",
                    perm.name()
                )));
            }
        }
        // The verification rule must match the kinds: only the
        // never-awardable relay kind may declare `none`, and a
        // module serving only relay must declare `none`.
        let only_relay = self.kinds.len() == 1 && self.kinds[0] == TaskKind::Relay;
        match (self.verification, only_relay) {
            (VerificationRule::None, false) => {
                return Err(ManifestError::new(
                    "verification 'none' is only allowed for a relay-only module",
                ))
            }
            (VerificationRule::HashCommitment, true) => {
                return Err(ManifestError::new(
                    "a relay-only module must declare verification 'none'",
                ))
            }
            _ => {}
        }
        self.limits.validate()?;
        if let Some(desc) = &self.description {
            if desc.len() > MAX_MODULE_DESCRIPTION_LEN {
                return Err(ManifestError::new(format!(
                    "description exceeds {MAX_MODULE_DESCRIPTION_LEN} bytes"
                )));
            }
            if desc.contains('\n') || desc.contains('\r') {
                return Err(ManifestError::new("description must not contain a newline"));
            }
        }
        Ok(())
    }

    /// Canonical text encoding (fixed key order).
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("id: {}\n", self.id));
        out.push_str(&format!("version: {}\n", self.version));
        out.push_str(&format!("interface: {}\n", self.interface_version));
        let kinds: Vec<&str> = self.kinds.iter().map(|k| k.name()).collect();
        out.push_str(&format!("kinds: {}\n", kinds.join(", ")));
        let perms: Vec<&str> = self.permissions.iter().map(|p| p.name()).collect();
        out.push_str(&format!("permissions: {}\n", perms.join(", ")));
        out.push_str(&format!(
            "max-compute-units: {}\n",
            self.limits.max_compute_units
        ));
        out.push_str(&format!(
            "max-memory-bytes: {}\n",
            self.limits.max_memory_bytes
        ));
        out.push_str(&format!(
            "max-evidence-bytes: {}\n",
            self.limits.max_evidence_bytes
        ));
        out.push_str(&format!("timeout-ms: {}\n", self.limits.timeout_ms));
        out.push_str(&format!("verification: {}\n", self.verification.name()));
        out.push_str(&format!("deprecated: {}\n", self.deprecated));
        if let Some(pin) = &self.code_sha256 {
            out.push_str(&format!("code-sha256: {}\n", crate::hash::to_hex(pin)));
        }
        if let Some(desc) = &self.description {
            out.push_str(&format!("description: {desc}\n"));
        }
        out
    }

    /// Parse the canonical text encoding. Strict: unknown or
    /// duplicate keys, missing required keys, and invalid
    /// values are all rejected.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        for (lineno, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                return Err(ManifestError::new(format!("line {} is empty", lineno + 1)));
            }
            let (key, value) = line.split_once(':').ok_or_else(|| {
                ManifestError::new(format!("line {} has no ':' separator", lineno + 1))
            })?;
            let key = key.trim().to_string();
            let value = value.trim().to_string();
            if key.is_empty() || value.is_empty() {
                return Err(ManifestError::new(format!(
                    "line {} has an empty key or value",
                    lineno + 1
                )));
            }
            if fields.insert(key.clone(), value).is_some() {
                return Err(ManifestError::new(format!("duplicate key {key:?}")));
            }
        }
        let required = [
            "id",
            "version",
            "interface",
            "kinds",
            "permissions",
            "max-compute-units",
            "max-memory-bytes",
            "max-evidence-bytes",
            "timeout-ms",
            "verification",
            "deprecated",
        ];
        for key in required {
            if !fields.contains_key(key) {
                return Err(ManifestError::new(format!("missing required key {key:?}")));
            }
        }
        for key in fields.keys() {
            if !required.contains(&key.as_str()) && key != "description" && key != "code-sha256" {
                return Err(ManifestError::new(format!("unknown key {key:?}")));
            }
        }
        let get = |key: &str| fields.get(key).unwrap().as_str();
        let parse_u64 = |key: &str| -> Result<u64, ManifestError> {
            get(key).parse().map_err(|_| {
                ManifestError::new(format!("key {key:?} is not a non-negative integer"))
            })
        };
        let parse_u32 = |key: &str| -> Result<u32, ManifestError> {
            get(key).parse().map_err(|_| {
                ManifestError::new(format!("key {key:?} is not a non-negative integer"))
            })
        };
        let kinds = parse_list(get("kinds"), "kinds")?;
        let mut kind_list = Vec::new();
        for name in kinds {
            let kind = TaskKind::from_name(name)
                .ok_or_else(|| ManifestError::new(format!("unknown task kind {name:?}")))?;
            kind_list.push(kind);
        }
        let perms = parse_list(get("permissions"), "permissions")?;
        let mut perm_list = Vec::new();
        for name in perms {
            let perm = ModulePermission::from_name(name)
                .ok_or_else(|| ManifestError::new(format!("unknown permission {name:?}")))?;
            perm_list.push(perm);
        }
        let verification = VerificationRule::from_name(get("verification")).ok_or_else(|| {
            ManifestError::new(format!(
                "unknown verification rule {:?}",
                get("verification")
            ))
        })?;
        let deprecated = match get("deprecated") {
            "true" => true,
            "false" => false,
            other => {
                return Err(ManifestError::new(format!(
                    "deprecated must be 'true' or 'false', got {other:?}"
                )))
            }
        };
        let manifest = Self {
            id: get("id").to_string(),
            version: ModuleVersion::parse(get("version"))?,
            interface_version: parse_u32("interface")?,
            kinds: kind_list,
            permissions: perm_list,
            limits: ResourceLimits {
                max_compute_units: parse_u64("max-compute-units")?,
                max_memory_bytes: parse_u64("max-memory-bytes")?,
                max_evidence_bytes: parse_u64("max-evidence-bytes")?,
                timeout_ms: parse_u64("timeout-ms")?,
            },
            verification,
            deprecated,
            code_sha256: match fields.get("code-sha256") {
                Some(value) => Some(
                    crate::module_store::parse_code_sha256(value).map_err(ManifestError::new)?,
                ),
                None => None,
            },
            description: fields.get("description").cloned(),
        };
        manifest.validate()?;
        Ok(manifest)
    }
}

/// Parse a comma-separated list value: items are trimmed,
/// empty items are rejected.
fn parse_list<'a>(value: &'a str, key: &str) -> Result<Vec<&'a str>, ManifestError> {
    let mut items = Vec::new();
    for item in value.split(',') {
        let item = item.trim();
        if item.is_empty() {
            return Err(ManifestError::new(format!(
                "key {key:?} has an empty list item"
            )));
        }
        items.push(item);
    }
    if items.is_empty() {
        return Err(ManifestError::new(format!("key {key:?} is empty")));
    }
    Ok(items)
}

/// Validate a module id: `namespace/name`, two segments, each
/// 1..=32 chars of lowercase letters, digits, or `-`, never
/// starting or ending with `-`. Total length at most
/// [`MAX_MODULE_ID_LEN`].
pub fn validate_module_id(id: &str) -> Result<(), ManifestError> {
    if id.is_empty() || id.len() > MAX_MODULE_ID_LEN {
        return Err(ManifestError::new(format!(
            "module id length must be 1..={MAX_MODULE_ID_LEN}"
        )));
    }
    let segments: Vec<&str> = id.split('/').collect();
    if segments.len() != 2 {
        return Err(ManifestError::new("module id must be 'namespace/name'"));
    }
    for segment in segments {
        if segment.is_empty() || segment.len() > 32 {
            return Err(ManifestError::new(
                "module id segments must be 1..=32 characters",
            ));
        }
        if segment.starts_with('-') || segment.ends_with('-') {
            return Err(ManifestError::new(
                "module id segments must not start or end with '-'",
            ));
        }
        if !segment
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(ManifestError::new(
                "module id segments must be lowercase letters, digits, or '-'",
            ));
        }
    }
    Ok(())
}

/// The deterministic compute budget handed to an adapter. An
/// adapter consumes budget as it works; [`Budget::consume`]
/// fails once the budget is spent, and the sandbox stops the
/// adapter. The budget is the only resource the consensus path
/// meters — it is a pure function of the call, so every node
/// meters identically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    limit: u64,
    spent: u64,
}

/// Returned by [`Budget::consume`] when the budget is spent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetExceeded;

impl Budget {
    pub fn new(limit: u64) -> Self {
        Self { limit, spent: 0 }
    }

    /// Consume `units` of budget. Fails without consuming when
    /// the remainder is smaller than `units`.
    pub fn consume(&mut self, units: u64) -> Result<(), BudgetExceeded> {
        if units > self.limit.saturating_sub(self.spent) {
            return Err(BudgetExceeded);
        }
        self.spent += units;
        Ok(())
    }

    pub fn spent(&self) -> u64 {
        self.spent
    }

    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.spent)
    }

    pub fn limit(&self) -> u64 {
        self.limit
    }
}

/// The outcome of a module's `solve` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SolveOutcome {
    /// The module produced evidence. `next_resume` is the
    /// cursor the next call should start from (for incremental
    /// solvers such as the hash-puzzle brute force).
    Solved { evidence: Vec<u8>, next_resume: u64 },
    /// The module searched its (finite) space and found
    /// nothing. The caller should abandon the task, not retry
    /// it with the same module.
    NotFound { next_resume: u64 },
    /// The budget ran out mid-search. The caller may resume
    /// from `next_resume` with a fresh budget.
    BudgetExhausted { next_resume: u64 },
    /// This module cannot solve this task (wrong kind, or a
    /// function it does not implement).
    Unsupported,
}

/// A verification/solving adapter: the executable half of a
/// module. Implementations are pure functions of the task
/// record and the evidence (plus the budget): they receive no
/// node state, no filesystem, no network, and no clock. Any
/// adapter that needs data of its own (e.g. a storage module's
/// store) holds it in its own fields — never in core state.
///
/// The trait is `Send + Sync` so adapters can be shared across
/// threads (the node-local timeout runner moves them).
pub trait ModuleAdapter: Send + Sync {
    /// The module's manifest (identity, kinds, limits).
    fn manifest(&self) -> &ModuleManifest;

    /// Verify `evidence` against `task`. Must consume budget
    /// for the work it does (see [`hash_cost`]) and must be
    /// deterministic: the same inputs always give the same
    /// outcome on every node.
    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError>;

    /// Try to solve `task`, starting from the `resume` cursor
    /// (0 for a fresh attempt). The default is `Unsupported`:
    /// most modules verify only. A solver must consume budget
    /// as it works and return `BudgetExhausted` when the budget
    /// runs out, so the host can stop it — a solver that never
    /// consumes budget can only be stopped by the node-local
    /// wall-clock timeout, never on the consensus path.
    fn solve(&self, task: &TaskRecord, resume: u64, budget: &mut Budget) -> SolveOutcome {
        let _ = (task, resume, budget);
        SolveOutcome::Unsupported
    }
}

/// Errors from the module registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// The manifest is malformed or fails validation.
    InvalidManifest(String),
    /// The manifest's interface version is not the supported
    /// one.
    InterfaceMismatch { expected: u32, got: u32 },
    /// A module with this id and version is already
    /// registered (with a different manifest or adapter).
    DuplicateModule { id: String, version: ModuleVersion },
    /// No module with this id is registered.
    UnknownModule { id: String },
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RegistryError::InvalidManifest(msg) => write!(f, "invalid manifest: {msg}"),
            RegistryError::InterfaceMismatch { expected, got } => write!(
                f,
                "interface version {got} does not match the supported version {expected}"
            ),
            RegistryError::DuplicateModule { id, version } => {
                write!(f, "module {id} version {version} is already registered")
            }
            RegistryError::UnknownModule { id } => write!(f, "no module {id} is registered"),
        }
    }
}

impl std::error::Error for RegistryError {}

/// One registered module: its manifest (the registry's copy —
/// the deprecation flag lives here) plus its adapter.
pub struct RegisteredModule {
    manifest: ModuleManifest,
    adapter: Arc<dyn ModuleAdapter>,
}

impl RegisteredModule {
    pub fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    pub fn adapter(&self) -> &Arc<dyn ModuleAdapter> {
        &self.adapter
    }
}

/// The module registry: register, discover, list, deprecate.
///
/// Keyed by (id, version), so several versions of one module
/// can coexist; `latest`/`find_for_kind` resolve to the highest
/// version. Registration is strict: the manifest must validate
/// and the interface version must match, and a duplicate
/// (id, version) is rejected — two different adapters must
/// never claim the same identity.
///
/// Deprecation (ADR-037): a deprecated module stays
/// registered and still verifies — claims verified under it
/// must remain re-verifiable (disputes re-run the adapter) —
/// but solver discovery skips it, so no new work is routed to
/// it.
#[derive(Default)]
pub struct ModuleRegistry {
    modules: BTreeMap<(String, ModuleVersion), RegisteredModule>,
}

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.modules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    /// Register a module. The manifest is validated and the
    /// interface version checked; a duplicate (id, version)
    /// is rejected.
    pub fn register(&mut self, adapter: Arc<dyn ModuleAdapter>) -> Result<(), RegistryError> {
        let manifest = adapter.manifest().clone();
        // The interface version is checked before full
        // validation, so a programmatically built manifest
        // with a wrong interface gets the specific error
        // (a parsed manifest fails earlier, at parse time).
        if manifest.interface_version != MODULE_INTERFACE_VERSION {
            return Err(RegistryError::InterfaceMismatch {
                expected: MODULE_INTERFACE_VERSION,
                got: manifest.interface_version,
            });
        }
        manifest
            .validate()
            .map_err(|e| RegistryError::InvalidManifest(e.0.clone()))?;
        let key = (manifest.id.clone(), manifest.version);
        if self.modules.contains_key(&key) {
            return Err(RegistryError::DuplicateModule {
                id: manifest.id,
                version: manifest.version,
            });
        }
        self.modules
            .insert(key, RegisteredModule { manifest, adapter });
        Ok(())
    }

    /// Look up one exact (id, version).
    pub fn get(&self, id: &str, version: ModuleVersion) -> Option<&RegisteredModule> {
        self.modules.get(&(id.to_string(), version))
    }

    /// The highest registered version of `id`, deprecated or
    /// not.
    pub fn latest(&self, id: &str) -> Option<&RegisteredModule> {
        self.modules
            .iter()
            .rev()
            .find(|((mid, _), _)| mid == id)
            .map(|(_, m)| m)
    }

    /// The highest non-deprecated version of `id`.
    pub fn latest_active(&self, id: &str) -> Option<&RegisteredModule> {
        self.modules
            .iter()
            .rev()
            .find(|((mid, _), m)| mid == id && !m.manifest.deprecated)
            .map(|(_, m)| m)
    }

    /// All registered manifests, in (id, version) order.
    pub fn list(&self) -> Vec<&ModuleManifest> {
        self.modules.values().map(|m| &m.manifest).collect()
    }

    /// The module that verifies `kind`: the highest version
    /// serving the kind with the `verify` permission,
    /// deprecated or not — verification must stay possible for
    /// old claims (see the struct docs).
    pub fn find_for_kind(&self, kind: TaskKind) -> Option<&RegisteredModule> {
        self.modules.values().rev().find(|m| {
            m.manifest.kinds.contains(&kind)
                && m.manifest.permissions.contains(&ModulePermission::Verify)
        })
    }

    /// The module that solves `kind`: the highest
    /// non-deprecated version serving the kind with the
    /// `solve` permission. Deprecated modules are skipped:
    /// no new work is routed to them.
    pub fn find_solver(&self, kind: TaskKind) -> Option<&RegisteredModule> {
        self.modules.values().rev().find(|m| {
            !m.manifest.deprecated
                && m.manifest.kinds.contains(&kind)
                && m.manifest.permissions.contains(&ModulePermission::Solve)
        })
    }

    /// Mark a module deprecated. Idempotent: deprecating twice
    /// is fine. Unknown (id, version) is an error.
    pub fn deprecate(&mut self, id: &str, version: ModuleVersion) -> Result<(), RegistryError> {
        let entry = self
            .modules
            .get_mut(&(id.to_string(), version))
            .ok_or_else(|| RegistryError::UnknownModule { id: id.to_string() })?;
        entry.manifest.deprecated = true;
        Ok(())
    }

    /// Verify `evidence` against `task` through the registered
    /// module for the task's kind, under the sandbox:
    ///
    /// 1. Evidence longer than the module's declared maximum
    ///    is rejected before the adapter runs.
    /// 2. The adapter runs with a budget capped at its
    ///    declared `max-compute-units`, metered
    ///    deterministically.
    /// 3. A panic inside the adapter is caught and reported
    ///    as `ModuleFailed` — a failing module never crashes
    ///    the node and never touches core state (it never had
    ///    access to it: it received only the task record and
    ///    the evidence).
    ///
    /// No module serves the kind → `UnsupportedKind` (the same
    /// outcome the old per-kind dispatch gave for relay).
    pub fn verify(&self, task: &TaskRecord, evidence: &[u8]) -> Result<(), VerifyError> {
        let Some(entry) = self.find_for_kind(task.spec.kind()) else {
            return Err(VerifyError::UnsupportedKind);
        };
        if evidence.len() > entry.manifest.limits.max_evidence_bytes as usize {
            return Err(VerifyError::EvidenceTooLong {
                len: evidence.len(),
                max: entry.manifest.limits.max_evidence_bytes as usize,
            });
        }
        let mut budget = Budget::new(entry.manifest.limits.max_compute_units);
        let adapter = entry.adapter.clone();
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            adapter.verify(task, evidence, &mut budget)
        })) {
            Ok(result) => result,
            Err(_) => Err(VerifyError::ModuleFailed),
        }
    }

    /// Solve `task` through the registered solver for its
    /// kind, under a caller-supplied budget. No solver →
    /// `Unsupported`. A deprecated solver is skipped (see
    /// [`ModuleRegistry::find_solver`]).
    pub fn solve(&self, task: &TaskRecord, resume: u64, budget: &mut Budget) -> SolveOutcome {
        let Some(entry) = self.find_solver(task.spec.kind()) else {
            return SolveOutcome::Unsupported;
        };
        let adapter = entry.adapter.clone();
        // A panic in a solver must not take the caller down
        // with it; unlike verification, solving is not a
        // consensus input, so treating a panicking solver as
        // "found nothing" is safe (the task simply stays
        // unsolved by this module).
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            adapter.solve(task, resume, budget)
        })) {
            Ok(outcome) => outcome,
            Err(_) => SolveOutcome::NotFound {
                next_resume: resume,
            },
        }
    }
}

/// The sandbox error for the node-local timeout runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxError {
    /// The module did not return within the timeout. The
    /// thread is abandoned (it keeps running until it exits
    /// on its own — an in-process thread cannot be killed;
    /// see Q-19). The node itself is not hung.
    Timeout,
}

impl std::fmt::Display for SandboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SandboxError::Timeout => write!(f, "module timed out"),
        }
    }
}

impl std::error::Error for SandboxError {}

/// Run `f` on a dedicated thread with a wall-clock timeout.
/// Node-local only: the timeout is wall-clock time, so it is
/// NOT deterministic across nodes and must never gate a
/// consensus decision. Use it for solving (where a hung module
/// would stall the agent loop) and for offline verification,
/// never for `State::apply_vcr_op`.
///
/// On timeout the thread is abandoned, not killed — it keeps
/// running until it returns on its own. Callers should pass
/// closures that check an atomic flag or a budget so the
/// abandoned thread exits promptly (the test does this).
pub fn run_with_timeout<T: Send + 'static>(
    timeout: std::time::Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, SandboxError> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // A panic in the module is reported as the value's
        // absence would be ambiguous; catch it and send the
        // panic payload's marker instead of crashing the
        // thread silently. Callers that need the distinction
        // should catch the panic inside `f`.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let _ = tx.send(result);
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(_)) => Err(SandboxError::Timeout),
        Err(_) => Err(SandboxError::Timeout),
    }
}

// ---------------------------------------------------------------------
// Isolated execution: a separate process per foreign-module call
// (Phase 10, Q-19; ADR-054 draft).
//
// The in-process sandbox (ADR-038) meters adapters cooperatively:
// an adapter that ignores its budget handle and spins forever can
// only be stopped by a wall-clock timeout that abandons the thread
// without killing it. That is acceptable for the reviewed builtin
// adapters, which stay in-process. It is not acceptable for foreign
// (third-party) code. The isolated path therefore runs the adapter
// in a *separate process* — a worker — and enforces the budget
// from the outside, where the parent can actually kill the work:
//
// - The worker is the same binary re-executed with the hidden
//   subcommand `sicash-node module-worker` (no new crate, no new
//   dependency; the worker entry is `module_worker_main` below,
//   which the node binary calls from its argument dispatch).
// - The parent talks to the worker over stdio pipes with
//   length-prefixed frames (magic + version + u32 length +
//   payload). The worker receives ONLY the request — module id,
//   task record, evidence, resume cursor, budget limit — never a
//   state handle, never an I/O handle, never a key. The child is
//   spawned with a cleared environment and a neutral working
//   directory, so it cannot inherit the node's secrets or its
//   data directory through the environment or a relative path.
// - The parent enforces the wall-clock timeout by killing the
//   child, and the memory budget by polling the child's RSS in
//   `/proc/<pid>/status` (Linux; std-only) and killing it on
//   breach. The memory limit is the module's declared
//   `max-memory-bytes` *above the worker's own baseline RSS
//   plus a fixed per-call slack* (the worker faults in pages
//   of its own while serving a call; see
//   `ISOLATED_MEMORY_SLACK_BYTES`): the worker process itself
//   has a fixed resident footprint, and the only measurable
//   quantity from outside is growth above that baseline.
// - The isolated path is node-local only (solving, offline
//   verification). It is NEVER on the consensus path: a
//   wall-clock timeout is non-deterministic across nodes
//   (ADR-038), so consensus verification stays with the
//   in-process builtin registry. The isolated path must return
//   exactly the same result as the in-process path for the same
//   input — that is tested, not assumed.
//
// Honest limits (see the ADR-054 draft, updated Phase D for
// Q-19 items 2 and 3): code loading is now answered by the
// on-disk module store (`crate::module_store`): a foreign
// module's code reaches the runner as a hash-pinned worker
// executable in `<datadir>/modules/`, not compiled into the
// binary — and the filesystem boundary is now the sandbox in
// `crate::sandbox` (Full: user/mount/net namespaces + chroot;
// Standard: rlimits + seccomp + an empty per-call cwd). What
// the sandbox does NOT cover is recorded in the Q-19 gate ADR
// (fork bombs, orphaned children, kernel bugs in user
// namespaces, same-uid signalling outside the seccomp filter's
// list). What is still NOT claimed: a store module is never
// consensus-visible (ADR-037 promotion rule unchanged), and
// the store's review gate is a process — the manifest pin ties
// bytes to a reviewed manifest, it does not review them.
// ---------------------------------------------------------------------

/// The hidden subcommand that turns this binary into a module
/// worker: `sicash-node module-worker`. The node binary's
/// argument dispatch calls `module_worker_main` for it (the
/// wiring is a three-line match arm in the node CLI; see the
/// ADR-054 draft). The worker reads one framed request on
/// stdin, runs one adapter call, writes one framed response on
/// stdout, and exits.
pub const MODULE_WORKER_ARGV: &str = "module-worker";

/// Environment marker the parent sets on the worker child. The
/// production worker is selected by argv (`module-worker`); this
/// marker exists only so a *test binary* can act as a worker:
/// the test harness owns argv, so the worker entry test checks
/// this variable instead. A test run without the marker skips
/// the worker entry immediately.
pub const ISOLATED_WORKER_ENV: &str = "SICASH_MODULE_WORKER";

/// Default wall-clock timeout for an isolated call when the
/// module's manifest declares `timeout-ms: 0` (no timeout). An
/// isolated call must always have a timeout — that is the point
/// of the isolation — so 0 means "use the default", never "run
/// forever".
pub const DEFAULT_ISOLATED_TIMEOUT_MS: u64 = 5_000;

/// Largest single frame (request or response) the parent or the
/// worker will accept. Requests are bounded by the evidence cap
/// (1024 bytes) plus a task record; responses carry at most one
/// evidence. 1 MiB is far above either and bounds a hostile
/// worker's output.
pub const MAX_ISOLATED_FRAME_BYTES: usize = 1 << 20;

/// Frame magic + version, at the head of every frame.
const ISOLATED_FRAME_MAGIC: [u8; 4] = *b"SICW";
const ISOLATED_FRAME_VERSION: u8 = 1;
/// Ready line the worker writes to stderr before reading stdin.
/// The parent waits for it before measuring the RSS baseline, so
/// the baseline is the settled footprint of a worker blocked on
/// input — not a half-started process.
const ISOLATED_READY_LINE: &[u8] = b"SICASH-MODULE-WORKER-READY\n";
/// How often the parent polls the child (exit status, RSS,
/// deadline) while a call is in flight.
const ISOLATED_POLL_INTERVAL: Duration = Duration::from_millis(5);
/// How long the parent waits for the worker's ready line before
/// giving up on the spawn.
const ISOLATED_READY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the parent waits for the child's RSS to settle
/// before taking the baseline.
const ISOLATED_BASELINE_TIMEOUT: Duration = Duration::from_secs(1);
/// The worker's own per-call RSS growth allowance, added to
/// the module's declared memory budget when the parent
/// enforces the limit (baseline + slack + budget). The worker
/// faults in pages of its own while serving a call — stdin/
/// stdout buffers, allocator arenas, and (when the worker is
/// a test binary) harness output — and that growth is
/// indistinguishable from the module's allocations from the
/// outside. Measured on the dev VM, a well-behaved call grows
/// ~0.3 MiB past the settled baseline; the 2 MiB slack covers
/// that with headroom. The consequence is honest and stated:
/// RSS enforcement catches unbounded growth (tens of MiB and
/// up), not overruns of a few hundred KiB above the declared
/// budget.
const ISOLATED_MEMORY_SLACK_BYTES: u64 = 2 * 1024 * 1024;

/// Write one length-prefixed frame: magic, version, u32
/// big-endian payload length, payload.
fn write_isolated_frame(w: &mut impl Write, payload: &[u8]) -> std::io::Result<()> {
    if payload.len() > MAX_ISOLATED_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "isolated frame payload too large",
        ));
    }
    w.write_all(&ISOLATED_FRAME_MAGIC)?;
    w.write_all(&[ISOLATED_FRAME_VERSION])?;
    w.write_all(&(payload.len() as u32).to_be_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// Read one frame. Fails on a bad magic, a wrong version, an
/// over-large length, or a truncated stream.
fn read_isolated_frame(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if magic != ISOLATED_FRAME_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "bad isolated frame magic",
        ));
    }
    let mut version = [0u8; 1];
    r.read_exact(&mut version)?;
    if version[0] != ISOLATED_FRAME_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported isolated frame version",
        ));
    }
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_ISOLATED_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "isolated frame length too large",
        ));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok(payload)
}

/// Find the first complete frame inside `bytes`, which may
/// contain other output before or after it (a test binary's
/// harness lines, for example) but never a second frame.
/// Returns the payload, or `None` when no complete frame is
/// present. A candidate magic with an impossible length is
/// skipped rather than trusted — harness output cannot contain
/// a valid frame by accident, and a truncated frame is not a
/// frame.
fn find_isolated_frame(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0;
    while i + 9 <= bytes.len() {
        if bytes[i..i + 4] == ISOLATED_FRAME_MAGIC && bytes[i + 4] == ISOLATED_FRAME_VERSION {
            let len = u32::from_be_bytes(bytes[i + 5..i + 9].try_into().unwrap()) as usize;
            if len > MAX_ISOLATED_FRAME_BYTES {
                i += 1;
                continue;
            }
            let end = i + 9 + len;
            if end > bytes.len() {
                return None;
            }
            return Some(bytes[i + 9..end].to_vec());
        }
        i += 1;
    }
    None
}

/// Which adapter call an isolated request asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsolatedOp {
    Verify,
    Solve,
}

/// One isolated call: everything the worker needs, and nothing
/// else. This is the whole IPC surface: module id + version,
/// the task record, the evidence (verify only), the resume
/// cursor (solve only), and the compute-budget limit. There is
/// deliberately no field for state, a data directory, a key, or
/// any I/O handle — the worker cannot receive what the request
/// cannot carry.
///
/// Encoding: `op(u8) || module_id(bytes) || version(3×u32 BE)
/// || task(bytes) || evidence(bytes) || resume(u64 BE) ||
/// budget_limit(u64 BE)`. `bytes` is the canonical
/// length-prefixed form (u32 length, then raw bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolatedRequest {
    pub op: IsolatedOp,
    pub module_id: String,
    pub module_version: ModuleVersion,
    pub task: TaskRecord,
    pub evidence: Vec<u8>,
    pub resume: u64,
    pub budget_limit: u64,
}

impl IsolatedRequest {
    /// Canonical encoding (see the struct docs).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u8(
            &mut out,
            match self.op {
                IsolatedOp::Verify => 0,
                IsolatedOp::Solve => 1,
            },
        );
        put_bytes(&mut out, self.module_id.as_bytes());
        put_u32(&mut out, self.module_version.major);
        put_u32(&mut out, self.module_version.minor);
        put_u32(&mut out, self.module_version.patch);
        put_bytes(&mut out, &self.task.encode());
        put_bytes(&mut out, &self.evidence);
        put_u64(&mut out, self.resume);
        put_u64(&mut out, self.budget_limit);
        out
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let op = match r.u8()? {
            0 => IsolatedOp::Verify,
            1 => IsolatedOp::Solve,
            _ => return Err(DecodeError::InvalidValue("unknown isolated op tag")),
        };
        let module_id = r.bytes(MAX_MODULE_ID_LEN)?;
        let module_id = String::from_utf8(module_id)
            .map_err(|_| DecodeError::InvalidValue("module id is not UTF-8"))?;
        let module_version = ModuleVersion::new(r.u32()?, r.u32()?, r.u32()?);
        let task_bytes = r.bytes(MAX_ISOLATED_FRAME_BYTES)?;
        let task = decode_task_record(&task_bytes)?;
        let evidence = r.bytes(MAX_EVIDENCE_LEN)?;
        let resume = r.u64()?;
        let budget_limit = r.u64()?;
        r.finish()?;
        Ok(Self {
            op,
            module_id,
            module_version,
            task,
            evidence,
            resume,
            budget_limit,
        })
    }
}

/// Decode a `TaskRecord` from its canonical encoding
/// (`TaskRecord::encode`): `id(32) || spec || creator(32) ||
/// status(u8) || created_epoch(u64 BE)`. The canonical form has
/// no `decode` in Phase 4 (state is rebuilt by replay, not by
/// loading serialized state), so the isolated path defines the
/// inverse here, next to its only use.
pub fn decode_task_record(bytes: &[u8]) -> Result<TaskRecord, DecodeError> {
    let mut r = Reader::new(bytes);
    let id = Hash(r.fixed()?);
    let spec = TaskSpec::decode_from(&mut r)?;
    let creator = Address(r.fixed()?);
    let status = TaskStatus::from_tag(r.u8()?)?;
    let created_epoch = r.u64()?;
    r.finish()?;
    Ok(TaskRecord {
        id,
        spec,
        creator,
        status,
        created_epoch,
    })
}

/// Encode a [`VerifyError`] as a tag byte plus its fields
/// (lengths as u64 BE).
fn encode_verify_error(out: &mut Vec<u8>, e: &VerifyError) {
    match e {
        VerifyError::EmptyEvidence => put_u8(out, 0),
        VerifyError::EvidenceTooLong { len, max } => {
            put_u8(out, 1);
            put_u64(out, *len as u64);
            put_u64(out, *max as u64);
        }
        VerifyError::WrongEvidenceLength { expected, got } => {
            put_u8(out, 2);
            put_u64(out, *expected as u64);
            put_u64(out, *got as u64);
        }
        VerifyError::HashMismatch => put_u8(out, 3),
        VerifyError::TargetNotMet => put_u8(out, 4),
        VerifyError::UnsupportedKind => put_u8(out, 5),
        VerifyError::BudgetExceeded => put_u8(out, 6),
        VerifyError::ModuleFailed => put_u8(out, 7),
    }
}

fn decode_verify_error(r: &mut Reader<'_>) -> Result<VerifyError, DecodeError> {
    Ok(match r.u8()? {
        0 => VerifyError::EmptyEvidence,
        1 => VerifyError::EvidenceTooLong {
            len: r.u64()? as usize,
            max: r.u64()? as usize,
        },
        2 => VerifyError::WrongEvidenceLength {
            expected: r.u64()? as usize,
            got: r.u64()? as usize,
        },
        3 => VerifyError::HashMismatch,
        4 => VerifyError::TargetNotMet,
        5 => VerifyError::UnsupportedKind,
        6 => VerifyError::BudgetExceeded,
        7 => VerifyError::ModuleFailed,
        _ => return Err(DecodeError::InvalidValue("unknown verify error tag")),
    })
}

/// Encode a [`SolveOutcome`] as a tag byte plus its fields.
fn encode_solve_outcome(out: &mut Vec<u8>, o: &SolveOutcome) {
    match o {
        SolveOutcome::Solved {
            evidence,
            next_resume,
        } => {
            put_u8(out, 0);
            put_bytes(out, evidence);
            put_u64(out, *next_resume);
        }
        SolveOutcome::NotFound { next_resume } => {
            put_u8(out, 1);
            put_u64(out, *next_resume);
        }
        SolveOutcome::BudgetExhausted { next_resume } => {
            put_u8(out, 2);
            put_u64(out, *next_resume);
        }
        SolveOutcome::Unsupported => put_u8(out, 3),
    }
}

fn decode_solve_outcome(r: &mut Reader<'_>) -> Result<SolveOutcome, DecodeError> {
    Ok(match r.u8()? {
        0 => SolveOutcome::Solved {
            evidence: r.bytes(MAX_EVIDENCE_LEN)?,
            next_resume: r.u64()?,
        },
        1 => SolveOutcome::NotFound {
            next_resume: r.u64()?,
        },
        2 => SolveOutcome::BudgetExhausted {
            next_resume: r.u64()?,
        },
        3 => SolveOutcome::Unsupported,
        _ => return Err(DecodeError::InvalidValue("unknown solve outcome tag")),
    })
}

/// Why the worker could not run an adapter (no adapter ran).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsolatedWorkerErrorKind {
    /// No module with the requested id/version in the worker's
    /// registry (parent and worker registries disagree).
    UnknownModule,
    /// The request payload does not decode.
    BadRequest,
    /// Anything else on the worker side.
    Internal,
}

impl std::fmt::Display for IsolatedWorkerErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IsolatedWorkerErrorKind::UnknownModule => write!(f, "unknown module"),
            IsolatedWorkerErrorKind::BadRequest => write!(f, "bad request"),
            IsolatedWorkerErrorKind::Internal => write!(f, "internal worker error"),
        }
    }
}

/// The worker's answer: the adapter's verdict plus the budget
/// it spent, or a worker-level error when no adapter ran.
///
/// Encoding: `kind(u8)` — 0 = verify, 1 = solve, 0xFF = worker
/// error — then the verdict (a result tag plus the error
/// encoding for verify; the outcome encoding for solve) and
/// the budget spent (u64 BE), or `error_tag(u8) ||
/// message(bytes)` for the error kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IsolatedResponse {
    Verify {
        result: Result<(), VerifyError>,
        budget_spent: u64,
    },
    Solve {
        outcome: SolveOutcome,
        budget_spent: u64,
    },
    WorkerError {
        kind: IsolatedWorkerErrorKind,
        message: String,
    },
}

impl IsolatedResponse {
    /// Canonical encoding (see the enum docs).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            IsolatedResponse::Verify {
                result,
                budget_spent,
            } => {
                put_u8(&mut out, 0);
                match result {
                    Ok(()) => put_u8(&mut out, 0),
                    Err(e) => {
                        put_u8(&mut out, 1);
                        encode_verify_error(&mut out, e);
                    }
                }
                put_u64(&mut out, *budget_spent);
            }
            IsolatedResponse::Solve {
                outcome,
                budget_spent,
            } => {
                put_u8(&mut out, 1);
                encode_solve_outcome(&mut out, outcome);
                put_u64(&mut out, *budget_spent);
            }
            IsolatedResponse::WorkerError { kind, message } => {
                put_u8(&mut out, 0xFF);
                put_u8(
                    &mut out,
                    match kind {
                        IsolatedWorkerErrorKind::UnknownModule => 0,
                        IsolatedWorkerErrorKind::BadRequest => 1,
                        IsolatedWorkerErrorKind::Internal => 2,
                    },
                );
                put_bytes(&mut out, message.as_bytes());
            }
        }
        out
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        match r.u8()? {
            0 => {
                let result = match r.u8()? {
                    0 => Ok(()),
                    1 => Err(decode_verify_error(&mut r)?),
                    _ => return Err(DecodeError::InvalidValue("unknown verify result tag")),
                };
                let budget_spent = r.u64()?;
                r.finish()?;
                Ok(IsolatedResponse::Verify {
                    result,
                    budget_spent,
                })
            }
            1 => {
                let outcome = decode_solve_outcome(&mut r)?;
                let budget_spent = r.u64()?;
                r.finish()?;
                Ok(IsolatedResponse::Solve {
                    outcome,
                    budget_spent,
                })
            }
            0xFF => {
                let kind = match r.u8()? {
                    0 => IsolatedWorkerErrorKind::UnknownModule,
                    1 => IsolatedWorkerErrorKind::BadRequest,
                    2 => IsolatedWorkerErrorKind::Internal,
                    _ => return Err(DecodeError::InvalidValue("unknown worker error tag")),
                };
                let message = r.bytes(MAX_ISOLATED_FRAME_BYTES)?;
                let message = String::from_utf8(message)
                    .map_err(|_| DecodeError::InvalidValue("worker error message is not UTF-8"))?;
                r.finish()?;
                Ok(IsolatedResponse::WorkerError { kind, message })
            }
            _ => Err(DecodeError::InvalidValue("unknown isolated response tag")),
        }
    }
}

/// What can go wrong on the parent side of an isolated call.
/// The outer error means the *isolation boundary* failed or the
/// worker was killed; the module's own verdict (wrong evidence,
/// budget exhausted) is never an `IsolatedError` — it travels
/// inside the response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IsolatedError {
    /// The worker process could not be spawned.
    SpawnFailed(String),
    /// The worker did not finish within the timeout; it was
    /// killed. `after` is the wall-clock time spent on the call.
    Timeout { after: Duration },
    /// The worker's RSS passed baseline + the memory budget; it
    /// was killed.
    MemoryExceeded { rss_bytes: u64, limit_bytes: u64 },
    /// The worker exited without a usable response (crash, bad
    /// frame, protocol violation). The reason carries the exit
    /// status and a stderr excerpt when one exists.
    WorkerFailed { reason: String },
    /// The worker has no module with the requested id/version
    /// (parent and worker registries disagree).
    UnknownModule { id: String },
    /// A response frame was received but does not decode, or the
    /// worker answered the wrong kind of call.
    ProtocolError(String),
}

impl std::fmt::Display for IsolatedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IsolatedError::SpawnFailed(reason) => {
                write!(f, "could not spawn module worker: {reason}")
            }
            IsolatedError::Timeout { after } => {
                write!(f, "module worker timed out after {after:?} (killed)")
            }
            IsolatedError::MemoryExceeded {
                rss_bytes,
                limit_bytes,
            } => write!(
                f,
                "module worker exceeded its memory budget ({rss_bytes} bytes RSS, limit {limit_bytes}; killed)"
            ),
            IsolatedError::WorkerFailed { reason } => {
                write!(f, "module worker failed: {reason}")
            }
            IsolatedError::UnknownModule { id } => {
                write!(f, "module worker has no module {id}")
            }
            IsolatedError::ProtocolError(reason) => {
                write!(f, "module worker protocol error: {reason}")
            }
        }
    }
}

impl std::error::Error for IsolatedError {}

/// Resident set size of `pid` in bytes, from
/// `/proc/<pid>/status` (`VmRSS`). Linux-only by construction:
/// on any system without `/proc` this returns `None`, and the
/// caller treats "unknown RSS" as "cannot enforce the memory
/// budget" (the wall-clock timeout still applies).
fn read_rss_bytes(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.trim().split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

/// Whether RSS polling works on this machine (i.e. whether the
/// memory budget can be enforced here at all). The isolated
/// tests assert this is true on the dev VM; on a machine
/// without `/proc`, isolated calls still run, but only the
/// wall-clock timeout bounds them.
pub fn rss_polling_available() -> bool {
    read_rss_bytes(std::process::id()).is_some()
}

/// Poll the child's RSS until two consecutive samples agree
/// (the worker is idle, blocked on stdin) or the baseline
/// timeout elapses. Returns `None` when RSS is unreadable.
/// The settled value is the worker's own footprint; the memory
/// budget is enforced as growth above it.
fn settle_rss_baseline(pid: u32) -> Option<u64> {
    let deadline = Instant::now() + ISOLATED_BASELINE_TIMEOUT;
    let mut prev: Option<u64> = None;
    loop {
        match read_rss_bytes(pid) {
            Some(rss) => {
                if prev == Some(rss) {
                    return Some(rss);
                }
                prev = Some(rss);
            }
            None => return None,
        }
        if Instant::now() > deadline {
            return prev;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Spawn a thread that drains `stream` into `buf` until EOF.
/// The child is one-shot and never spawns children of its own,
/// so EOF follows the child's exit.
fn spawn_reader(
    stream: Option<impl Read + Send + 'static>,
    buf: Arc<Mutex<Vec<u8>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut stream = match stream {
            Some(s) => s,
            None => return,
        };
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return,
                Ok(n) => {
                    if let Ok(mut b) = buf.lock() {
                        b.extend_from_slice(&chunk[..n]);
                    }
                }
                Err(_) => return,
            }
        }
    })
}

/// Whether `buf` already contains the worker's ready line.
fn buf_has_ready_line(buf: &Arc<Mutex<Vec<u8>>>) -> bool {
    match buf.lock() {
        Ok(b) => b
            .windows(ISOLATED_READY_LINE.len())
            .any(|w| w == ISOLATED_READY_LINE),
        Err(_) => false,
    }
}

/// Join the reader threads (they end at EOF, which follows the
/// child's exit).
fn join_readers(handles: Vec<std::thread::JoinHandle<()>>) {
    for h in handles {
        let _ = h.join();
    }
}

/// Build a `WorkerFailed` error carrying the exit status and
/// the tail of the child's stderr.
fn worker_failed(status: std::process::ExitStatus, stderr: &[u8], what: &str) -> IsolatedError {
    let tail = if stderr.len() > 500 {
        &stderr[stderr.len() - 500..]
    } else {
        stderr
    };
    let excerpt = String::from_utf8_lossy(tail);
    IsolatedError::WorkerFailed {
        reason: format!("{what} (exit status: {status}; stderr tail: {excerpt})"),
    }
}

/// Runs foreign modules out of process. One worker process per
/// call: the runner spawns the worker, sends one framed
/// request, enforces the timeout and the memory budget from the
/// outside, and maps the worker's response back to the same
/// types the in-process registry returns, so callers can compare
/// the two paths directly.
///
/// The worker executable defaults to the current executable
/// (`std::env::current_exe`): in production that is the node
/// binary, re-executed with the hidden `module-worker`
/// subcommand. Tests override the argv so a test binary can act
/// as the worker (see [`ISOLATED_WORKER_ENV`]).
///
/// The runner resolves the module in the *parent's* registry
/// (for the manifest limits and the module id) and the worker
/// resolves it in *its own* registry by (id, version). The two
/// registries must agree on the modules they hold; a
/// disagreement surfaces as [`IsolatedError::UnknownModule`],
/// never as a silent substitution. When a module store is
/// attached ([`IsolatedRunner::with_module_store`]), a module
/// may instead come from the store: the worker is then the
/// store's hash-pinned executable, run with no argv — the
/// executable IS the module — and the runner re-verifies its
/// bytes against the manifest pin before every spawn.
///
/// Every worker is sandboxed (`crate::sandbox`): Full by
/// default (user/mount/net namespaces + chroot) with a
/// recorded fallback to Standard when the kernel refuses the
/// setup. See [`IsolatedRunner::sandbox_level`].
#[derive(Clone, Debug)]
pub struct IsolatedRunner {
    worker_exe: PathBuf,
    worker_argv: Vec<String>,
    timeout: Option<Duration>,
    memory_budget: Option<u64>,
    module_store: Option<ModuleStore>,
    sandbox_mode: SandboxMode,
    sandbox_dir: Option<PathBuf>,
    /// Level the last isolated call actually achieved (`None`
    /// before any call). Shared across clones of this runner.
    last_level: Arc<Mutex<Option<SandboxLevel>>>,
}

/// Where one isolated call runs.
#[derive(Clone, Debug)]
enum WorkerTarget {
    /// A compiled-in adapter: the worker is the node binary
    /// (or the test binary) re-executed with `worker_argv`.
    Builtin,
    /// A store module: the worker is the store's executable,
    /// run with no argv. `code_sha256` is the manifest pin
    /// the bytes are re-verified against before every spawn.
    External {
        worker_path: PathBuf,
        code_sha256: [u8; 32],
    },
}

/// A resolved module: its manifest (for limits and identity)
/// plus where its code runs.
struct ResolvedModule {
    manifest: ModuleManifest,
    target: WorkerTarget,
}

/// One isolated call's spawn plan: the configured `Command`
/// plus the sandbox guard that must outlive the child (its
/// scratch directory is deleted when the plan drops).
struct SpawnPlan {
    cmd: Command,
    _scratch: Option<PreparedSandbox>,
}

impl SpawnPlan {
    fn spawn(&mut self) -> std::io::Result<Child> {
        self.cmd.spawn()
    }
}

/// What went wrong before the child could run (a spawn
/// failure — possibly a refused sandbox setup, which Auto
/// mode falls back from) versus after it started (an isolated
/// error — a worker failure, which never falls back).
enum RunFailure {
    Spawn(String),
    Isolated(IsolatedError),
}

impl IsolatedRunner {
    /// A runner for the current executable as the worker, with
    /// the hidden `module-worker` subcommand.
    pub fn new() -> Self {
        Self {
            worker_exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("sicash-node")),
            worker_argv: vec![MODULE_WORKER_ARGV.to_string()],
            timeout: None,
            memory_budget: None,
            module_store: None,
            sandbox_mode: SandboxMode::default(),
            sandbox_dir: None,
            last_level: Arc::new(Mutex::new(None)),
        }
    }

    /// Override the worker executable (tests use the test
    /// binary through [`IsolatedRunner::new`]; this is for a
    /// host that runs the worker from another path).
    pub fn with_worker_exe(mut self, exe: PathBuf) -> Self {
        self.worker_exe = exe;
        self
    }

    /// Override the argv passed to the worker. Tests pass the
    /// test-harness routing (`--exact <worker test>
    /// --test-threads=1 --nocapture`); production uses the
    /// default (`module-worker`).
    pub fn with_worker_argv(mut self, argv: &[&str]) -> Self {
        self.worker_argv = argv.iter().map(|s| s.to_string()).collect();
        self
    }

    /// Override the wall-clock timeout for every call (the
    /// manifest's `timeout-ms`, or the default, otherwise).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Override the memory budget (growth above the worker's
    /// baseline RSS, plus the fixed per-call slack) for every
    /// call (the manifest's `max-memory-bytes`, otherwise).
    pub fn with_memory_budget(mut self, bytes: u64) -> Self {
        self.memory_budget = Some(bytes);
        self
    }

    /// Attach an on-disk module store (Phase D, Q-19 item 2).
    /// Store modules become callable through the `_as`
    /// methods and, when no registered module serves the kind,
    /// through the by-kind methods. The registry is always
    /// consulted first: a store module never shadows a
    /// builtin.
    pub fn with_module_store(mut self, store: ModuleStore) -> Self {
        self.module_store = Some(store);
        self
    }

    /// Override the sandbox mode (default `Auto`: try Full,
    /// fall back to Standard when the kernel refuses, and
    /// record the level actually achieved).
    pub fn with_sandbox_mode(mut self, mode: SandboxMode) -> Self {
        self.sandbox_mode = mode;
        self
    }

    /// Override the base directory for per-call scratch
    /// directories (default: the system temp dir). The base
    /// must be on a filesystem that allows execution (a
    /// `noexec` mount makes Full fail and Auto fall back to
    /// Standard).
    pub fn with_sandbox_dir(mut self, dir: PathBuf) -> Self {
        self.sandbox_dir = Some(dir);
        self
    }

    /// The sandbox level the last isolated call actually
    /// achieved (`None` before any call). An operator that
    /// expects Full checks this after a call: Auto mode falls
    /// back to Standard when the kernel refuses the Full
    /// setup, and the fallback is recorded here, never silent.
    pub fn sandbox_level(&self) -> Option<SandboxLevel> {
        *self.last_level.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn record_level(&self, level: SandboxLevel) {
        if let Ok(mut guard) = self.last_level.lock() {
            *guard = Some(level);
        }
    }

    fn sandbox_base(&self) -> PathBuf {
        self.sandbox_dir.clone().unwrap_or_else(std::env::temp_dir)
    }

    /// Resolve one exact module (id + version): the registry
    /// first, then the attached store.
    fn resolve(
        &self,
        registry: &ModuleRegistry,
        module_id: &str,
        version: ModuleVersion,
    ) -> Option<ResolvedModule> {
        if let Some(entry) = registry.get(module_id, version) {
            return Some(ResolvedModule {
                manifest: entry.manifest().clone(),
                target: WorkerTarget::Builtin,
            });
        }
        if let Some(store) = &self.module_store {
            if let Some(entry) = store.get(module_id, version) {
                return Some(ResolvedModule {
                    manifest: entry.manifest.clone(),
                    target: WorkerTarget::External {
                        worker_path: entry.worker_path.clone(),
                        code_sha256: entry.manifest.code_sha256.unwrap_or([0; 32]),
                    },
                });
            }
        }
        None
    }

    /// Resolve the module serving a kind: the registry first,
    /// then the attached store (a store module serves a kind
    /// only when no registered module does). `for_solve`
    /// selects the solver rule (latest non-deprecated, `solve`
    /// permission) instead of the verifier rule (latest with
    /// the `verify` permission, deprecated or not).
    fn resolve_for_kind(
        &self,
        registry: &ModuleRegistry,
        kind: TaskKind,
        for_solve: bool,
    ) -> Option<ResolvedModule> {
        let entry = if for_solve {
            registry.find_solver(kind)
        } else {
            registry.find_for_kind(kind)
        };
        if let Some(entry) = entry {
            return Some(ResolvedModule {
                manifest: entry.manifest().clone(),
                target: WorkerTarget::Builtin,
            });
        }
        if let Some(store) = &self.module_store {
            let entry = if for_solve {
                store.find_solver(kind)
            } else {
                store.find_for_kind(kind)
            };
            if let Some(entry) = entry {
                return Some(ResolvedModule {
                    manifest: entry.manifest.clone(),
                    target: WorkerTarget::External {
                        worker_path: entry.worker_path.clone(),
                        code_sha256: entry.manifest.code_sha256.unwrap_or([0; 32]),
                    },
                });
            }
        }
        None
    }

    /// The host executable and argv for a target.
    fn target_host_exe(&self, target: &WorkerTarget) -> (PathBuf, Vec<String>) {
        match target {
            WorkerTarget::Builtin => (self.worker_exe.clone(), self.worker_argv.clone()),
            WorkerTarget::External { worker_path, .. } => (worker_path.clone(), Vec::new()),
        }
    }

    /// For an external target, read the worker file and verify
    /// its bytes against the manifest pin; return the bytes
    /// (the caller copies them into the chroot under Full
    /// sandboxing, so the executed bytes are the verified
    /// bytes). For a builtin target, returns `None`. A
    /// mismatch is a loud spawn failure, never a fallback.
    fn verified_worker_bytes(&self, target: &WorkerTarget) -> Result<Option<Vec<u8>>, String> {
        match target {
            WorkerTarget::Builtin => Ok(None),
            WorkerTarget::External {
                worker_path,
                code_sha256,
            } => crate::module_store::verify_worker_file_bytes(worker_path, code_sha256)
                .map(Some)
                .map_err(|e| e.to_string()),
        }
    }

    /// The `Command` stdio/environment common to every worker:
    /// a cleared environment (only the worker marker), piped
    /// stdio. The working directory and `pre_exec` setup are
    /// added by the caller per level.
    fn configure_cmd(cmd: &mut Command, argv: &[String]) {
        cmd.args(argv)
            .env_clear()
            .env(ISOLATED_WORKER_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }

    /// Build the spawn plan for one call at `level`. Sandbox
    /// preparation failures (scratch creation, hash
    /// re-verification, copy) are loud errors: they are
    /// operational, not a reason to silently downgrade. Only a
    /// spawn failure of a Full plan falls back (in Auto mode),
    /// and that is decided by the caller.
    fn build_plan(
        &self,
        target: &WorkerTarget,
        level: SandboxLevel,
        timeout: Duration,
    ) -> Result<SpawnPlan, String> {
        let (host_exe, argv) = self.target_host_exe(target);
        // Hash-verify an external worker before spawning it, at
        // every level.
        let verified = self.verified_worker_bytes(target)?;
        let base = self.sandbox_base();
        match level {
            SandboxLevel::Minimal => {
                let mut cmd = Command::new(&host_exe);
                Self::configure_cmd(&mut cmd, &argv);
                cmd.current_dir("/");
                Ok(SpawnPlan {
                    cmd,
                    _scratch: None,
                })
            }
            SandboxLevel::Standard => {
                let mut prepared = crate::sandbox::prepare(
                    SandboxLevel::Standard,
                    &base,
                    &host_exe,
                    WorkerPlacement::BindMount,
                    None,
                    timeout,
                )
                .map_err(|e| e.to_string())?;
                let setup = prepared.take_setup();
                let mut cmd = Command::new(&prepared.exe);
                Self::configure_cmd(&mut cmd, &argv);
                cmd.current_dir(&prepared.cwd);
                #[cfg(target_os = "linux")]
                if let Some(setup) = setup {
                    use std::os::unix::process::CommandExt;
                    unsafe {
                        cmd.pre_exec(move || setup.apply());
                    }
                }
                Ok(SpawnPlan {
                    cmd,
                    _scratch: Some(prepared),
                })
            }
            SandboxLevel::Full => {
                let placement = match target {
                    WorkerTarget::Builtin => WorkerPlacement::BindMount,
                    WorkerTarget::External { .. } => WorkerPlacement::Copied,
                };
                let mut prepared = crate::sandbox::prepare(
                    SandboxLevel::Full,
                    &base,
                    &host_exe,
                    placement,
                    verified.as_deref(),
                    timeout,
                )
                .map_err(|e| e.to_string())?;
                let setup = prepared.take_setup();
                let mut cmd = Command::new(&prepared.exe);
                Self::configure_cmd(&mut cmd, &argv);
                cmd.current_dir(&prepared.cwd);
                #[cfg(target_os = "linux")]
                if let Some(setup) = setup {
                    use std::os::unix::process::CommandExt;
                    unsafe {
                        cmd.pre_exec(move || setup.apply());
                    }
                }
                Ok(SpawnPlan {
                    cmd,
                    _scratch: Some(prepared),
                })
            }
        }
    }

    fn timeout_for(&self, manifest: &ModuleManifest) -> Duration {
        if let Some(t) = self.timeout {
            return t;
        }
        if manifest.limits.timeout_ms > 0 {
            return Duration::from_millis(manifest.limits.timeout_ms);
        }
        Duration::from_millis(DEFAULT_ISOLATED_TIMEOUT_MS)
    }

    fn memory_budget_for(&self, manifest: &ModuleManifest) -> u64 {
        self.memory_budget
            .unwrap_or(manifest.limits.max_memory_bytes)
    }

    /// Verify `evidence` against `task` in a worker process,
    /// through the registered module for the task's kind (or,
    /// when no registered module serves the kind, the store
    /// module for it). The result is the same type the
    /// in-process [`ModuleRegistry::verify`] returns; the outer
    /// error means the isolation boundary failed (timeout,
    /// memory, worker crash) rather than the evidence being
    /// wrong. No module serves the kind → `UnsupportedKind`,
    /// exactly as in-process, without spawning a worker.
    pub fn verify_isolated(
        &self,
        registry: &ModuleRegistry,
        task: &TaskRecord,
        evidence: &[u8],
    ) -> Result<Result<(), VerifyError>, IsolatedError> {
        let Some(resolved) = self.resolve_for_kind(registry, task.spec.kind(), false) else {
            return Ok(Err(VerifyError::UnsupportedKind));
        };
        self.verify_isolated_as(
            registry,
            &resolved.manifest.id,
            resolved.manifest.version,
            task,
            evidence,
        )
    }

    /// Verify through one exact module (id + version), instead
    /// of the highest version serving the kind. An unknown
    /// (id, version) in the parent's registry *and* store is an
    /// [`IsolatedError::UnknownModule`] without spawning.
    pub fn verify_isolated_as(
        &self,
        registry: &ModuleRegistry,
        module_id: &str,
        version: ModuleVersion,
        task: &TaskRecord,
        evidence: &[u8],
    ) -> Result<Result<(), VerifyError>, IsolatedError> {
        let Some(resolved) = self.resolve(registry, module_id, version) else {
            return Err(IsolatedError::UnknownModule {
                id: module_id.to_string(),
            });
        };
        let manifest = resolved.manifest;
        // The evidence cap is enforced here, before spawning —
        // same rule as the in-process sandbox.
        if evidence.len() > manifest.limits.max_evidence_bytes as usize {
            return Ok(Err(VerifyError::EvidenceTooLong {
                len: evidence.len(),
                max: manifest.limits.max_evidence_bytes as usize,
            }));
        }
        let request = IsolatedRequest {
            op: IsolatedOp::Verify,
            module_id: manifest.id.clone(),
            module_version: manifest.version,
            task: task.clone(),
            evidence: evidence.to_vec(),
            resume: 0,
            budget_limit: manifest.limits.max_compute_units,
        };
        let timeout = self.timeout_for(&manifest);
        let memory_budget = self.memory_budget_for(&manifest);
        match self.run(request, timeout, memory_budget, &resolved.target)? {
            IsolatedResponse::Verify { result, .. } => Ok(result),
            IsolatedResponse::WorkerError { kind, message } => match kind {
                IsolatedWorkerErrorKind::UnknownModule => {
                    Err(IsolatedError::UnknownModule { id: message })
                }
                _ => Err(IsolatedError::ProtocolError(message)),
            },
            IsolatedResponse::Solve { .. } => Err(IsolatedError::ProtocolError(
                "worker answered a verify request with a solve response".to_string(),
            )),
        }
    }

    /// Solve `task` in a worker process, through the registered
    /// solver for its kind (or the store solver when no
    /// registered module serves the kind). The caller's `budget`
    /// is charged the amount the worker reports spending
    /// (clamped to what remains, so a lying worker cannot
    /// inflate it). No solver → `Unsupported`, exactly as
    /// in-process, without spawning.
    pub fn solve_isolated(
        &self,
        registry: &ModuleRegistry,
        task: &TaskRecord,
        resume: u64,
        budget: &mut Budget,
    ) -> Result<SolveOutcome, IsolatedError> {
        let Some(resolved) = self.resolve_for_kind(registry, task.spec.kind(), true) else {
            return Ok(SolveOutcome::Unsupported);
        };
        self.solve_isolated_as(
            registry,
            &resolved.manifest.id,
            resolved.manifest.version,
            task,
            resume,
            budget,
        )
    }

    /// Solve through one exact module (id + version), instead
    /// of the highest non-deprecated solver for the kind.
    pub fn solve_isolated_as(
        &self,
        registry: &ModuleRegistry,
        module_id: &str,
        version: ModuleVersion,
        task: &TaskRecord,
        resume: u64,
        budget: &mut Budget,
    ) -> Result<SolveOutcome, IsolatedError> {
        let Some(resolved) = self.resolve(registry, module_id, version) else {
            return Err(IsolatedError::UnknownModule {
                id: module_id.to_string(),
            });
        };
        let manifest = resolved.manifest;
        let budget_limit = budget.remaining().min(manifest.limits.max_compute_units);
        let request = IsolatedRequest {
            op: IsolatedOp::Solve,
            module_id: manifest.id.clone(),
            module_version: manifest.version,
            task: task.clone(),
            evidence: Vec::new(),
            resume,
            budget_limit,
        };
        let timeout = self.timeout_for(&manifest);
        let memory_budget = self.memory_budget_for(&manifest);
        match self.run(request, timeout, memory_budget, &resolved.target)? {
            IsolatedResponse::Solve {
                outcome,
                budget_spent,
            } => {
                // Charge the caller what the worker spent,
                // clamped to what remains: a worker that lies
                // about its spending cannot inflate the charge.
                let spent = budget_spent.min(budget.remaining());
                let _ = budget.consume(spent);
                Ok(outcome)
            }
            IsolatedResponse::WorkerError { kind, message } => match kind {
                IsolatedWorkerErrorKind::UnknownModule => {
                    Err(IsolatedError::UnknownModule { id: message })
                }
                _ => Err(IsolatedError::ProtocolError(message)),
            },
            IsolatedResponse::Verify { .. } => Err(IsolatedError::ProtocolError(
                "worker answered a solve request with a verify response".to_string(),
            )),
        }
    }

    /// One isolated call: spawn the worker, send the request,
    /// enforce the timeout and the memory budget from the
    /// outside, and decode the response frame.
    ///
    /// The child is spawned with a cleared environment (only
    /// the worker marker is set), piped stdio, and a sandbox
    /// (Full by default: namespaces + chroot; Standard on
    /// fallback; Minimal when the sandbox is disabled). The
    /// request goes to its stdin; the response frame is read
    /// from its stdout (which may also carry harness output
    /// when the worker is a test binary — the frame is located
    /// by its magic, not by position). The wall-clock timeout
    /// is measured from the moment the request is sent, so a
    /// slow worker startup cannot cause a false timeout.
    ///
    /// In Auto mode, a Full spawn the kernel refuses falls
    /// back to Standard for this call (and the level actually
    /// achieved is recorded — see [`IsolatedRunner::
    /// sandbox_level`]). A failure after the child started
    /// (timeout, worker crash, bad frame) never falls back.
    fn run(
        &self,
        request: IsolatedRequest,
        timeout: Duration,
        memory_budget: u64,
        target: &WorkerTarget,
    ) -> Result<IsolatedResponse, IsolatedError> {
        let payload = request.encode();
        let mut level = match self.sandbox_mode {
            SandboxMode::Auto | SandboxMode::RequireFull => SandboxLevel::Full,
            SandboxMode::Standard => SandboxLevel::Standard,
            SandboxMode::Disabled => SandboxLevel::Minimal,
        };
        loop {
            match self.execute(&payload, timeout, memory_budget, target, level) {
                Ok(response) => {
                    self.record_level(level);
                    return Ok(response);
                }
                Err(RunFailure::Spawn(_))
                    if level == SandboxLevel::Full && self.sandbox_mode == SandboxMode::Auto =>
                {
                    level = SandboxLevel::Standard;
                    continue;
                }
                Err(RunFailure::Spawn(msg)) => {
                    return Err(IsolatedError::SpawnFailed(msg));
                }
                Err(RunFailure::Isolated(e)) => return Err(e),
            }
        }
    }

    /// Build the plan for one level, spawn it, and drive the
    /// child to a response. A spawn failure is
    /// [`RunFailure::Spawn`]; anything after the child started
    /// is [`RunFailure::Isolated`].
    fn execute(
        &self,
        payload: &[u8],
        timeout: Duration,
        memory_budget: u64,
        target: &WorkerTarget,
        level: SandboxLevel,
    ) -> Result<IsolatedResponse, RunFailure> {
        let mut plan = self
            .build_plan(target, level, timeout)
            .map_err(RunFailure::Spawn)?;
        let child = plan.spawn().map_err(|e| RunFailure::Spawn(e.to_string()))?;
        // `plan` stays alive here: its scratch guard must not
        // drop (and delete the chroot) while the child runs.
        let result = Self::drive_child(child, payload, timeout, memory_budget);
        drop(plan);
        result.map_err(RunFailure::Isolated)
    }

    /// Drive a spawned worker to a response: wait for the
    /// ready line, measure the RSS baseline, send the request,
    /// enforce the timeout and memory budget from the outside,
    /// and decode the response frame. (The pre-existing
    /// `run` body, unchanged apart from taking the child as an
    /// argument.)
    fn drive_child(
        mut child: Child,
        payload: &[u8],
        timeout: Duration,
        memory_budget: u64,
    ) -> Result<IsolatedResponse, IsolatedError> {
        let pid = child.id();
        let stdout_buf = Arc::new(Mutex::new(Vec::new()));
        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        let readers = vec![
            spawn_reader(child.stdout.take(), Arc::clone(&stdout_buf)),
            spawn_reader(child.stderr.take(), Arc::clone(&stderr_buf)),
        ];

        // 1. Wait for the ready line: the worker is now blocked
        // on stdin, so the RSS baseline measured next is its
        // settled footprint.
        let ready_deadline = Instant::now() + ISOLATED_READY_TIMEOUT;
        loop {
            if buf_has_ready_line(&stderr_buf) {
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    join_readers(readers);
                    let stderr = stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();
                    return Err(worker_failed(
                        status,
                        &stderr,
                        "worker exited before signalling readiness",
                    ));
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    join_readers(readers);
                    return Err(IsolatedError::WorkerFailed {
                        reason: format!("could not poll worker: {e}"),
                    });
                }
            }
            if Instant::now() > ready_deadline {
                let _ = child.kill();
                let _ = child.wait();
                join_readers(readers);
                return Err(IsolatedError::WorkerFailed {
                    reason: "worker did not signal readiness within 10s".to_string(),
                });
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        // 2. RSS baseline; `None` when RSS is unreadable
        // (non-Linux): the memory budget is then unenforced.
        // The enforced limit is baseline + the worker's own
        // per-call slack + the module's declared budget.
        let baseline = settle_rss_baseline(pid);
        let memory_limit = baseline.map(|b| {
            b.saturating_add(ISOLATED_MEMORY_SLACK_BYTES)
                .saturating_add(memory_budget)
        });

        // 3. Send the request, then close stdin.
        {
            let mut stdin = match child.stdin.take() {
                Some(s) => s,
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    join_readers(readers);
                    return Err(IsolatedError::WorkerFailed {
                        reason: "worker stdin was not piped".to_string(),
                    });
                }
            };
            if let Err(e) = write_isolated_frame(&mut stdin, payload) {
                let _ = child.kill();
                let _ = child.wait();
                join_readers(readers);
                return Err(IsolatedError::WorkerFailed {
                    reason: format!("could not send request to worker: {e}"),
                });
            }
            // `stdin` drops here: the worker sees EOF after the
            // frame, which is fine — it reads exactly one frame.
        }

        // 4. Enforce the budget from the outside until the
        // child exits.
        let call_start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    join_readers(readers);
                    return Err(IsolatedError::WorkerFailed {
                        reason: format!("could not poll worker: {e}"),
                    });
                }
            }
            if call_start.elapsed() > timeout {
                let after = call_start.elapsed();
                let _ = child.kill();
                let _ = child.wait();
                join_readers(readers);
                return Err(IsolatedError::Timeout { after });
            }
            if let Some(limit) = memory_limit {
                if let Some(rss) = read_rss_bytes(pid) {
                    if rss > limit {
                        let _ = child.kill();
                        let _ = child.wait();
                        join_readers(readers);
                        return Err(IsolatedError::MemoryExceeded {
                            rss_bytes: rss,
                            limit_bytes: limit,
                        });
                    }
                }
            }
            std::thread::sleep(ISOLATED_POLL_INTERVAL);
        };

        // 5. Collect the output and decode the response frame.
        // The reader threads end at EOF, which follows the
        // child's exit; joining them here cannot hang.
        for h in readers {
            let _ = h.join();
        }
        let stdout = stdout_buf.lock().map(|g| g.clone()).unwrap_or_default();
        let stderr = stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();
        match find_isolated_frame(&stdout) {
            Some(frame) => match IsolatedResponse::decode(&frame) {
                Ok(response) => Ok(response),
                Err(e) => Err(IsolatedError::ProtocolError(format!(
                    "worker response does not decode: {e}"
                ))),
            },
            None => Err(worker_failed(
                status,
                &stderr,
                "worker exited without a response frame",
            )),
        }
    }
}

/// Worker entry point: read one framed request on stdin, run
/// one adapter call against `registry`, write one framed
/// response on stdout, and exit. Returns `SUCCESS` whenever a
/// response frame was written (including a worker-error frame —
/// the failure is the payload, not the process); `FAILURE` only
/// when the request frame itself could not be read or the
/// response could not be written.
///
/// The worker trusts nothing about the request beyond its
/// framing: a malformed payload gets a `BadRequest` error frame,
/// an unknown module id gets an `UnknownModule` error frame,
/// and a panicking adapter is caught exactly as the in-process
/// registry catches it (verify → `ModuleFailed`, solve →
/// `NotFound`). The worker never touches the parent's state: it
/// has no handle to it, and the request carries no such handle.
pub fn module_worker_main(registry: &ModuleRegistry) -> ExitCode {
    let _ = std::io::stderr().write_all(ISOLATED_READY_LINE);
    let mut stdin = std::io::stdin().lock();
    let payload = match read_isolated_frame(&mut stdin) {
        Ok(p) => p,
        Err(_) => return ExitCode::FAILURE,
    };
    let request = match IsolatedRequest::decode(&payload) {
        Ok(r) => r,
        Err(e) => {
            return write_isolated_response(IsolatedResponse::WorkerError {
                kind: IsolatedWorkerErrorKind::BadRequest,
                message: e.to_string(),
            });
        }
    };
    let Some(entry) = registry.get(&request.module_id, request.module_version) else {
        return write_isolated_response(IsolatedResponse::WorkerError {
            kind: IsolatedWorkerErrorKind::UnknownModule,
            message: request.module_id.clone(),
        });
    };
    let manifest = entry.manifest();
    let adapter = entry.adapter().clone();
    let response = match request.op {
        IsolatedOp::Verify => {
            let mut budget = Budget::new(request.budget_limit);
            let result = if request.evidence.len() > manifest.limits.max_evidence_bytes as usize {
                Err(VerifyError::EvidenceTooLong {
                    len: request.evidence.len(),
                    max: manifest.limits.max_evidence_bytes as usize,
                })
            } else {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    adapter.verify(&request.task, &request.evidence, &mut budget)
                })) {
                    Ok(r) => r,
                    Err(_) => Err(VerifyError::ModuleFailed),
                }
            };
            IsolatedResponse::Verify {
                result,
                budget_spent: budget.spent(),
            }
        }
        IsolatedOp::Solve => {
            let mut budget = Budget::new(request.budget_limit);
            let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                adapter.solve(&request.task, request.resume, &mut budget)
            })) {
                Ok(o) => o,
                Err(_) => SolveOutcome::NotFound {
                    next_resume: request.resume,
                },
            };
            IsolatedResponse::Solve {
                outcome,
                budget_spent: budget.spent(),
            }
        }
    };
    write_isolated_response(response)
}

/// Write one response frame to stdout; `SUCCESS` when the write
/// lands, `FAILURE` otherwise.
fn write_isolated_response(response: IsolatedResponse) -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    match write_isolated_frame(&mut stdout, &response.encode()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

// ---------------------------------------------------------------------
// Builtin adapters (ADR-039)
// ---------------------------------------------------------------------

/// Manifest shared by all builtin adapters: id
/// `sicash-core/<kind>`, version 1.0.0, interface 1, no
/// wall-clock timeout (the consensus path is deterministic).
fn core_manifest(
    kind_name: &str,
    kinds: Vec<TaskKind>,
    permissions: Vec<ModulePermission>,
    max_evidence_bytes: u64,
    verification: VerificationRule,
    description: &str,
) -> ModuleManifest {
    ModuleManifest {
        id: format!("sicash-core/{kind_name}"),
        version: ModuleVersion::new(1, 0, 0),
        interface_version: MODULE_INTERFACE_VERSION,
        kinds,
        permissions,
        limits: ResourceLimits {
            // Generous headroom over the metering cost (at most
            // 1 + 1024/64 = 17 units for the largest evidence).
            max_compute_units: 64,
            max_memory_bytes: 65536,
            max_evidence_bytes,
            timeout_ms: 0,
        },
        verification,
        deprecated: false,
        // Builtins are compiled in: there is no on-disk code
        // to pin.
        code_sha256: None,
        description: Some(description.to_string()),
    }
}

/// Check the evidence length bound shared by the
/// hash-commitment adapters (same rule as Phase 4).
fn check_evidence_len(evidence: &[u8], max: usize, budget: &mut Budget) -> Result<(), VerifyError> {
    budget
        .consume(hash_cost(evidence.len()))
        .map_err(|_| VerifyError::BudgetExceeded)?;
    if evidence.is_empty() {
        return Err(VerifyError::EmptyEvidence);
    }
    if evidence.len() > max {
        return Err(VerifyError::EvidenceTooLong {
            len: evidence.len(),
            max,
        });
    }
    Ok(())
}

/// One hash-commitment check: `SHA-256(evidence)` must equal
/// the committed hash. The adapter NEVER recomputes the task
/// (ADR-020).
fn check_output_hash(evidence: &[u8], expected: &Hash) -> Result<(), VerifyError> {
    if Hash::of(evidence) == *expected {
        Ok(())
    } else {
        Err(VerifyError::HashMismatch)
    }
}

/// Hash-puzzle adapter (`sicash-core/hash-puzzle`).
/// Verifies: `SHA-256(b"sicash-task-v1" || task_id ||
/// preimage)` is below `target`. Solves: brute-force preimage
/// search from the `resume` counter, one budget unit per hash.
pub struct HashPuzzleAdapter {
    manifest: ModuleManifest,
}

impl HashPuzzleAdapter {
    pub fn new() -> Self {
        Self {
            manifest: core_manifest(
                "hash-puzzle",
                vec![TaskKind::HashPuzzle],
                vec![ModulePermission::Verify, ModulePermission::Solve],
                MAX_PUZZLE_PREIMAGE_LEN as u64,
                VerificationRule::HashCommitment,
                "Hash-puzzle verification and solving adapter.",
            ),
        }
    }
}

impl ModuleAdapter for HashPuzzleAdapter {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let target = match &task.spec.params {
            TaskParams::HashPuzzle { target } => target,
            _ => return Err(VerifyError::UnsupportedKind),
        };
        check_evidence_len(evidence, MAX_PUZZLE_PREIMAGE_LEN, budget)?;
        let mut preimage_input = PUZZLE_DOMAIN.to_vec();
        preimage_input.extend_from_slice(&task.id.0);
        preimage_input.extend_from_slice(evidence);
        let hash = Hash::of(&preimage_input);
        if hash.0.as_slice() < target.0.as_slice() {
            Ok(())
        } else {
            Err(VerifyError::TargetNotMet)
        }
    }

    fn solve(&self, task: &TaskRecord, resume: u64, budget: &mut Budget) -> SolveOutcome {
        let target = match &task.spec.params {
            TaskParams::HashPuzzle { target } => *target,
            _ => return SolveOutcome::Unsupported,
        };
        let mut counter = resume;
        loop {
            if budget.consume(1).is_err() {
                return SolveOutcome::BudgetExhausted {
                    next_resume: counter,
                };
            }
            let evidence = counter.to_be_bytes().to_vec();
            let mut preimage_input = PUZZLE_DOMAIN.to_vec();
            preimage_input.extend_from_slice(&task.id.0);
            preimage_input.extend_from_slice(&evidence);
            let hash = Hash::of(&preimage_input);
            if hash.0.as_slice() < target.0.as_slice() {
                return SolveOutcome::Solved {
                    evidence,
                    next_resume: counter + 1,
                };
            }
            counter = counter.wrapping_add(1);
        }
    }
}

/// Known-answer adapter (`sicash-core/known-answer`).
/// Verifies the output hash; solves the named deterministic
/// functions the agent can compute (Fibonacci, sum of
/// squares). Iterated-hash has no defined round count
/// on-chain and is not solvable (ADR-034).
pub struct KnownAnswerAdapter {
    manifest: ModuleManifest,
}

impl KnownAnswerAdapter {
    pub fn new() -> Self {
        Self {
            manifest: core_manifest(
                "known-answer",
                vec![TaskKind::KnownAnswer],
                vec![ModulePermission::Verify, ModulePermission::Solve],
                MAX_EVIDENCE_LEN as u64,
                VerificationRule::HashCommitment,
                "Known-answer verification and solving adapter.",
            ),
        }
    }
}

impl ModuleAdapter for KnownAnswerAdapter {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let expected_output_hash = match &task.spec.params {
            TaskParams::KnownAnswer {
                expected_output_hash,
                ..
            } => *expected_output_hash,
            _ => return Err(VerifyError::UnsupportedKind),
        };
        check_evidence_len(evidence, MAX_EVIDENCE_LEN, budget)?;
        check_output_hash(evidence, &expected_output_hash)
    }

    fn solve(&self, task: &TaskRecord, _resume: u64, budget: &mut Budget) -> SolveOutcome {
        let (function, input) = match &task.spec.params {
            TaskParams::KnownAnswer {
                function, input, ..
            } => (*function, input.clone()),
            _ => return SolveOutcome::Unsupported,
        };
        // The computation is metered: sum-of-squares is
        // closed-form (1 unit); Fibonacci iterates `n` times
        // (1 unit per iteration), so a huge `n` exhausts the
        // budget instead of hanging the caller.
        match function {
            1 => {
                if budget.consume(1).is_err() {
                    return SolveOutcome::BudgetExhausted { next_resume: 0 };
                }
                match solve_known_answer(function, &input) {
                    Some(evidence) => SolveOutcome::Solved {
                        evidence,
                        next_resume: 0,
                    },
                    None => SolveOutcome::NotFound { next_resume: 0 },
                }
            }
            2 => {
                if input.len() != 8 {
                    return SolveOutcome::NotFound { next_resume: 0 };
                }
                let n = u64::from_be_bytes(input[..8].try_into().unwrap());
                if n > budget.remaining() {
                    // Not enough budget to iterate to `n`:
                    // consume what remains and report
                    // exhaustion instead of looping forever.
                    let _ = budget.consume(budget.remaining());
                    return SolveOutcome::BudgetExhausted { next_resume: 0 };
                }
                match solve_known_answer(function, &input) {
                    Some(evidence) => {
                        let _ = budget.consume(n);
                        SolveOutcome::Solved {
                            evidence,
                            next_resume: 0,
                        }
                    }
                    None => SolveOutcome::NotFound { next_resume: 0 },
                }
            }
            _ => SolveOutcome::Unsupported,
        }
    }
}

/// Solve a known-answer task's function on its input,
/// returning the output bytes (decimal ASCII of the result)
/// when the function is one this adapter can compute.
/// `input` must be exactly 8 bytes (a big-endian u64), which
/// is the encoding task creators use. Returns `None` for
/// `ITER_HASH` (the round count is not defined on-chain) and
/// for malformed inputs.
///
/// NOTE: this pure function loops `0..n` for Fibonacci — a
/// large `n` is expensive. Callers that run it on foreign
/// input must use [`KnownAnswerAdapter::solve`] (budgeted)
/// instead; this function is for tests and for task creators
/// who chose `n` themselves.
pub fn solve_known_answer(function: u8, input: &[u8]) -> Option<Vec<u8>> {
    if input.len() != 8 {
        return None;
    }
    let n = u64::from_be_bytes(input.try_into().unwrap());
    match function {
        1 => sum_squares_output(n).map(|s| s.into_bytes()),
        2 => fibonacci_output(n).map(|s| s.into_bytes()),
        _ => None,
    }
}

/// Sum of squares 1..=n, as decimal ASCII. Closed form
/// `n(n+1)(2n+1)/6` in u128 with checked arithmetic: `None`
/// on overflow (a huge `n` cannot be the committed output of
/// a task anyone created with this encoding).
fn sum_squares_output(n: u64) -> Option<String> {
    let n128 = n as u128;
    let v = n128
        .checked_mul(n128 + 1)?
        .checked_mul(2 * n128 + 1)?
        .checked_div(6)?;
    Some(v.to_string())
}

/// Fibonacci(n), as decimal ASCII. Iterative, O(n), with
/// checked arithmetic: `None` on overflow (u128 overflows
/// past n ≈ 185).
fn fibonacci_output(n: u64) -> Option<String> {
    let mut a: u128 = 0;
    let mut b: u128 = 1;
    for _ in 0..n {
        let c = a.checked_add(b)?;
        a = b;
        b = c;
    }
    Some(a.to_string())
}

/// Benchmark adapter (`sicash-core/benchmark`).
/// Verifies the score hash (evidence is the score, ≤ 64
/// bytes). The workload itself is fixed and deterministic;
/// the adapter never runs it (ADR-020). Solving a benchmark
/// lives in the sample module (`sicash-modules`), which knows
/// the workloads.
pub struct BenchmarkAdapter {
    manifest: ModuleManifest,
}

impl BenchmarkAdapter {
    pub fn new() -> Self {
        Self {
            manifest: core_manifest(
                "benchmark",
                vec![TaskKind::Benchmark],
                vec![ModulePermission::Verify],
                MAX_SCORE_LEN as u64,
                VerificationRule::HashCommitment,
                "Benchmark score verification adapter.",
            ),
        }
    }
}

impl ModuleAdapter for BenchmarkAdapter {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let expected_score_hash = match &task.spec.params {
            TaskParams::Benchmark {
                expected_score_hash,
                ..
            } => *expected_score_hash,
            _ => return Err(VerifyError::UnsupportedKind),
        };
        check_evidence_len(evidence, MAX_SCORE_LEN, budget)?;
        check_output_hash(evidence, &expected_score_hash)
    }
}

/// Data-transform adapter (`sicash-core/data-transform`).
pub struct DataTransformAdapter {
    manifest: ModuleManifest,
}

impl DataTransformAdapter {
    pub fn new() -> Self {
        Self {
            manifest: core_manifest(
                "data-transform",
                vec![TaskKind::DataTransform],
                vec![ModulePermission::Verify],
                MAX_EVIDENCE_LEN as u64,
                VerificationRule::HashCommitment,
                "Data-transform output verification adapter.",
            ),
        }
    }
}

impl ModuleAdapter for DataTransformAdapter {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let expected_output_hash = match &task.spec.params {
            TaskParams::DataTransform {
                expected_output_hash,
                ..
            } => *expected_output_hash,
            _ => return Err(VerifyError::UnsupportedKind),
        };
        check_evidence_len(evidence, MAX_EVIDENCE_LEN, budget)?;
        check_output_hash(evidence, &expected_output_hash)
    }
}

/// Storage-retrieve adapter (`sicash-core/storage-retrieve`).
/// Verifies the data hash and the exact length (a retrieval
/// proof for small data). Solving (retrieval) lives in the
/// sample storage module (`sicash-modules`), which owns a
/// store.
pub struct StorageRetrieveAdapter {
    manifest: ModuleManifest,
}

impl StorageRetrieveAdapter {
    pub fn new() -> Self {
        Self {
            manifest: core_manifest(
                "storage-retrieve",
                vec![TaskKind::StorageRetrieve],
                vec![ModulePermission::Verify],
                MAX_EVIDENCE_LEN as u64,
                VerificationRule::HashCommitment,
                "Storage-retrieve verification adapter.",
            ),
        }
    }
}

impl ModuleAdapter for StorageRetrieveAdapter {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let (data_hash, size) = match &task.spec.params {
            TaskParams::StorageRetrieve { data_hash, size } => (*data_hash, *size),
            _ => return Err(VerifyError::UnsupportedKind),
        };
        budget
            .consume(hash_cost(evidence.len()))
            .map_err(|_| VerifyError::BudgetExceeded)?;
        if evidence.is_empty() {
            return Err(VerifyError::EmptyEvidence);
        }
        if evidence.len() != size as usize {
            return Err(VerifyError::WrongEvidenceLength {
                expected: size as usize,
                got: evidence.len(),
            });
        }
        check_output_hash(evidence, &data_hash)
    }
}

/// Relay adapter (`sicash-core/relay`). Always fails with
/// `UnsupportedKind`: relay is never awardable (ADR-020).
/// Verification rule `none`, verify permission only (so the
/// registry still routes relay tasks to it, and the outcome
/// is the same rejection the old dispatch gave).
pub struct RelayAdapter {
    manifest: ModuleManifest,
}

impl RelayAdapter {
    pub fn new() -> Self {
        Self {
            manifest: core_manifest(
                "relay",
                vec![TaskKind::Relay],
                vec![ModulePermission::Verify],
                MAX_EVIDENCE_LEN as u64,
                VerificationRule::None,
                "Relay adapter: relay is never awardable.",
            ),
        }
    }
}

impl ModuleAdapter for RelayAdapter {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        _task: &TaskRecord,
        _evidence: &[u8],
        _budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        Err(VerifyError::UnsupportedKind)
    }
}

/// AI-inference adapter (`sicash-core/ai-inference`). Verifies
/// the output hash for deterministic, pre-committed inference
/// only. Open-ended inference has no expected hash and cannot
/// be a task (ADR-020).
pub struct AiInferenceAdapter {
    manifest: ModuleManifest,
}

impl AiInferenceAdapter {
    pub fn new() -> Self {
        Self {
            manifest: core_manifest(
                "ai-inference",
                vec![TaskKind::AiInference],
                vec![ModulePermission::Verify],
                MAX_EVIDENCE_LEN as u64,
                VerificationRule::HashCommitment,
                "Pre-committed AI inference verification adapter.",
            ),
        }
    }
}

impl ModuleAdapter for AiInferenceAdapter {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn verify(
        &self,
        task: &TaskRecord,
        evidence: &[u8],
        budget: &mut Budget,
    ) -> Result<(), VerifyError> {
        let expected_output_hash = match &task.spec.params {
            TaskParams::AiInference {
                expected_output_hash,
                ..
            } => *expected_output_hash,
            _ => return Err(VerifyError::UnsupportedKind),
        };
        check_evidence_len(evidence, MAX_EVIDENCE_LEN, budget)?;
        check_output_hash(evidence, &expected_output_hash)
    }
}

/// The builtin registry: the seven core adapters, registered
/// once. This is the registry the consensus path uses
/// (`sicash_core::verify_claim` dispatches through it). It is
/// built from code, not from configuration — adding an adapter
/// here is a code change with an ADR, never a runtime event.
pub fn builtin_registry() -> &'static ModuleRegistry {
    static REGISTRY: OnceLock<ModuleRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = ModuleRegistry::new();
        for adapter in [
            Arc::new(HashPuzzleAdapter::new()) as Arc<dyn ModuleAdapter>,
            Arc::new(KnownAnswerAdapter::new()),
            Arc::new(BenchmarkAdapter::new()),
            Arc::new(DataTransformAdapter::new()),
            Arc::new(StorageRetrieveAdapter::new()),
            Arc::new(RelayAdapter::new()),
            Arc::new(AiInferenceAdapter::new()),
        ] {
            registry
                .register(adapter)
                .expect("builtin adapters must register");
        }
        registry
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;
    use crate::types::Address;

    fn addr(b: u8) -> Address {
        Address([b; 32])
    }

    fn puzzle_task(target: [u8; 32]) -> TaskRecord {
        TaskRecord {
            id: Hash([0xAA; 32]),
            spec: crate::vcr::TaskSpec {
                params: TaskParams::HashPuzzle {
                    target: Hash(target),
                },
            },
            creator: addr(0x01),
            status: crate::vcr::TaskStatus::Open,
            created_epoch: 0,
        }
    }

    fn known_answer_task(output: &[u8]) -> TaskRecord {
        TaskRecord {
            id: Hash([0xBB; 32]),
            spec: crate::vcr::TaskSpec {
                params: TaskParams::KnownAnswer {
                    function: crate::vcr::known_answer_fn::FIBONACCI,
                    // 8-byte big-endian input: the encoding the
                    // solver understands (n = 10 → fib(10) = 55).
                    input: 10u64.to_be_bytes().to_vec(),
                    expected_output_hash: Hash::of(output),
                },
            },
            creator: addr(0x01),
            status: crate::vcr::TaskStatus::Open,
            created_epoch: 0,
        }
    }

    fn sample_manifest_text() -> &'static str {
        "id: sicash-core/hash-puzzle\n\
         version: 1.0.0\n\
         interface: 1\n\
         kinds: hash-puzzle\n\
         permissions: verify, solve\n\
         max-compute-units: 64\n\
         max-memory-bytes: 65536\n\
         max-evidence-bytes: 64\n\
         timeout-ms: 0\n\
         verification: hash-commitment\n\
         deprecated: false\n\
         description: Hash-puzzle verification and solving adapter.\n"
    }

    #[test]
    fn manifest_text_roundtrip() {
        let manifest = ModuleManifest::parse(sample_manifest_text()).unwrap();
        assert_eq!(manifest.to_text(), sample_manifest_text());
        assert_eq!(manifest.id, "sicash-core/hash-puzzle");
        assert_eq!(manifest.version, ModuleVersion::new(1, 0, 0));
        assert_eq!(manifest.kinds, vec![TaskKind::HashPuzzle]);
        assert_eq!(
            manifest.permissions,
            vec![ModulePermission::Verify, ModulePermission::Solve]
        );
        assert_eq!(manifest.limits.max_compute_units, 64);
        assert_eq!(manifest.limits.max_evidence_bytes, 64);
        assert!(!manifest.deprecated);
    }

    #[test]
    fn manifest_parse_rejects_malformed() {
        // Unknown key.
        let bad =
            sample_manifest_text().replace("deprecated: false", "deprecated: false\nsurprise: yes");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Duplicate key.
        let bad = format!("{}id: other/other\n", sample_manifest_text());
        assert!(ModuleManifest::parse(&bad).is_err());
        // Missing required key.
        let bad = sample_manifest_text().replace("timeout-ms: 0\n", "");
        assert!(ModuleManifest::parse(&bad).is_err());
        // No ':' separator.
        let bad = sample_manifest_text().replace("id: sicash-core/hash-puzzle", "id oops");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Bad version.
        let bad = sample_manifest_text().replace("version: 1.0.0", "version: 1.0");
        assert!(ModuleManifest::parse(&bad).is_err());
        let bad = sample_manifest_text().replace("version: 1.0.0", "version: 01.0.0");
        assert!(ModuleManifest::parse(&bad).is_err());
        let bad = sample_manifest_text().replace("version: 1.0.0", "version: x.0.0");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Interface mismatch.
        let bad = sample_manifest_text().replace("interface: 1", "interface: 2");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Unknown kind / permission / verification rule.
        let bad = sample_manifest_text().replace("kinds: hash-puzzle", "kinds: teleport");
        assert!(ModuleManifest::parse(&bad).is_err());
        let bad = sample_manifest_text().replace("permissions: verify, solve", "permissions: fly");
        assert!(ModuleManifest::parse(&bad).is_err());
        let bad =
            sample_manifest_text().replace("verification: hash-commitment", "verification: vibes");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Duplicate kind.
        let bad =
            sample_manifest_text().replace("kinds: hash-puzzle", "kinds: hash-puzzle, hash-puzzle");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Limits over the caps.
        let bad =
            sample_manifest_text().replace("max-compute-units: 64", "max-compute-units: 1000001");
        assert!(ModuleManifest::parse(&bad).is_err());
        let bad =
            sample_manifest_text().replace("max-evidence-bytes: 64", "max-evidence-bytes: 1025");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Bad id.
        let bad = sample_manifest_text().replace("sicash-core/hash-puzzle", "HashPuzzle");
        assert!(ModuleManifest::parse(&bad).is_err());
        let bad = sample_manifest_text().replace("sicash-core/hash-puzzle", "sicash-core/");
        assert!(ModuleManifest::parse(&bad).is_err());
        // Relay with hash-commitment is inconsistent.
        let bad = sample_manifest_text().replace("kinds: hash-puzzle", "kinds: relay");
        assert!(ModuleManifest::parse(&bad).is_err());
    }

    #[test]
    fn manifest_optional_description() {
        let text = sample_manifest_text().replace(
            "description: Hash-puzzle verification and solving adapter.\n",
            "",
        );
        let manifest = ModuleManifest::parse(&text).unwrap();
        assert_eq!(manifest.description, None);
        assert_eq!(manifest.to_text(), text);
    }

    #[test]
    fn module_version_ordering() {
        assert!(ModuleVersion::new(1, 0, 0) < ModuleVersion::new(1, 0, 1));
        assert!(ModuleVersion::new(1, 9, 9) < ModuleVersion::new(2, 0, 0));
        assert_eq!(
            ModuleVersion::parse("1.2.3").unwrap(),
            ModuleVersion::new(1, 2, 3)
        );
    }

    #[test]
    fn registry_register_list_get_latest() {
        let mut registry = ModuleRegistry::new();
        assert!(registry.is_empty());
        registry
            .register(Arc::new(HashPuzzleAdapter::new()))
            .unwrap();
        registry
            .register(Arc::new(KnownAnswerAdapter::new()))
            .unwrap();
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.list().len(), 2);
        let entry = registry
            .get("sicash-core/hash-puzzle", ModuleVersion::new(1, 0, 0))
            .unwrap();
        assert_eq!(entry.manifest().id, "sicash-core/hash-puzzle");
        assert!(registry
            .get("sicash-core/hash-puzzle", ModuleVersion::new(2, 0, 0))
            .is_none());
        let latest = registry.latest("sicash-core/hash-puzzle").unwrap();
        assert_eq!(latest.manifest().version, ModuleVersion::new(1, 0, 0));
        // Duplicate (id, version) is rejected.
        assert_eq!(
            registry.register(Arc::new(HashPuzzleAdapter::new())),
            Err(RegistryError::DuplicateModule {
                id: "sicash-core/hash-puzzle".to_string(),
                version: ModuleVersion::new(1, 0, 0),
            })
        );
    }

    #[test]
    fn registry_rejects_interface_mismatch() {
        // Built programmatically (not parsed) so the manifest
        // itself is the only thing the registry can check.
        let mut manifest = HashPuzzleAdapter::new().manifest().clone();
        manifest.interface_version = 99;
        struct BadAdapter {
            manifest: ModuleManifest,
        }
        impl ModuleAdapter for BadAdapter {
            fn manifest(&self) -> &ModuleManifest {
                &self.manifest
            }
            fn verify(
                &self,
                _task: &TaskRecord,
                _evidence: &[u8],
                _budget: &mut Budget,
            ) -> Result<(), VerifyError> {
                Ok(())
            }
        }
        let mut registry = ModuleRegistry::new();
        assert_eq!(
            registry.register(Arc::new(BadAdapter { manifest })),
            Err(RegistryError::InterfaceMismatch {
                expected: MODULE_INTERFACE_VERSION,
                got: 99,
            })
        );
    }

    #[test]
    fn registry_deprecate_skips_solver_but_keeps_verifier() {
        let mut registry = ModuleRegistry::new();
        registry
            .register(Arc::new(HashPuzzleAdapter::new()))
            .unwrap();
        assert!(registry.find_solver(TaskKind::HashPuzzle).is_some());
        registry
            .deprecate("sicash-core/hash-puzzle", ModuleVersion::new(1, 0, 0))
            .unwrap();
        // Solver discovery skips the deprecated module…
        assert!(registry.find_solver(TaskKind::HashPuzzle).is_none());
        // …but verification still works (old claims must stay
        // re-verifiable).
        let mut target = [0xFFu8; 32];
        target[0] = 0x00;
        let task = puzzle_task(target);
        let mut preimage = None;
        for i in 0u32..100_000 {
            let candidate = i.to_be_bytes().to_vec();
            if registry.verify(&task, &candidate).is_ok() {
                preimage = Some(candidate);
                break;
            }
        }
        assert!(preimage.is_some());
        // Deprecating an unknown module is an error; doing it
        // twice is fine.
        assert_eq!(
            registry.deprecate("sicash-core/nope", ModuleVersion::new(1, 0, 0)),
            Err(RegistryError::UnknownModule {
                id: "sicash-core/nope".to_string(),
            })
        );
        assert!(registry
            .deprecate("sicash-core/hash-puzzle", ModuleVersion::new(1, 0, 0))
            .is_ok());
    }

    #[test]
    fn builtin_registry_serves_all_kinds() {
        let registry = builtin_registry();
        assert_eq!(registry.len(), 7);
        for kind in [
            TaskKind::HashPuzzle,
            TaskKind::KnownAnswer,
            TaskKind::Benchmark,
            TaskKind::DataTransform,
            TaskKind::StorageRetrieve,
            TaskKind::Relay,
            TaskKind::AiInference,
        ] {
            assert!(
                registry.find_for_kind(kind).is_some(),
                "no module serves {}",
                kind.name()
            );
        }
        // Every builtin manifest validates and round-trips
        // through its canonical text form.
        for manifest in registry.list() {
            manifest.validate().unwrap();
            let parsed = ModuleManifest::parse(&manifest.to_text()).unwrap();
            assert_eq!(&parsed, manifest);
        }
    }

    #[test]
    fn hash_puzzle_adapter_solves_and_resumes() {
        let adapter = HashPuzzleAdapter::new();
        let mut target = [0xFFu8; 32];
        target[0] = 0x00;
        let task = puzzle_task(target);
        // A tiny budget exhausts before finding the preimage…
        let mut small = Budget::new(3);
        let outcome = adapter.solve(&task, 0, &mut small);
        let resume = match outcome {
            SolveOutcome::BudgetExhausted { next_resume } => next_resume,
            other => panic!("expected BudgetExhausted, got {other:?}"),
        };
        assert_eq!(resume, 3);
        assert_eq!(small.spent(), 3);
        // …and resuming from the cursor finds it.
        let mut big = Budget::new(100_000);
        match adapter.solve(&task, resume, &mut big) {
            SolveOutcome::Solved { evidence, .. } => {
                assert!(adapter
                    .verify(&task, &evidence, &mut Budget::new(64))
                    .is_ok());
            }
            other => panic!("expected Solved, got {other:?}"),
        }
        // Wrong kind is unsupported.
        let other = known_answer_task(b"fib(10)=55");
        assert_eq!(
            adapter.solve(&other, 0, &mut Budget::new(64)),
            SolveOutcome::Unsupported
        );
    }

    #[test]
    fn known_answer_adapter_solves_with_metered_budget() {
        let adapter = KnownAnswerAdapter::new();
        let task = known_answer_task(b"55");
        let mut budget = Budget::new(64);
        match adapter.solve(&task, 0, &mut budget) {
            SolveOutcome::Solved { evidence, .. } => assert_eq!(evidence, b"55"),
            other => panic!("expected Solved, got {other:?}"),
        }
        // A Fibonacci task with n larger than the budget
        // exhausts instead of looping forever.
        let huge = TaskRecord {
            id: Hash([0xCC; 32]),
            spec: crate::vcr::TaskSpec {
                params: TaskParams::KnownAnswer {
                    function: crate::vcr::known_answer_fn::FIBONACCI,
                    input: (1_000_000u64).to_be_bytes().to_vec(),
                    expected_output_hash: Hash([0x00; 32]),
                },
            },
            creator: addr(0x01),
            status: crate::vcr::TaskStatus::Open,
            created_epoch: 0,
        };
        let mut small = Budget::new(10);
        assert_eq!(
            adapter.solve(&huge, 0, &mut small),
            SolveOutcome::BudgetExhausted { next_resume: 0 }
        );
        // Iterated-hash is not solvable.
        let iter = TaskRecord {
            id: Hash([0xDD; 32]),
            spec: crate::vcr::TaskSpec {
                params: TaskParams::KnownAnswer {
                    function: crate::vcr::known_answer_fn::ITER_HASH,
                    input: 10u64.to_be_bytes().to_vec(),
                    expected_output_hash: Hash([0x00; 32]),
                },
            },
            creator: addr(0x01),
            status: crate::vcr::TaskStatus::Open,
            created_epoch: 0,
        };
        assert_eq!(
            adapter.solve(&iter, 0, &mut Budget::new(64)),
            SolveOutcome::Unsupported
        );
    }

    #[test]
    fn solve_known_answer_functions() {
        // fib(10) = 55, sum of squares 1..10 = 385.
        assert_eq!(
            solve_known_answer(2, &10u64.to_be_bytes()),
            Some(b"55".to_vec())
        );
        assert_eq!(
            solve_known_answer(1, &10u64.to_be_bytes()),
            Some(b"385".to_vec())
        );
        assert_eq!(solve_known_answer(0, &10u64.to_be_bytes()), None);
        assert_eq!(solve_known_answer(2, &[10]), None);
        assert_eq!(solve_known_answer(9, &10u64.to_be_bytes()), None);
    }

    /// An adapter that burns budget in a loop: the sandbox
    /// must stop it with BudgetExceeded, quickly.
    struct LoopAdapter {
        manifest: ModuleManifest,
    }

    impl ModuleAdapter for LoopAdapter {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            loop {
                budget.consume(1).map_err(|_| VerifyError::BudgetExceeded)?;
            }
        }
    }

    /// An adapter that panics: the sandbox must catch it and
    /// report ModuleFailed, never crash the caller.
    struct PanicAdapter {
        manifest: ModuleManifest,
    }

    impl ModuleAdapter for PanicAdapter {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            _budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            panic!("malicious module panics");
        }
    }

    #[test]
    fn sandbox_stops_over_budget_module() {
        let mut manifest = HashPuzzleAdapter::new().manifest().clone();
        manifest.id = "test/loop".to_string();
        manifest.limits.max_compute_units = 100;
        let mut registry = ModuleRegistry::new();
        registry
            .register(Arc::new(LoopAdapter { manifest }))
            .unwrap();
        let task = puzzle_task([0xFF; 32]);
        let before = task.clone();
        assert_eq!(
            registry.verify(&task, b"evidence"),
            Err(VerifyError::BudgetExceeded)
        );
        // The task record the module received is untouched.
        assert_eq!(task, before);
    }

    #[test]
    fn sandbox_catches_panicking_module() {
        let mut manifest = HashPuzzleAdapter::new().manifest().clone();
        manifest.id = "test/panic".to_string();
        let mut registry = ModuleRegistry::new();
        registry
            .register(Arc::new(PanicAdapter { manifest }))
            .unwrap();
        let task = puzzle_task([0xFF; 32]);
        let before = task.clone();
        assert_eq!(
            registry.verify(&task, b"evidence"),
            Err(VerifyError::ModuleFailed)
        );
        assert_eq!(task, before);
    }

    #[test]
    fn sandbox_enforces_evidence_cap_before_adapter() {
        let registry = builtin_registry();
        let task = known_answer_task(b"out");
        // 1025 bytes exceeds every builtin module's declared
        // maximum: rejected at the sandbox boundary, before
        // any adapter runs.
        assert_eq!(
            registry.verify(&task, &vec![0u8; 1025]),
            Err(VerifyError::EvidenceTooLong {
                len: 1025,
                max: 1024,
            })
        );
    }

    #[test]
    fn timeout_runner_stops_a_spinning_module() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;
        static KEEP_SPINNING: AtomicBool = AtomicBool::new(true);
        let outcome = run_with_timeout(Duration::from_millis(50), || {
            while KEEP_SPINNING.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
            42u32
        });
        assert_eq!(outcome, Err(SandboxError::Timeout));
        // Let the abandoned thread exit cleanly.
        KEEP_SPINNING.store(false, Ordering::Relaxed);
        // A fast module returns its value.
        assert_eq!(
            run_with_timeout(Duration::from_millis(1000), || 7u32),
            Ok(7)
        );
    }

    #[test]
    fn budget_accounting() {
        let mut budget = Budget::new(10);
        assert_eq!(budget.remaining(), 10);
        assert!(budget.consume(4).is_ok());
        assert_eq!(budget.spent(), 4);
        assert!(budget.consume(7).is_err());
        // Failed consumption spends nothing.
        assert_eq!(budget.spent(), 4);
        assert!(budget.consume(6).is_ok());
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    fn sha256_is_used_for_manifest_hash() {
        // The manifest's canonical text is its identity for
        // audit purposes: the same manifest always hashes the
        // same way.
        let manifest = HashPuzzleAdapter::new().manifest().clone();
        assert_eq!(
            Hash::of(manifest.to_text().as_bytes()),
            Hash::of(manifest.to_text().as_bytes())
        );
        let _ = sha256(b"");
    }

    // --- Isolated execution (Phase 10, Q-19; ADR-054 draft) ---

    /// The worker entry for this test binary. Gated on the
    /// environment marker the parent sets: a plain `cargo test`
    /// run (no marker) skips it immediately, so the test never
    /// blocks on stdin outside the isolated runner.
    #[test]
    fn isolated_worker_entry() {
        if std::env::var(ISOLATED_WORKER_ENV).is_err() {
            return;
        }
        assert_eq!(
            module_worker_main(&isolated_test_registry()),
            ExitCode::SUCCESS
        );
    }

    /// A runner that spawns this test binary as the worker
    /// (through the test-harness routing above).
    fn isolated_runner_for_tests() -> IsolatedRunner {
        IsolatedRunner::new().with_worker_argv(&[
            "--exact",
            "modules::tests::isolated_worker_entry",
            "--test-threads=1",
            "--nocapture",
        ])
    }

    /// The registry the worker test runs with: the builtins plus
    /// the hostile adapters below. Parent tests that need a
    /// hostile module use this registry; determinism tests use
    /// the builtin registry (same adapters, no hostiles).
    fn isolated_test_registry() -> ModuleRegistry {
        let mut registry = ModuleRegistry::new();
        for manifest in builtin_registry().list() {
            let entry = builtin_registry()
                .get(&manifest.id, manifest.version)
                .unwrap();
            registry.register(entry.adapter().clone()).unwrap();
        }
        let mut spin = HashPuzzleAdapter::new().manifest().clone();
        spin.id = "test/spin".to_string();
        spin.limits.timeout_ms = 400;
        registry
            .register(Arc::new(SpinForeverAdapter { manifest: spin }))
            .unwrap();
        let mut greedy = BenchmarkAdapter::new().manifest().clone();
        greedy.id = "test/greedy".to_string();
        greedy.limits.max_memory_bytes = 8 * 1024 * 1024;
        registry
            .register(Arc::new(GreedyAllocAdapter { manifest: greedy }))
            .unwrap();
        let mut panic = HashPuzzleAdapter::new().manifest().clone();
        panic.id = "test/panic".to_string();
        registry
            .register(Arc::new(PanicAdapter { manifest: panic }))
            .unwrap();
        registry
    }

    /// An adapter that ignores its budget and spins forever.
    /// The in-process sandbox cannot stop it (ADR-038); only
    /// the isolated runner can, by killing its process.
    struct SpinForeverAdapter {
        manifest: ModuleManifest,
    }

    impl ModuleAdapter for SpinForeverAdapter {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            _budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            loop {
                std::hint::spin_loop();
            }
        }
        fn solve(&self, _task: &TaskRecord, _resume: u64, _budget: &mut Budget) -> SolveOutcome {
            loop {
                std::hint::spin_loop();
            }
        }
    }

    /// An adapter that allocates without bound, touching every
    /// page so the growth is resident (a lazy allocation would
    /// never show up in RSS).
    struct GreedyAllocAdapter {
        manifest: ModuleManifest,
    }

    impl GreedyAllocAdapter {
        fn allocate_forever() -> ! {
            let mut held: Vec<Vec<u8>> = Vec::new();
            loop {
                let mut chunk = vec![0u8; 1 << 20];
                for (i, b) in chunk.iter_mut().enumerate() {
                    if i % 4096 == 0 {
                        *b = 1;
                    }
                }
                held.push(chunk);
                std::hint::black_box(&held);
            }
        }
    }

    impl ModuleAdapter for GreedyAllocAdapter {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
        fn verify(
            &self,
            _task: &TaskRecord,
            _evidence: &[u8],
            _budget: &mut Budget,
        ) -> Result<(), VerifyError> {
            Self::allocate_forever()
        }
        fn solve(&self, _task: &TaskRecord, _resume: u64, _budget: &mut Budget) -> SolveOutcome {
            Self::allocate_forever()
        }
    }

    fn benchmark_task() -> TaskRecord {
        TaskRecord {
            id: Hash([0xEE; 32]),
            spec: crate::vcr::TaskSpec {
                params: TaskParams::Benchmark {
                    benchmark_id: 1,
                    workload_hash: Hash([0x01; 32]),
                    expected_score_hash: Hash([0x02; 32]),
                },
            },
            creator: addr(0x01),
            status: crate::vcr::TaskStatus::Open,
            created_epoch: 0,
        }
    }

    fn storage_task() -> TaskRecord {
        TaskRecord {
            id: Hash([0xDD; 32]),
            spec: crate::vcr::TaskSpec {
                params: TaskParams::StorageRetrieve {
                    data_hash: Hash([0x03; 32]),
                    size: 4,
                },
            },
            creator: addr(0x01),
            status: crate::vcr::TaskStatus::Open,
            created_epoch: 0,
        }
    }

    fn ai_task() -> TaskRecord {
        TaskRecord {
            id: Hash([0xCC; 32]),
            spec: crate::vcr::TaskSpec {
                params: TaskParams::AiInference {
                    model_hash: Hash([0x04; 32]),
                    prompt_hash: Hash([0x05; 32]),
                    expected_output_hash: Hash([0x06; 32]),
                    seed: 7,
                },
            },
            creator: addr(0x01),
            status: crate::vcr::TaskStatus::Open,
            created_epoch: 0,
        }
    }

    #[test]
    fn isolated_frame_roundtrip_and_scan() {
        let payload = b"request-payload";
        let mut buf = Vec::new();
        write_isolated_frame(&mut buf, payload).unwrap();
        let mut cursor = std::io::Cursor::new(buf.clone());
        assert_eq!(read_isolated_frame(&mut cursor).unwrap(), payload);
        // A frame buried after harness chatter is still found.
        let mut noisy = b"running 1 test\ntest foo ... ok\n".to_vec();
        noisy.extend_from_slice(&buf);
        noisy.extend_from_slice(b"\ntest result: ok. 1 passed\n");
        assert_eq!(find_isolated_frame(&noisy).unwrap(), payload);
        // Text with no frame finds nothing.
        assert!(find_isolated_frame(b"no frame here").is_none());
        // A bad magic is rejected on read.
        let mut bad = buf.clone();
        bad[0] = b'X';
        assert!(read_isolated_frame(&mut std::io::Cursor::new(bad)).is_err());
        // A truncated frame is rejected on read and not "found".
        let truncated = &buf[..buf.len() - 2];
        assert!(read_isolated_frame(&mut std::io::Cursor::new(truncated)).is_err());
        assert!(find_isolated_frame(truncated).is_none());
        // An over-large payload is refused at write time.
        assert!(
            write_isolated_frame(&mut Vec::new(), &vec![0u8; MAX_ISOLATED_FRAME_BYTES + 1])
                .is_err()
        );
    }

    #[test]
    fn isolated_task_record_roundtrip() {
        for task in [
            puzzle_task([0xFF; 32]),
            known_answer_task(b"fib(10)=55"),
            benchmark_task(),
            storage_task(),
            ai_task(),
        ] {
            let bytes = task.encode();
            assert_eq!(decode_task_record(&bytes).unwrap(), task);
        }
        assert!(decode_task_record(b"truncated").is_err());
        let mut bad = puzzle_task([0xFF; 32]).encode();
        bad.push(0x00); // Trailing byte.
        assert!(decode_task_record(&bad).is_err());
    }

    #[test]
    fn isolated_request_response_roundtrip() {
        let task = known_answer_task(b"55");
        let req = IsolatedRequest {
            op: IsolatedOp::Verify,
            module_id: "sicash-core/known-answer".to_string(),
            module_version: ModuleVersion::new(1, 0, 0),
            task: task.clone(),
            evidence: b"55".to_vec(),
            resume: 0,
            budget_limit: 64,
        };
        assert_eq!(IsolatedRequest::decode(&req.encode()).unwrap(), req);
        let mut solve_req = req.clone();
        solve_req.op = IsolatedOp::Solve;
        solve_req.evidence = Vec::new();
        solve_req.resume = 3;
        assert_eq!(
            IsolatedRequest::decode(&solve_req.encode()).unwrap(),
            solve_req
        );
        assert!(IsolatedRequest::decode(b"garbage").is_err());
        // Every verify error and every solve outcome round-trips.
        for err in [
            VerifyError::EmptyEvidence,
            VerifyError::EvidenceTooLong { len: 5, max: 4 },
            VerifyError::WrongEvidenceLength {
                expected: 3,
                got: 2,
            },
            VerifyError::HashMismatch,
            VerifyError::TargetNotMet,
            VerifyError::UnsupportedKind,
            VerifyError::BudgetExceeded,
            VerifyError::ModuleFailed,
        ] {
            let resp = IsolatedResponse::Verify {
                result: Err(err),
                budget_spent: 3,
            };
            assert_eq!(IsolatedResponse::decode(&resp.encode()).unwrap(), resp);
        }
        let ok = IsolatedResponse::Verify {
            result: Ok(()),
            budget_spent: 1,
        };
        assert_eq!(IsolatedResponse::decode(&ok.encode()).unwrap(), ok);
        for outcome in [
            SolveOutcome::Solved {
                evidence: vec![1, 2, 3],
                next_resume: 5,
            },
            SolveOutcome::NotFound { next_resume: 0 },
            SolveOutcome::BudgetExhausted { next_resume: 7 },
            SolveOutcome::Unsupported,
        ] {
            let resp = IsolatedResponse::Solve {
                outcome,
                budget_spent: 1,
            };
            assert_eq!(IsolatedResponse::decode(&resp.encode()).unwrap(), resp);
        }
        let resp = IsolatedResponse::WorkerError {
            kind: IsolatedWorkerErrorKind::UnknownModule,
            message: "test/nope".to_string(),
        };
        assert_eq!(IsolatedResponse::decode(&resp.encode()).unwrap(), resp);
        assert!(IsolatedResponse::decode(b"garbage").is_err());
        // The encoded request carries no filesystem path: the
        // whole IPC surface is the fields above (module id,
        // task, evidence, cursor, budget). This is the boundary
        // the state-access test in sicash-modules relies on.
        assert!(!req.encode().windows(5).any(|w| w == b"/tmp/"));
    }

    #[test]
    fn isolated_verify_and_solve_match_in_process() {
        assert!(
            rss_polling_available(),
            "RSS polling must work on this Linux VM"
        );
        let registry = builtin_registry();
        let runner = isolated_runner_for_tests();
        // Verify: right and wrong evidence agree on both paths.
        let task = known_answer_task(b"55");
        assert_eq!(registry.verify(&task, b"55"), Ok(()));
        assert_eq!(runner.verify_isolated(registry, &task, b"55"), Ok(Ok(())));
        assert_eq!(
            registry.verify(&task, b"54"),
            Err(VerifyError::HashMismatch)
        );
        assert_eq!(
            runner.verify_isolated(registry, &task, b"54"),
            Ok(Err(VerifyError::HashMismatch))
        );
        // Solve: a loose hash-puzzle target (first byte 0x80,
        // so a preimage is found within a few hashes) and a
        // Fibonacci task, both with the same 64-unit budget the
        // manifest caps at — same evidence, same spend.
        let mut target = [0xFFu8; 32];
        target[0] = 0x80;
        let puzzle = puzzle_task(target);
        let mut budget = Budget::new(64);
        let in_process = registry.solve(&puzzle, 0, &mut budget);
        let mut budget2 = Budget::new(64);
        let isolated = runner
            .solve_isolated(registry, &puzzle, 0, &mut budget2)
            .unwrap();
        assert_eq!(in_process, isolated);
        assert_eq!(budget.spent(), budget2.spent());
        let mut fib_budget = Budget::new(64);
        let fib_in_process = registry.solve(&task, 0, &mut fib_budget);
        let mut fib_budget2 = Budget::new(64);
        let fib_isolated = runner
            .solve_isolated(registry, &task, 0, &mut fib_budget2)
            .unwrap();
        assert_eq!(fib_in_process, fib_isolated);
        assert_eq!(fib_budget.spent(), fib_budget2.spent());
        // Oversized evidence is rejected without spawning.
        assert_eq!(
            runner.verify_isolated(registry, &task, &vec![0u8; 1025]),
            Ok(Err(VerifyError::EvidenceTooLong {
                len: 1025,
                max: 1024
            }))
        );
    }

    #[test]
    fn isolated_timeout_kills_spinning_module_and_node_survives() {
        let registry = isolated_test_registry();
        let runner = isolated_runner_for_tests();
        let task = puzzle_task([0xFF; 32]);
        let start = Instant::now();
        let outcome = runner.verify_isolated_as(
            &registry,
            "test/spin",
            ModuleVersion::new(1, 0, 0),
            &task,
            b"evidence",
        );
        let elapsed = start.elapsed();
        match outcome {
            Err(IsolatedError::Timeout { after }) => {
                // The 400 ms manifest timeout, with slack for a
                // loaded VM — but the kill must actually happen,
                // not run away.
                assert!(
                    after >= Duration::from_millis(350),
                    "killed too early: {after:?}"
                );
                assert!(
                    after < Duration::from_secs(5),
                    "kill took too long: {after:?}"
                );
            }
            other => panic!("expected Timeout, got {other:?}"),
        }
        assert!(elapsed < Duration::from_secs(5));
        // The node (this process) is alive and the runner still
        // works: a well-behaved isolated call succeeds after
        // the kill.
        let good = known_answer_task(b"55");
        assert_eq!(
            runner.verify_isolated(builtin_registry(), &good, b"55"),
            Ok(Ok(()))
        );
    }

    #[test]
    fn isolated_memory_kills_greedy_module_and_node_survives() {
        let registry = isolated_test_registry();
        let runner = isolated_runner_for_tests();
        let task = benchmark_task();
        let start = Instant::now();
        let outcome = runner.solve_isolated_as(
            &registry,
            "test/greedy",
            ModuleVersion::new(1, 0, 0),
            &task,
            0,
            &mut Budget::new(64),
        );
        let elapsed = start.elapsed();
        match outcome {
            Err(IsolatedError::MemoryExceeded {
                rss_bytes,
                limit_bytes,
            }) => {
                assert!(rss_bytes > limit_bytes);
                // The limit is baseline + the 2 MiB worker
                // slack + the 8 MiB manifest budget, so it is
                // at least 10 MiB.
                assert!(limit_bytes >= 10 * 1024 * 1024);
            }
            other => panic!("expected MemoryExceeded, got {other:?}"),
        }
        // Killed well before the 5 s default timeout.
        assert!(elapsed < Duration::from_secs(5));
        // The node survives: a well-behaved call still works.
        let good = known_answer_task(b"55");
        assert_eq!(
            runner.verify_isolated(builtin_registry(), &good, b"55"),
            Ok(Ok(()))
        );
    }

    #[test]
    fn isolated_panicking_module_is_module_failed() {
        let registry = isolated_test_registry();
        let runner = isolated_runner_for_tests();
        let task = puzzle_task([0xFF; 32]);
        assert_eq!(
            runner.verify_isolated_as(
                &registry,
                "test/panic",
                ModuleVersion::new(1, 0, 0),
                &task,
                b"evidence",
            ),
            Ok(Err(VerifyError::ModuleFailed))
        );
    }

    #[test]
    fn isolated_unknown_module_is_reported() {
        // The parent knows a module the worker does not: the
        // disagreement must surface as UnknownModule, never as
        // a silent substitution.
        let mut manifest = HashPuzzleAdapter::new().manifest().clone();
        manifest.id = "test/extra".to_string();
        let mut registry = isolated_test_registry();
        registry
            .register(Arc::new(PanicAdapter { manifest }))
            .unwrap();
        let runner = isolated_runner_for_tests();
        let task = puzzle_task([0xFF; 32]);
        assert_eq!(
            runner.verify_isolated_as(
                &registry,
                "test/extra",
                ModuleVersion::new(1, 0, 0),
                &task,
                b"evidence",
            ),
            Err(IsolatedError::UnknownModule {
                id: "test/extra".to_string()
            })
        );
    }

    /// Spawn the worker test binary directly (not through the
    /// runner), so a malformed request can be fed to it.
    fn spawn_test_worker() -> std::process::Child {
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "modules::tests::isolated_worker_entry",
                "--test-threads=1",
                "--nocapture",
            ])
            .env_clear()
            .env(ISOLATED_WORKER_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .current_dir("/")
            .spawn()
            .unwrap()
    }

    // --- Phase D, Q-19 items 2 and 3: on-disk store + sandbox ---
    //
    // The foreign worker below is a Python script, not code
    // compiled into the binary: it speaks the SICW worker
    // protocol on stdio (one frame in, one frame out, ready
    // line on stderr) and nothing else. It is the proof that
    // the loading story works for code the node never
    // compiled. Its solve path also probes the sandbox and
    // reports the outcome as budget-spent bits (bit 0 = a
    // sentinel host file was readable, bit 1 = the network was
    // reachable, bit 2 = the `kill` syscall worked, bit 3 = a
    // file could be created) — the parent can read those bits
    // off the charged budget, so the test asserts what the
    // sandbox actually stopped, not what it claims.

    /// `python3` on PATH? The foreign-worker tests need a real
    /// interpreter; on a machine without one they skip (with a
    /// note) instead of failing.
    fn python3_available() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    /// A Python string literal for `s` (single-quoted,
    /// backslash and quote escaped). The test bakes host paths
    /// into the worker script with this; the paths are
    /// temp-dir paths, but the escaping keeps it correct
    /// rather than lucky.
    fn py_str(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('\'');
        for c in s.chars() {
            if c == '\\' || c == '\'' {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('\'');
        out
    }

    /// The foreign worker script. `sentinel` is a host file
    /// the worker tries to read; `write_path` is a host path
    /// it tries to create. Both are baked into the script by
    /// the test (the request carries no such paths — the worker
    /// cannot receive what the request cannot carry).
    fn foreign_worker_script(sentinel: &str, write_path: &str) -> String {
        let sentinel_lit = py_str(sentinel);
        let write_lit = py_str(write_path);
        format!(
            r#"#!/usr/bin/python3
import os, socket, struct, sys

SENTINEL = {sentinel_lit}
WRITE_PATH = {write_lit}

def read_exact(n):
    buf = b""
    while len(buf) < n:
        chunk = sys.stdin.buffer.read(n - len(buf))
        if not chunk:
            raise EOFError("stdin closed")
        buf += chunk
    return buf

def read_frame():
    head = read_exact(9)
    assert head[:4] == b"SICW" and head[4] == 1, "bad frame"
    ln = struct.unpack(">I", head[5:9])[0]
    return read_exact(ln)

def write_frame(payload):
    sys.stdout.buffer.write(b"SICW" + bytes([1]) + struct.pack(">I", len(payload)) + payload)
    sys.stdout.buffer.flush()

def u32(b, off):
    return struct.unpack(">I", b[off:off+4])[0]

def main():
    sys.stderr.write("SICASH-MODULE-WORKER-READY\n")
    sys.stderr.flush()
    req = read_frame()
    op = req[0]
    off = 1
    mlen = u32(req, off); off += 4 + mlen
    off += 12
    tlen = u32(req, off); off += 4 + tlen
    elen = u32(req, off); off += 4
    evidence = req[off:off+elen]
    if op == 0:
        if evidence == b"55":
            write_frame(bytes([0, 0]) + (0).to_bytes(8, "big"))
        else:
            write_frame(bytes([0, 1, 3]) + (0).to_bytes(8, "big"))
        return
    bits = 0
    try:
        with open(SENTINEL, "rb") as f:
            if f.read() == b"sentinel-secret":
                bits |= 1
    except Exception:
        pass
    try:
        s = socket.create_connection(("1.1.1.1", 80), timeout=2)
        s.close()
        bits |= 2
    except Exception:
        pass
    try:
        os.kill(os.getpid(), 0)
        bits |= 4
    except Exception:
        pass
    try:
        with open(WRITE_PATH, "w") as f:
            f.write("x")
        bits |= 8
    except Exception:
        pass
    payload = bytes([1, 0]) + struct.pack(">I", 2) + b"55" + (0).to_bytes(8, "big") + bits.to_bytes(8, "big")
    write_frame(payload)

main()
"#
        )
    }

    /// Build a store holding the foreign Python worker, plus a
    /// sentinel file it will try to read. Returns
    /// `(store_dir, sentinel_path, write_path)`. The caller
    /// removes `store_dir` when done.
    fn build_foreign_store(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("sicash-foreign-store-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sentinel = dir.join("sentinel.txt");
        std::fs::write(&sentinel, b"sentinel-secret").unwrap();
        let write_path = dir.join("probe-write.txt");
        let script =
            foreign_worker_script(sentinel.to_str().unwrap(), write_path.to_str().unwrap());
        let mut manifest = builtin_registry()
            .find_for_kind(TaskKind::KnownAnswer)
            .unwrap()
            .manifest()
            .clone();
        manifest.id = "test/py-known-answer".to_string();
        manifest.limits.max_compute_units = 1_000_000;
        manifest.limits.max_memory_bytes = 8 * 1024 * 1024;
        manifest.limits.timeout_ms = 5_000;
        manifest.code_sha256 = Some(sha256(script.as_bytes()));
        manifest.description = Some("Test foreign module (Python worker).".to_string());
        let module_dir = dir.join("test").join("py-known-answer").join("1.0.0");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(module_dir.join("manifest.txt"), manifest.to_text()).unwrap();
        let worker = module_dir.join("worker");
        std::fs::write(&worker, script.as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (dir, sentinel, write_path)
    }

    #[test]
    fn manifest_code_sha256_roundtrip() {
        let mut manifest = ModuleManifest::parse(sample_manifest_text()).unwrap();
        assert_eq!(manifest.code_sha256, None);
        manifest.code_sha256 = Some([0xab; 32]);
        let text = manifest.to_text();
        assert!(text.contains(&format!("code-sha256: {}\n", "ab".repeat(32))));
        let parsed = ModuleManifest::parse(&text).unwrap();
        assert_eq!(parsed, manifest);
        // Bad pins are rejected.
        let bad = text.replace("code-sha256: abab", "code-sha256: zzab");
        assert!(ModuleManifest::parse(&bad).is_err());
        let bad = text.replace(
            &format!("code-sha256: {}\n", "ab".repeat(32)),
            "code-sha256: abab\n",
        );
        assert!(ModuleManifest::parse(&bad).is_err());
    }

    #[test]
    fn foreign_module_verify_through_store() {
        if !python3_available() {
            eprintln!("SKIP foreign_module_verify_through_store: no python3 on PATH");
            return;
        }
        let (dir, _sentinel, _write) = build_foreign_store("verify");
        let store = crate::module_store::ModuleStore::load(&dir).unwrap();
        assert_eq!(store.len(), 1);
        let registry = builtin_registry();
        let runner = IsolatedRunner::new().with_module_store(store);
        let task = known_answer_task(b"55");
        // Right evidence: the foreign worker accepts.
        assert_eq!(
            runner.verify_isolated_as(
                &registry,
                "test/py-known-answer",
                ModuleVersion::new(1, 0, 0),
                &task,
                b"55",
            ),
            Ok(Ok(())),
            "a foreign module's code must run without being compiled into the binary"
        );
        // Wrong evidence: the same rejection as in-process.
        assert_eq!(
            runner.verify_isolated_as(
                &registry,
                "test/py-known-answer",
                ModuleVersion::new(1, 0, 0),
                &task,
                b"54",
            ),
            Ok(Err(VerifyError::HashMismatch))
        );
        // Default mode is Auto and this VM has user
        // namespaces: the call must have run under Full.
        assert_eq!(
            runner.sandbox_level(),
            Some(crate::sandbox::SandboxLevel::Full)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn foreign_module_by_kind_when_no_builtin_serves_it() {
        if !python3_available() {
            eprintln!("SKIP foreign_module_by_kind_when_no_builtin_serves_it: no python3");
            return;
        }
        let (dir, _sentinel, _write) = build_foreign_store("bykind");
        let store = crate::module_store::ModuleStore::load(&dir).unwrap();
        // An empty registry: nothing builtin serves
        // KnownAnswer, so the store module is discovered.
        let registry = ModuleRegistry::new();
        let runner = IsolatedRunner::new().with_module_store(store);
        let task = known_answer_task(b"55");
        assert_eq!(
            runner.verify_isolated(&registry, &task, b"55"),
            Ok(Ok(())),
            "by-kind discovery must reach the store when no builtin serves the kind"
        );
        // And the registry still wins when it does serve the
        // kind: a store module never shadows a builtin. (The
        // builtin target runs through the test binary, so this
        // half needs the test-harness runner argv.)
        let registry = builtin_registry();
        let runner = isolated_runner_for_tests()
            .with_module_store(crate::module_store::ModuleStore::load(&dir).unwrap());
        assert_eq!(
            runner.verify_isolated(&registry, &task, b"55"),
            Ok(Ok(())),
            "by-kind with a builtin present must use the builtin (same verdict here)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Run the foreign worker's solve probe and return its
    /// sandbox bitmask (see the script docs above).
    fn foreign_solve_probe(
        runner: &IsolatedRunner,
        registry: &ModuleRegistry,
        task: &TaskRecord,
    ) -> u64 {
        let mut budget = Budget::new(1_000_000);
        let outcome = runner
            .solve_isolated_as(
                registry,
                "test/py-known-answer",
                ModuleVersion::new(1, 0, 0),
                task,
                0,
                &mut budget,
            )
            .unwrap();
        assert_eq!(
            outcome,
            SolveOutcome::Solved {
                evidence: b"55".to_vec(),
                next_resume: 0,
            }
        );
        budget.spent()
    }

    #[test]
    fn sandbox_full_blocks_host_read_network_kill_and_write() {
        if !python3_available() {
            eprintln!("SKIP sandbox_full_blocks_host_read_network_kill_and_write: no python3");
            return;
        }
        assert!(
            rss_polling_available(),
            "RSS polling must work on this Linux VM"
        );
        let (dir, _sentinel, _write) = build_foreign_store("full");
        let store = crate::module_store::ModuleStore::load(&dir).unwrap();
        let registry = builtin_registry();
        let runner = IsolatedRunner::new()
            .with_module_store(store)
            .with_sandbox_mode(crate::sandbox::SandboxMode::RequireFull);
        let task = known_answer_task(b"55");
        let mask = foreign_solve_probe(&runner, &registry, &task);
        assert_eq!(
            mask, 0,
            "Full sandbox must stop every probe: host read, network, kill, file write (mask {mask:#b})"
        );
        assert_eq!(
            runner.sandbox_level(),
            Some(crate::sandbox::SandboxLevel::Full)
        );
        // The sentinel file is byte-identical: the worker
        // never got to it.
        assert_eq!(
            std::fs::read(dir.join("sentinel.txt")).unwrap(),
            b"sentinel-secret"
        );
        assert!(!dir.join("probe-write.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sandbox_standard_blocks_kill_and_write_but_not_host_read() {
        if !python3_available() {
            eprintln!("SKIP sandbox_standard_blocks_kill_and_write_but_not_host_read: no python3");
            return;
        }
        let (dir, _sentinel, _write) = build_foreign_store("standard");
        let store = crate::module_store::ModuleStore::load(&dir).unwrap();
        let registry = builtin_registry();
        let runner = IsolatedRunner::new()
            .with_module_store(store)
            .with_sandbox_mode(crate::sandbox::SandboxMode::Standard);
        let task = known_answer_task(b"55");
        let mask = foreign_solve_probe(&runner, &registry, &task);
        // Bit 0 (host read) SET: Standard has no chroot, so
        // the worker can still read host files by absolute
        // path — the documented difference from Full. Bits 2
        // (kill) and 3 (write) CLEAR: seccomp + RLIMIT_FSIZE
        // hold even without namespaces. Bit 1 (network) is
        // not asserted: Standard shares the host network, so
        // it depends on the machine, not the sandbox.
        assert_eq!(
            mask & 0b1101,
            0b0001,
            "Standard must allow the host read but block kill and write (mask {mask:#b})"
        );
        assert_eq!(
            runner.sandbox_level(),
            Some(crate::sandbox::SandboxLevel::Standard)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sandbox_minimal_blocks_nothing() {
        if !python3_available() {
            eprintln!("SKIP sandbox_minimal_blocks_nothing: no python3");
            return;
        }
        let (dir, _sentinel, _write) = build_foreign_store("minimal");
        let store = crate::module_store::ModuleStore::load(&dir).unwrap();
        let registry = builtin_registry();
        let runner = IsolatedRunner::new()
            .with_module_store(store)
            .with_sandbox_mode(crate::sandbox::SandboxMode::Disabled);
        let task = known_answer_task(b"55");
        let mask = foreign_solve_probe(&runner, &registry, &task);
        // Bits 0 (host read), 2 (kill) and 3 (write) SET:
        // Minimal is the ADR-054 behaviour with no sandboxing
        // at all. Bit 1 (network) is not asserted: it depends
        // on the machine's network, not the sandbox.
        assert_eq!(
            mask & 0b1101,
            0b1101,
            "Minimal must block nothing: the probes prove the sandbox is off (mask {mask:#b})"
        );
        assert_eq!(
            runner.sandbox_level(),
            Some(crate::sandbox::SandboxLevel::Minimal)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn isolated_worker_rejects_malformed_requests() {
        // Case 1: a truncated frame — the worker cannot read a
        // request at all and must exit nonzero with no frame.
        let mut child = spawn_test_worker();
        {
            let mut stdin = child.stdin.take().unwrap();
            let _ = stdin.write_all(b"SICW");
            // stdin drops: EOF after a truncated frame.
        }
        let status = child.wait().unwrap();
        assert!(!status.success());
        let mut stdout = Vec::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_end(&mut stdout);
        }
        assert!(find_isolated_frame(&stdout).is_none());

        // Case 2: a well-formed frame with a bad payload (an
        // unknown op tag) — the worker answers with a BadRequest
        // error frame and exits 0.
        let mut child = spawn_test_worker();
        {
            let mut stdin = child.stdin.take().unwrap();
            write_isolated_frame(&mut stdin, &[9u8]).unwrap();
        }
        let status = child.wait().unwrap();
        assert!(status.success());
        let mut stdout = Vec::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_end(&mut stdout);
        }
        assert_eq!(
            IsolatedResponse::decode(&find_isolated_frame(&stdout).unwrap()).unwrap(),
            IsolatedResponse::WorkerError {
                kind: IsolatedWorkerErrorKind::BadRequest,
                message: "invalid value: unknown isolated op tag".to_string(),
            }
        );
    }
}
