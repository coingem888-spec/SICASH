//! The agent runtime (Phase 6, ADR-034; master plan §4 Phase 6).
//!
//! The node runs an agent loop: an execution unit with its own
//! identity (separate key, separate address — master plan §2.6)
//! that operates the node without holding wallet keys. In one
//! tick (at most one transaction per tick) the loop, in priority
//! order:
//!
//! 1. Continues a hash-puzzle solve in progress (bounded by the
//!    per-tick hash budget — the resource limit).
//! 2. Verifies another agent's submitted claim (it first runs
//!    the adapter locally, so it only submits a verification the
//!    chain will accept; it never verifies its own claims —
//!    the state machine forbids self-approval, ADR-022).
//! 3. Solves an open task: a `HashPuzzle` from any creator
//!    (brute-force preimage search), or a `KnownAnswer` task it
//!    created itself (it knows the output encoding it used;
//!    another creator's output encoding is unspecified, so
//!    those are skipped, not guessed).
//! 4. Creates a task when no open task exists (alternating a
//!    protocol `HashPuzzle` at the current difficulty target and
//!    a `KnownAnswer` Fibonacci task), so mining never stalls
//!    for lack of problems (ADR-024).
//!
//! What the loop does NOT do (honest limits):
//!
//! - It does not dispute claims: a dispute needs a reason, and
//!   the loop has no basis to allege copying or a failed
//!   re-verification. Disputes are an operator action (CLI).
//! - It does not solve `KnownAnswer` tasks from other creators,
//!   or any other kind: the output encoding is the creator's
//!   choice and is not on-chain.
//! - It does not pay itself: points are accounting only (ADR-031).
//!   The payout address in the config is a recorded
//!   authorization for when conversion exists, not a payment.
//! - It does not hold keys: every signature comes from the
//!   [`Signer`](crate::signer::Signer) handle (local file or
//!   external signer process — see `signer.rs`).
//!
//! Phase 7 (ADR-039): the solvers the loop uses are module
//! adapters now — the hash-puzzle brute force is the
//! `sicash-core/hash-puzzle` adapter's `solve`, and the
//! known-answer computation is the `sicash-core/known-answer`
//! adapter's `solve`, both run under the per-tick budget.
//! Verification (local pre-check before submitting a
//! `ClaimVerify`) goes through `sicash_core::verify_claim`,
//! which dispatches through the builtin module registry
//! under the sandbox. The loop's behavior is unchanged; only
//! the code path moved into the framework.
//!
//! Permissions (from `agent.toml`) gate each action: an action
//! whose permission is missing is skipped and logged, never
//! executed. Every action is written to the append-only audit
//! log (`agent.log` in the data directory). Counters (tasks
//! created, claims submitted/verified, hashes computed) are the
//! resource monitoring, exposed through the RPC `agent_status`
//! method and the CLI `agent status` command.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sicash_core::modules::{solve_known_answer, Budget, SolveOutcome};
use sicash_core::{
    from_hex, Address, Hash, SignedTransaction, State, TaskParams, TaskSpec, TaskStatus,
    Transaction, TxBody, VcrOp,
};
use sicash_mempool::Mempool;

use crate::signer::{KeyedUnixSocketSigner, LocalSigner, Signer, SignerError};

/// The Fibonacci input the agent uses for the tasks it creates:
/// `fib(10) = 55`, evidence `b"55"`.
pub const AGENT_FIB_INPUT: u64 = 10;
/// Maximum hashes spent on one puzzle before the agent abandons
/// it (a task this hard at the current target is a mispriced or
/// adversarial task; the agent moves on instead of burning
/// budget forever).
pub const MAX_SOLVE_HASHES: u64 = 1_000_000;
/// Ticks to wait for a submitted task creation to appear in
/// state before the agent tries again (600 ticks at 100 ms ≈ 60 s).
pub const CREATE_IN_FLIGHT_TICKS: u64 = 600;
/// Default per-tick hash budget (resource limit).
pub const DEFAULT_HASH_BUDGET_PER_TICK: u64 = 20_000;

/// Agent configuration file failures.
#[derive(Debug)]
pub enum AgentConfigError {
    Io(std::io::Error),
    MissingKey(&'static str),
    InvalidValue { key: String, reason: String },
    UnknownKey(String),
}

impl std::fmt::Display for AgentConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AgentConfigError::Io(e) => write!(f, "agent config I/O error: {e}"),
            AgentConfigError::MissingKey(k) => write!(f, "missing required agent config key '{k}'"),
            AgentConfigError::InvalidValue { key, reason } => {
                write!(f, "invalid value for '{key}': {reason}")
            }
            AgentConfigError::UnknownKey(k) => write!(f, "unknown agent config key '{k}'"),
        }
    }
}

impl std::error::Error for AgentConfigError {}

impl From<std::io::Error> for AgentConfigError {
    fn from(e: std::io::Error) -> Self {
        AgentConfigError::Io(e)
    }
}

/// Permissions an agent may hold. The config lists them as a
/// comma-separated string; unknown names are rejected so a typo
/// fails loudly instead of silently granting nothing.
pub const PERMISSION_CREATE_TASK: &str = "create_task";
pub const PERMISSION_SUBMIT_CLAIM: &str = "submit_claim";
pub const PERMISSION_VERIFY_CLAIM: &str = "verify_claim";

/// Agent configuration (`agent.toml` in the data directory).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentConfig {
    /// Human-readable label (audit log + status).
    pub id: String,
    /// Agent secret-key file name, relative to the data
    /// directory. Never the node key.
    pub key_file: String,
    /// `"local"` or `"unix:<socket path>"`.
    pub signer: String,
    /// Where this agent's rewards go. `None` means its own
    /// address. Recorded only in Phase 6 (no token conversion
    /// exists yet); see the module docs.
    pub payout_address: Option<Address>,
    /// Allowed actions.
    pub permissions: Vec<String>,
    /// Max puzzle hashes per node tick.
    pub hash_budget_per_tick: u64,
}

impl AgentConfig {
    /// Defaults: all permissions, local signer, own address as
    /// payout, 20k hashes per tick.
    pub fn default_for() -> Self {
        Self {
            id: "agent".to_string(),
            key_file: "agent_key".to_string(),
            signer: "local".to_string(),
            payout_address: None,
            permissions: vec![
                PERMISSION_CREATE_TASK.to_string(),
                PERMISSION_SUBMIT_CLAIM.to_string(),
                PERMISSION_VERIFY_CLAIM.to_string(),
            ],
            hash_budget_per_tick: DEFAULT_HASH_BUDGET_PER_TICK,
        }
    }

    /// Render the file `init` writes.
    pub fn render(&self) -> String {
        let payout = match &self.payout_address {
            Some(a) => a.to_hex(),
            None => String::new(),
        };
        format!(
            "# SICASH agent configuration (Phase 6).\n\
             # The agent loop runs inside the node when `run --agent` is given.\n\
             # id: human-readable label (audit log + status).\n\
             # key_file: agent secret key, relative to the data directory.\n\
             #   NEVER the node key: node identity, agent identity, and payout\n\
             #   address are separate (master plan section 2.6).\n\
             # signer: \"local\" (key in node process memory) or \"unix:<socket path>\"\n\
             #   (external signer process; the agent never sees key bytes).\n\
             # payout_address: where this agent's rewards go; empty = the agent's\n\
             #   own address. Points are accounting only in Phase 6 (no token\n\
             #   conversion until B1/B2/B4/B5 are approved), so this is a recorded\n\
             #   authorization, not a payment yet.\n\
             # permissions: comma-separated subset of create_task, submit_claim,\n\
             #   verify_claim. An action without its permission is skipped, never\n\
             #   executed.\n\
             # hash_budget_per_tick: max puzzle hashes per node tick (100 ms).\n\
             id = \"{}\"\n\
             key_file = \"{}\"\n\
             signer = \"{}\"\n\
             payout_address = \"{}\"\n\
             permissions = \"{}\"\n\
             hash_budget_per_tick = {}\n",
            self.id,
            self.key_file,
            self.signer,
            payout,
            self.permissions.join(","),
            self.hash_budget_per_tick,
        )
    }

    /// Parse configuration text (same tiny `key = value` format
    /// as the node config: quoted strings or bare integers).
    pub fn parse(text: &str) -> Result<Self, AgentConfigError> {
        let mut id: Option<String> = None;
        let mut key_file: Option<String> = None;
        let mut signer: Option<String> = None;
        let mut payout_address: Option<Address> = None;
        let mut payout_seen = false;
        let mut permissions: Option<Vec<String>> = None;
        let mut hash_budget_per_tick: Option<u64> = None;

        for (lineno, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) =
                line.split_once('=')
                    .ok_or_else(|| AgentConfigError::InvalidValue {
                        key: format!("line {}", lineno + 1),
                        reason: "expected `key = value`".to_string(),
                    })?;
            let key = key.trim();
            let value = value.trim();
            match key {
                "id" | "key_file" | "signer" | "payout_address" | "permissions" => {
                    let s = parse_quoted(value).ok_or_else(|| AgentConfigError::InvalidValue {
                        key: key.to_string(),
                        reason: "expected a quoted string".to_string(),
                    })?;
                    match key {
                        "id" => id = Some(s),
                        "key_file" => key_file = Some(s),
                        "signer" => signer = Some(s),
                        "payout_address" => {
                            payout_seen = true;
                            if !s.is_empty() {
                                let bytes =
                                    from_hex(&s).map_err(|_| AgentConfigError::InvalidValue {
                                        key: key.to_string(),
                                        reason: "payout_address is not hex".to_string(),
                                    })?;
                                if bytes.len() != 32 {
                                    return Err(AgentConfigError::InvalidValue {
                                        key: key.to_string(),
                                        reason: "payout_address must be 32 bytes".to_string(),
                                    });
                                }
                                payout_address = Some(Address(bytes.try_into().unwrap()));
                            }
                        }
                        _ => {
                            let perms: Vec<String> = s
                                .split(',')
                                .map(|p| p.trim().to_string())
                                .filter(|p| !p.is_empty())
                                .collect();
                            for p in &perms {
                                if ![
                                    PERMISSION_CREATE_TASK,
                                    PERMISSION_SUBMIT_CLAIM,
                                    PERMISSION_VERIFY_CLAIM,
                                ]
                                .contains(&p.as_str())
                                {
                                    return Err(AgentConfigError::InvalidValue {
                                        key: key.to_string(),
                                        reason: format!("unknown permission '{p}'"),
                                    });
                                }
                            }
                            permissions = Some(perms);
                        }
                    }
                }
                "hash_budget_per_tick" => {
                    hash_budget_per_tick =
                        Some(
                            value
                                .parse::<u64>()
                                .map_err(|_| AgentConfigError::InvalidValue {
                                    key: key.to_string(),
                                    reason: format!("'{value}' is not a non-negative integer"),
                                })?,
                        );
                }
                other => return Err(AgentConfigError::UnknownKey(other.to_string())),
            }
        }
        let _ = payout_seen;

        // Audit R7: the agent key path is joined onto the
        // datadir, so an absolute path or `../` would read a
        // key outside it. Require a plain file name, like
        // the node config's key_file.
        let key_file = key_file.ok_or(AgentConfigError::MissingKey("key_file"))?;
        if !crate::config::is_plain_file_name(&key_file) {
            return Err(AgentConfigError::InvalidValue {
                key: "key_file".to_string(),
                reason: format!(
                    "key_file '{key_file}' must be a plain file name inside the data directory (no path separators, no '..')"
                ),
            });
        }

        Ok(Self {
            id: id.ok_or(AgentConfigError::MissingKey("id"))?,
            key_file,
            signer: signer.ok_or(AgentConfigError::MissingKey("signer"))?,
            payout_address,
            permissions: permissions.ok_or(AgentConfigError::MissingKey("permissions"))?,
            hash_budget_per_tick: hash_budget_per_tick
                .ok_or(AgentConfigError::MissingKey("hash_budget_per_tick"))?,
        })
    }

    /// Load configuration from a file.
    pub fn load(path: &Path) -> Result<Self, AgentConfigError> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text)
    }

    /// Write configuration to a file. Refuses to overwrite.
    pub fn save(&self, path: &Path) -> Result<(), AgentConfigError> {
        if path.exists() {
            return Err(AgentConfigError::InvalidValue {
                key: path.display().to_string(),
                reason: "refusing to overwrite existing agent config file".to_string(),
            });
        }
        std::fs::write(path, self.render())?;
        Ok(())
    }

    /// Whether this permission is granted.
    pub fn allows(&self, permission: &str) -> bool {
        self.permissions.iter().any(|p| p == permission)
    }
}

fn parse_quoted(value: &str) -> Option<String> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.to_string())
}

/// A snapshot of the agent runtime's state, for the RPC
/// `agent_status` method and the CLI `agent status` command.
#[derive(Clone, Debug)]
pub struct AgentStatusSnapshot {
    pub agent_id: String,
    pub address: String,
    pub payout_address: String,
    pub enabled: bool,
    pub permissions: Vec<String>,
    pub hash_budget_per_tick: u64,
    pub tasks_created: u64,
    pub claims_submitted: u64,
    pub claims_verified: u64,
    pub points_earned: u64,
    pub hashes_computed: u64,
    pub actions: u64,
    pub last_action: String,
    pub last_action_at: u64,
}

/// A hash-puzzle solve in progress across ticks.
#[derive(Clone, Debug)]
struct Solving {
    task_id: Hash,
    next_preimage: u64,
    hashes_spent: u64,
}

/// The agent runtime: configuration, signer handle, solve state,
/// counters, and the audit log. It holds no key bytes.
pub struct AgentRuntime {
    config: AgentConfig,
    signer: Box<dyn Signer>,
    address: Address,
    solving: Option<Solving>,
    /// Tasks abandoned as too hard (still open, but this agent
    /// will not retry them).
    skipped_tasks: HashSet<Hash>,
    /// Tasks this agent has submitted a claim for, where the
    /// claim is not yet in the finalized state (still pending
    /// in the mempool). Without this, the agent re-solves the
    /// same task every tick until the claim finalizes, and
    /// spams the mempool with duplicate claims — each with a
    /// fresh nonce (found on the Phase 6 testnet, 2026-11-27:
    /// 16 claims for one task in a few seconds). Cleared when
    /// the claim appears in state or the task stops being open.
    pending_claims: HashSet<Hash>,
    /// Claims this agent has submitted a verification for,
    /// where the verification is not yet reflected in the
    /// finalized state. Same bug, same fix as `pending_claims`.
    pending_verifies: HashSet<Hash>,
    create_in_flight: bool,
    create_in_flight_ticks: u64,
    tasks_created: u64,
    claims_submitted: u64,
    claims_verified: u64,
    hashes_computed: u64,
    actions: u64,
    last_action: String,
    last_action_at: u64,
    audit_path: PathBuf,
}

impl AgentRuntime {
    /// Build the runtime from a data directory and config: load
    /// the signer (local key file, or the external signer at the
    /// configured Unix socket) and derive the agent address from
    /// the signer's public key.
    pub fn open(datadir: &Path, config: AgentConfig) -> Result<Self, SignerError> {
        let signer: Box<dyn Signer> = if config.signer == "local" {
            Box::new(LocalSigner::load(&datadir.join(&config.key_file))?)
        } else if let Some(socket) = config.signer.strip_prefix("unix:") {
            let pub_path = datadir.join(format!("{}.pub", config.key_file));
            let pub_text = std::fs::read_to_string(&pub_path).map_err(|e| {
                SignerError::Protocol(format!(
                    "cannot read agent public key {}: {e}",
                    pub_path.display()
                ))
            })?;
            let pub_bytes = from_hex(pub_text.trim()).map_err(|e| {
                SignerError::Protocol(format!("bad hex in {}: {e}", pub_path.display()))
            })?;
            if pub_bytes.len() != 32 {
                return Err(SignerError::Protocol(format!(
                    "agent public key {} must hold 32 bytes, found {}",
                    pub_path.display(),
                    pub_bytes.len()
                )));
            }
            let keyed =
                KeyedUnixSocketSigner::new(PathBuf::from(socket), pub_bytes.try_into().unwrap());
            // Fail loudly at startup when the signer is not
            // reachable, instead of on the first signing attempt.
            keyed.ping()?;
            Box::new(keyed)
        } else {
            return Err(SignerError::Protocol(format!(
                "unknown signer '{}' in agent config (expected \"local\" or \"unix:<path>\")",
                config.signer
            )));
        };
        let address = Address::from_pubkey(&signer.public_key());
        Ok(Self {
            config,
            signer,
            address,
            solving: None,
            skipped_tasks: HashSet::new(),
            pending_claims: HashSet::new(),
            pending_verifies: HashSet::new(),
            create_in_flight: false,
            create_in_flight_ticks: 0,
            tasks_created: 0,
            claims_submitted: 0,
            claims_verified: 0,
            hashes_computed: 0,
            actions: 0,
            last_action: "started".to_string(),
            last_action_at: 0,
            audit_path: datadir.join("agent.log"),
        })
    }

    /// The agent's address (derived from its public key).
    pub fn address(&self) -> Address {
        self.address
    }

    /// The agent's id (label).
    pub fn id(&self) -> &str {
        &self.config.id
    }

    /// The payout address: the configured one, or the agent's
    /// own address when none is configured.
    pub fn payout_address(&self) -> Address {
        self.config.payout_address.unwrap_or(self.address)
    }

    /// A status snapshot for the RPC/CLI. `state` supplies the
    /// points total (points live in the state, not the runtime).
    pub fn status_snapshot(&self, state: &State) -> AgentStatusSnapshot {
        AgentStatusSnapshot {
            agent_id: self.config.id.clone(),
            address: self.address.to_hex(),
            payout_address: self.payout_address().to_hex(),
            enabled: true,
            permissions: self.config.permissions.clone(),
            hash_budget_per_tick: self.config.hash_budget_per_tick,
            tasks_created: self.tasks_created,
            claims_submitted: self.claims_submitted,
            claims_verified: self.claims_verified,
            points_earned: state.points(&self.address),
            hashes_computed: self.hashes_computed,
            actions: self.actions,
            last_action: self.last_action.clone(),
            last_action_at: self.last_action_at,
        }
    }

    /// One tick of the agent loop: at most one transaction is
    /// submitted. `state` is the node's current finalized state;
    /// `mempool` is the shared pool the transaction goes to.
    pub fn tick(&mut self, state: &State, mempool: &Arc<Mutex<Mempool>>, chain_id: u64, now: u64) {
        // Forget skipped tasks that have closed since: they may
        // be retried if they ever reopen (they cannot — a closed
        // task never reopens — so this only bounds the set).
        self.skipped_tasks
            .retain(|id| matches!(state.tasks.get(id), Some(t) if t.status == TaskStatus::Open));
        // Forget in-flight claims whose task stopped being open
        // or whose claim has landed in the finalized state: the
        // wait is over either way (the claim was applied, or
        // the task closed under it and the claim can never
        // apply — the mempool prunes it on the next finalize).
        self.pending_claims.retain(|id| {
            matches!(state.tasks.get(id), Some(t) if t.status == TaskStatus::Open)
                && !state
                    .claims
                    .values()
                    .any(|c| c.task_id == *id && c.claimant == self.address)
        });
        // Forget in-flight verifications whose claim is no
        // longer Submitted: it was verified, rejected, or the
        // claim record vanished.
        self.pending_verifies.retain(|id| {
            matches!(state.claims.get(id), Some(c) if c.status == sicash_core::ClaimStatus::Submitted)
        });
        if self.create_in_flight {
            self.create_in_flight_ticks += 1;
            let any_open = state.tasks.values().any(|t| t.status == TaskStatus::Open);
            if any_open || self.create_in_flight_ticks >= CREATE_IN_FLIGHT_TICKS {
                self.create_in_flight = false;
                self.create_in_flight_ticks = 0;
            }
        }

        // 1. Continue a solve in progress.
        if self.solving.is_some() {
            self.continue_solve(state, mempool, chain_id, now);
            return;
        }
        // 2. Verify another agent's submitted claim.
        if self.config.allows(PERMISSION_VERIFY_CLAIM)
            && self.try_verify(state, mempool, chain_id, now)
        {
            return;
        }
        // 3. Solve an open task.
        if self.config.allows(PERMISSION_SUBMIT_CLAIM)
            && self.try_solve(state, mempool, chain_id, now)
        {
            return;
        }
        // 4. Create a task when none is open.
        if self.config.allows(PERMISSION_CREATE_TASK) {
            self.try_create(state, mempool, chain_id, now);
        }
    }

    /// The next nonce for a transaction from this agent: the
    /// smallest nonce at or above the state nonce that is not
    /// already pending in the mempool (see
    /// `Mempool::next_nonce_for` — this fills a gap left by a
    /// pruned transaction instead of jamming the sequence).
    fn next_nonce(&self, state: &State, mempool: &Arc<Mutex<Mempool>>) -> u64 {
        let state_nonce = state.nonce(&self.address);
        mempool
            .lock()
            .map(|m| m.next_nonce_for(&self.address, state_nonce))
            .unwrap_or(state_nonce)
    }

    /// Build, sign (through the signer handle), and submit one
    /// transaction. Returns the signed-transaction hash on
    /// success.
    fn submit_tx(
        &self,
        state: &State,
        mempool: &Arc<Mutex<Mempool>>,
        chain_id: u64,
        body: TxBody,
    ) -> Result<Hash, String> {
        let tx = Transaction {
            sender: self.address,
            nonce: self.next_nonce(state, mempool),
            memo: Vec::new(),
            body,
        };
        let payload = SignedTransaction::signing_payload(chain_id, &tx);
        let signature = self
            .signer
            .sign(&payload)
            .map_err(|e| format!("signer: {e}"))?;
        let stx = SignedTransaction {
            tx,
            signature,
            public_key: self.signer.public_key(),
        };
        let hash = stx.hash();
        let mut pool = mempool
            .lock()
            .map_err(|_| "mempool lock poisoned".to_string())?;
        pool.submit(stx, chain_id, state)
            .map_err(|e| format!("mempool: {e}"))?;
        Ok(hash)
    }

    /// Append one line to the audit log (best effort: a logging
    /// failure is reported on stderr but never stops the loop —
    /// the audit log is evidence, not consensus).
    fn audit(&self, action: &str, detail: &str, result: &str, now: u64) {
        let line = format!(
            "ts={now} agent={} action={action} detail={detail} result={result}\n",
            self.config.id
        );
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.audit_path)
        {
            if f.write_all(line.as_bytes()).is_err() {
                eprintln!("agent audit log write failed");
            }
        } else {
            eprintln!("agent audit log open failed");
        }
    }

    fn note_action(&mut self, action: &str, now: u64) {
        self.actions += 1;
        self.last_action = action.to_string();
        self.last_action_at = now;
    }

    /// Step 1: spend up to the per-tick hash budget on the
    /// puzzle in progress. On success, submit the claim.
    ///
    /// Phase 7 (ADR-039): the puzzle solver is the HashPuzzle
    /// module adapter, not inline code. The solve runs under
    /// this tick's budget; the adapter consumes 1 unit per
    /// hash and returns `BudgetExhausted` with the resume
    /// cursor when the budget runs out, so the loop can never
    /// hang the node on one puzzle.
    fn continue_solve(
        &mut self,
        state: &State,
        mempool: &Arc<Mutex<Mempool>>,
        chain_id: u64,
        now: u64,
    ) {
        let mut solving = match self.solving.take() {
            Some(s) => s,
            None => return,
        };
        let task = match state.tasks.get(&solving.task_id) {
            Some(t) if t.status == TaskStatus::Open => t.clone(),
            _ => {
                // The task closed (someone else solved it) or
                // vanished: stop solving it.
                self.audit(
                    "solve_abandoned",
                    &format!("task={}", solving.task_id.to_hex()),
                    "task-closed",
                    now,
                );
                return;
            }
        };
        let registry = sicash_core::modules::builtin_registry();
        let mut budget = Budget::new(self.config.hash_budget_per_tick);
        match registry.solve(&task, solving.next_preimage, &mut budget) {
            SolveOutcome::Solved { evidence, .. } => {
                self.hashes_computed += budget.spent();
                let task_id = solving.task_id;
                match self.submit_tx(
                    state,
                    mempool,
                    chain_id,
                    TxBody::Vcr(VcrOp::ClaimSubmit {
                        task_id,
                        evidence: evidence.clone(),
                    }),
                ) {
                    Ok(hash) => {
                        self.claims_submitted += 1;
                        self.pending_claims.insert(task_id);
                        self.note_action("claim_submitted", now);
                        self.audit(
                            "claim_submitted",
                            &format!("task={} tx={}", task_id.to_hex(), hash.to_hex()),
                            "ok",
                            now,
                        );
                    }
                    Err(e) => {
                        self.audit(
                            "claim_submitted",
                            &format!("task={}", task_id.to_hex()),
                            &format!("failed: {e}"),
                            now,
                        );
                    }
                }
                return;
            }
            SolveOutcome::BudgetExhausted { next_resume } => {
                solving.hashes_spent += budget.spent();
                self.hashes_computed += budget.spent();
                solving.next_preimage = next_resume;
                if solving.hashes_spent >= MAX_SOLVE_HASHES {
                    self.skipped_tasks.insert(solving.task_id);
                    self.audit(
                        "solve_abandoned",
                        &format!("task={}", solving.task_id.to_hex()),
                        "too-hard",
                        now,
                    );
                    return;
                }
            }
            SolveOutcome::NotFound { .. } => {
                // The puzzle search space is unbounded, so this
                // should not happen; treat it as abandoned
                // rather than retrying forever.
                self.skipped_tasks.insert(solving.task_id);
                self.audit(
                    "solve_abandoned",
                    &format!("task={}", solving.task_id.to_hex()),
                    "no-solution",
                    now,
                );
                return;
            }
            SolveOutcome::Unsupported => {
                // No solver for this kind: stop trying.
                self.skipped_tasks.insert(solving.task_id);
                self.audit(
                    "solve_abandoned",
                    &format!("task={}", solving.task_id.to_hex()),
                    "no-solver",
                    now,
                );
                return;
            }
        }
        // Budget spent without a solution: keep solving next tick.
        self.solving = Some(solving);
    }

    /// Step 2: verify the oldest submitted claim from another
    /// agent, if the adapter passes on it locally. Returns true
    /// when a verification was submitted.
    fn try_verify(
        &mut self,
        state: &State,
        mempool: &Arc<Mutex<Mempool>>,
        chain_id: u64,
        now: u64,
    ) -> bool {
        for (claim_id, claim) in &state.claims {
            if claim.status != sicash_core::ClaimStatus::Submitted {
                continue;
            }
            if claim.claimant == self.address {
                continue; // Never verify your own claim.
            }
            if self.pending_verifies.contains(claim_id) {
                continue; // Verification already submitted and
                          // not yet finalized: do not spam another one.
            }
            let task = match state.tasks.get(&claim.task_id) {
                Some(t) => t,
                None => continue,
            };
            // Run the adapter locally first: only submit a
            // verification the chain will accept. A claim whose
            // evidence fails the adapter is left for the chain
            // to reject if anyone else verifies it — this agent
            // does not spend a nonce on it.
            if sicash_core::verify_claim(task, &claim.evidence).is_err() {
                continue;
            }
            let claim_id = *claim_id;
            match self.submit_tx(
                state,
                mempool,
                chain_id,
                TxBody::Vcr(VcrOp::ClaimVerify { claim_id }),
            ) {
                Ok(hash) => {
                    self.claims_verified += 1;
                    self.pending_verifies.insert(claim_id);
                    self.note_action("claim_verified", now);
                    self.audit(
                        "claim_verified",
                        &format!("claim={} tx={}", claim_id.to_hex(), hash.to_hex()),
                        "ok",
                        now,
                    );
                }
                Err(e) => {
                    self.audit(
                        "claim_verified",
                        &format!("claim={}", claim_id.to_hex()),
                        &format!("failed: {e}"),
                        now,
                    );
                }
            }
            return true;
        }
        false
    }

    /// Step 3: start solving the oldest open task this agent can
    /// solve. Returns true when an action was taken (a claim
    /// submitted, or a solve started).
    fn try_solve(
        &mut self,
        state: &State,
        mempool: &Arc<Mutex<Mempool>>,
        chain_id: u64,
        now: u64,
    ) -> bool {
        for (task_id, task) in &state.tasks {
            if task.status != TaskStatus::Open {
                continue;
            }
            if self.skipped_tasks.contains(task_id) {
                continue;
            }
            // Do not re-solve a task this agent already has a
            // claim for: the claim transaction is either pending
            // in the mempool (`pending_claims`) or applied
            // (in `state.claims`), and a second claim with the
            // same evidence is a deterministic duplicate — the
            // mempool would prune it, and the nonce it consumed
            // would have to be re-filled (see `next_nonce`).
            if self.pending_claims.contains(task_id) {
                continue;
            }
            if state
                .claims
                .values()
                .any(|c| c.task_id == *task_id && c.claimant == self.address)
            {
                continue;
            }
            match &task.spec.params {
                TaskParams::HashPuzzle { .. } => {
                    self.solving = Some(Solving {
                        task_id: *task_id,
                        next_preimage: 0,
                        hashes_spent: 0,
                    });
                    self.note_action("solve_started", now);
                    self.audit(
                        "solve_started",
                        &format!("task={} kind=hash-puzzle", task_id.to_hex()),
                        "ok",
                        now,
                    );
                    // Spend this tick's budget immediately.
                    self.continue_solve(state, mempool, chain_id, now);
                    return true;
                }
                TaskParams::KnownAnswer {
                    expected_output_hash,
                    ..
                } => {
                    // Only tasks this agent created: the output
                    // encoding is the creator's choice, and this
                    // agent only knows its own.
                    if task.creator != self.address {
                        continue;
                    }
                    // Phase 7 (ADR-039): the known-answer solver
                    // is the KnownAnswer module adapter. It runs
                    // under this tick's budget, so a task with a
                    // huge input exhausts the budget instead of
                    // hanging the loop.
                    let registry = sicash_core::modules::builtin_registry();
                    let mut solve_budget = Budget::new(self.config.hash_budget_per_tick);
                    let output = match registry.solve(task, 0, &mut solve_budget) {
                        SolveOutcome::Solved { evidence, .. } => evidence,
                        _ => continue,
                    };
                    // Sanity: the computed output must hash to
                    // the committed value, or the task is
                    // mispriced — do not submit a claim the
                    // chain will reject.
                    if Hash::of(&output) != *expected_output_hash {
                        continue;
                    }
                    let task_id = *task_id;
                    match self.submit_tx(
                        state,
                        mempool,
                        chain_id,
                        TxBody::Vcr(VcrOp::ClaimSubmit {
                            task_id,
                            evidence: output,
                        }),
                    ) {
                        Ok(hash) => {
                            self.claims_submitted += 1;
                            self.pending_claims.insert(task_id);
                            self.note_action("claim_submitted", now);
                            self.audit(
                                "claim_submitted",
                                &format!(
                                    "task={} kind=known-answer tx={}",
                                    task_id.to_hex(),
                                    hash.to_hex()
                                ),
                                "ok",
                                now,
                            );
                        }
                        Err(e) => {
                            self.audit(
                                "claim_submitted",
                                &format!("task={}", task_id.to_hex()),
                                &format!("failed: {e}"),
                                now,
                            );
                        }
                    }
                    return true;
                }
                // Other kinds have no solver in Phase 6.
                _ => continue,
            }
        }
        false
    }

    /// Step 4: create a task when no open task exists.
    /// Alternates a protocol hash puzzle (at the current
    /// difficulty target) with a known-answer Fibonacci task,
    /// so both mining paths are exercised.
    fn try_create(
        &mut self,
        state: &State,
        mempool: &Arc<Mutex<Mempool>>,
        chain_id: u64,
        now: u64,
    ) {
        if self.create_in_flight {
            return;
        }
        if state.tasks.values().any(|t| t.status == TaskStatus::Open) {
            return;
        }
        let spec = if self.tasks_created % 2 == 0 {
            TaskSpec {
                params: TaskParams::HashPuzzle {
                    target: Hash(state.difficulty_target),
                },
            }
        } else {
            TaskSpec {
                params: TaskParams::KnownAnswer {
                    function: 2, // Fibonacci (known_answer_fn::FIBONACCI).
                    input: AGENT_FIB_INPUT.to_be_bytes().to_vec(),
                    expected_output_hash: Hash::of(
                        solve_known_answer(2, &AGENT_FIB_INPUT.to_be_bytes())
                            .expect("fib(10) is computable")
                            .as_slice(),
                    ),
                },
            }
        };
        let kind = spec.kind().name();
        match self.submit_tx(
            state,
            mempool,
            chain_id,
            TxBody::Vcr(VcrOp::TaskCreate { spec }),
        ) {
            Ok(hash) => {
                self.tasks_created += 1;
                self.create_in_flight = true;
                self.create_in_flight_ticks = 0;
                self.note_action("task_created", now);
                self.audit(
                    "task_created",
                    &format!("kind={kind} tx={}", hash.to_hex()),
                    "ok",
                    now,
                );
            }
            Err(e) => {
                self.audit(
                    "task_created",
                    &format!("kind={kind}"),
                    &format!("failed: {e}"),
                    now,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{Amount, Genesis, DEV_CHAIN_ID};

    fn tmpdir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sicash-test-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A runtime with a local signer, pointed at a temp datadir.
    fn runtime(dir: &Path, budget: u64) -> AgentRuntime {
        let mut cfg = AgentConfig::default_for();
        cfg.hash_budget_per_tick = budget;
        let signer: Box<dyn Signer> = Box::new(LocalSigner::from_seed([0x77; 32]));
        let address = Address::from_pubkey(&signer.public_key());
        AgentRuntime {
            config: cfg,
            signer,
            address,
            solving: None,
            skipped_tasks: HashSet::new(),
            pending_claims: HashSet::new(),
            pending_verifies: HashSet::new(),
            create_in_flight: false,
            create_in_flight_ticks: 0,
            tasks_created: 0,
            claims_submitted: 0,
            claims_verified: 0,
            hashes_computed: 0,
            actions: 0,
            last_action: "started".to_string(),
            last_action_at: 0,
            audit_path: dir.join("agent.log"),
        }
    }

    /// A funded state for the agent address (and a second
    /// funded account, for the verifier side of the tests).
    fn funded_state(agent: Address, other: Address) -> State {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        genesis.initial_balances.insert(agent, Amount(1_000_000));
        genesis.initial_balances.insert(other, Amount(1_000_000));
        genesis.into_state()
    }

    /// Apply every transaction currently in the mempool to the
    /// state, in order (the block-inclusion simulation the tests
    /// use: the node would do this when building a block).
    fn drain_pool(state: &mut State, mempool: &Arc<Mutex<Mempool>>) {
        let txs = {
            let pool = mempool.lock().unwrap();
            pool.candidates(usize::MAX)
        };
        let mut included = Vec::new();
        for stx in txs {
            if state.apply_signed_transaction(&stx, DEV_CHAIN_ID).is_ok() {
                included.push(stx.hash());
            }
        }
        mempool.lock().unwrap().remove_many(&included);
    }

    fn other_address() -> Address {
        Address::from_pubkey(&[0x22; 32])
    }

    #[test]
    fn config_render_parse_roundtrip() {
        let cfg = AgentConfig::default_for();
        assert_eq!(AgentConfig::parse(&cfg.render()).unwrap(), cfg);
        let mut custom = AgentConfig::default_for();
        custom.id = "miner-1".to_string();
        custom.signer = "unix:/tmp/signer.sock".to_string();
        custom.permissions = vec![PERMISSION_SUBMIT_CLAIM.to_string()];
        custom.hash_budget_per_tick = 500;
        assert_eq!(AgentConfig::parse(&custom.render()).unwrap(), custom);
    }

    #[test]
    fn config_rejects_unknown_permission_and_key() {
        let text = AgentConfig::default_for()
            .render()
            .replace("create_task,submit_claim,verify_claim", "create_task,fly");
        assert!(AgentConfig::parse(&text).is_err());
        let text = format!("{}\nunknown_key = 1\n", AgentConfig::default_for().render());
        assert!(AgentConfig::parse(&text).is_err());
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
        // Iterated-hash has no defined round count.
        assert_eq!(solve_known_answer(0, &10u64.to_be_bytes()), None);
        // Malformed input (not 8 bytes).
        assert_eq!(solve_known_answer(2, &[10]), None);
        assert_eq!(solve_known_answer(9, &10u64.to_be_bytes()), None);
    }

    #[test]
    fn agent_mines_a_puzzle_end_to_end() {
        // Two agents: the miner (runtime) and a verifier (a
        // second runtime with a different key). The miner
        // creates a puzzle, solves it, and submits a claim; the
        // verifier verifies it; the miner earns 1 point. Each
        // mempool drain stands in for one block.
        let dir = tmpdir("puzzle");
        let mut miner = runtime(&dir, 20_000);
        let mut verifier = {
            let mut cfg = AgentConfig::default_for();
            cfg.id = "verifier".to_string();
            // Verify only: it must not create tasks or race the
            // miner for the point — the test is the miner's
            // create → solve → claim → verify loop.
            cfg.permissions = vec![PERMISSION_VERIFY_CLAIM.to_string()];
            let signer: Box<dyn Signer> = Box::new(LocalSigner::from_seed([0x88; 32]));
            let address = Address::from_pubkey(&signer.public_key());
            AgentRuntime {
                config: cfg,
                signer,
                address,
                solving: None,
                skipped_tasks: HashSet::new(),
                pending_claims: HashSet::new(),
                pending_verifies: HashSet::new(),
                create_in_flight: false,
                create_in_flight_ticks: 0,
                tasks_created: 0,
                claims_submitted: 0,
                claims_verified: 0,
                hashes_computed: 0,
                actions: 0,
                last_action: "started".to_string(),
                last_action_at: 0,
                audit_path: dir.join("agent2.log"),
            }
        };
        let mut state = funded_state(miner.address(), verifier.address());
        let mempool = Arc::new(Mutex::new(Mempool::with_defaults()));
        let mut now = 1_800_000_000u64;

        // Run ticks until the miner has a point (or give up).
        let mut point = 0;
        for _ in 0..40 {
            now += 1;
            miner.tick(&state, &mempool, DEV_CHAIN_ID, now);
            verifier.tick(&state, &mempool, DEV_CHAIN_ID, now);
            drain_pool(&mut state, &mempool);
            point = state.points(&miner.address());
            if point >= 1 {
                break;
            }
        }
        assert_eq!(point, 1, "miner should have earned 1 point");
        assert!(miner.tasks_created >= 1);
        assert!(miner.claims_submitted >= 1);
        assert!(verifier.claims_verified >= 1);
        assert!(miner.hashes_computed > 0);
        // The audit logs record the actions.
        let log = std::fs::read_to_string(dir.join("agent.log")).unwrap();
        assert!(log.contains("action=task_created"));
        assert!(log.contains("action=claim_submitted"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_without_verify_permission_never_verifies() {
        let dir = tmpdir("noperm");
        let mut miner = runtime(&dir, 20_000);
        let mut verifier = {
            let mut cfg = AgentConfig::default_for();
            cfg.id = "verifier".to_string();
            cfg.permissions = vec![PERMISSION_CREATE_TASK.to_string()];
            let signer: Box<dyn Signer> = Box::new(LocalSigner::from_seed([0x88; 32]));
            let address = Address::from_pubkey(&signer.public_key());
            AgentRuntime {
                config: cfg,
                signer,
                address,
                solving: None,
                skipped_tasks: HashSet::new(),
                pending_claims: HashSet::new(),
                pending_verifies: HashSet::new(),
                create_in_flight: false,
                create_in_flight_ticks: 0,
                tasks_created: 0,
                claims_submitted: 0,
                claims_verified: 0,
                hashes_computed: 0,
                actions: 0,
                last_action: "started".to_string(),
                last_action_at: 0,
                audit_path: dir.join("agent2.log"),
            }
        };
        let mut state = funded_state(miner.address(), verifier.address());
        let mempool = Arc::new(Mutex::new(Mempool::with_defaults()));
        let mut now = 1_800_000_000u64;
        for _ in 0..30 {
            now += 1;
            miner.tick(&state, &mempool, DEV_CHAIN_ID, now);
            verifier.tick(&state, &mempool, DEV_CHAIN_ID, now);
            drain_pool(&mut state, &mempool);
            if state.points(&miner.address()) >= 1 {
                break;
            }
        }
        // The miner solved and submitted, but nobody verified:
        // no point is earned, and the permission-less verifier
        // submitted no verification.
        assert_eq!(verifier.claims_verified, 0);
        assert_eq!(state.points(&miner.address()), 0);
        assert!(miner.claims_submitted >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_does_not_verify_its_own_claim() {
        // A lone agent creates, solves, and submits — but its
        // own claim must never be verified by itself, so it
        // earns no point alone.
        let dir = tmpdir("selfverify");
        let mut miner = runtime(&dir, 20_000);
        let mut state = funded_state(miner.address(), other_address());
        let mempool = Arc::new(Mutex::new(Mempool::with_defaults()));
        let mut now = 1_800_000_000u64;
        for _ in 0..30 {
            now += 1;
            miner.tick(&state, &mempool, DEV_CHAIN_ID, now);
            drain_pool(&mut state, &mempool);
        }
        assert_eq!(miner.claims_verified, 0);
        assert_eq!(state.points(&miner.address()), 0);
        assert!(miner.claims_submitted >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_does_not_resubmit_pending_claim_or_verify() {
        // Regression test for the Phase 6 testnet bug: the agent
        // re-solved the same task every tick while its claim was
        // still pending in the mempool (not yet in the finalized
        // state), and re-verified the same claim every tick
        // while its verification was pending — 16 duplicate
        // claims for one task in a few seconds. In-flight
        // submissions must be tracked and not repeated until
        // they finalize.
        let dir = tmpdir("noresubmit");
        let mut miner = runtime(&dir, 20_000);
        let mut verifier = {
            let mut cfg = AgentConfig::default_for();
            cfg.id = "verifier".to_string();
            cfg.permissions = vec![PERMISSION_VERIFY_CLAIM.to_string()];
            let signer: Box<dyn Signer> = Box::new(LocalSigner::from_seed([0x88; 32]));
            let address = Address::from_pubkey(&signer.public_key());
            AgentRuntime {
                config: cfg,
                signer,
                address,
                solving: None,
                skipped_tasks: HashSet::new(),
                pending_claims: HashSet::new(),
                pending_verifies: HashSet::new(),
                create_in_flight: false,
                create_in_flight_ticks: 0,
                tasks_created: 0,
                claims_submitted: 0,
                claims_verified: 0,
                hashes_computed: 0,
                actions: 0,
                last_action: "started".to_string(),
                last_action_at: 0,
                audit_path: dir.join("agent2.log"),
            }
        };
        let mut state = funded_state(miner.address(), verifier.address());
        let mempool = Arc::new(Mutex::new(Mempool::with_defaults()));
        let mut now = 1_800_000_000u64;

        // Drive the miner until it has created a task in state.
        for _ in 0..40 {
            now += 1;
            miner.tick(&state, &mempool, DEV_CHAIN_ID, now);
            drain_pool(&mut state, &mempool);
            if miner.tasks_created >= 1
                && state.tasks.values().any(|t| t.status == TaskStatus::Open)
            {
                break;
            }
        }
        assert!(miner.tasks_created >= 1);
        // Drive the miner until it submits one claim — then
        // stop draining: the claim sits in the mempool, not
        // in the finalized state.
        for _ in 0..40 {
            now += 1;
            miner.tick(&state, &mempool, DEV_CHAIN_ID, now);
            if miner.claims_submitted >= 1 {
                break;
            }
            drain_pool(&mut state, &mempool);
        }
        assert_eq!(miner.claims_submitted, 1);
        let pool_len = mempool.lock().unwrap().len();
        // Five more ticks with no drain: no duplicate claim.
        for _ in 0..5 {
            now += 1;
            miner.tick(&state, &mempool, DEV_CHAIN_ID, now);
            verifier.tick(&state, &mempool, DEV_CHAIN_ID, now);
        }
        assert_eq!(
            miner.claims_submitted, 1,
            "duplicate claim submitted while the first was pending"
        );
        assert_eq!(
            mempool.lock().unwrap().len(),
            pool_len,
            "mempool grew with duplicate claims"
        );
        // Land the claim, then the verifier submits one
        // verification — and no duplicate while it is pending.
        drain_pool(&mut state, &mempool);
        now += 1;
        verifier.tick(&state, &mempool, DEV_CHAIN_ID, now);
        assert_eq!(verifier.claims_verified, 1);
        let pool_len = mempool.lock().unwrap().len();
        for _ in 0..5 {
            now += 1;
            verifier.tick(&state, &mempool, DEV_CHAIN_ID, now);
        }
        assert_eq!(
            verifier.claims_verified, 1,
            "duplicate verification submitted while the first was pending"
        );
        assert_eq!(
            mempool.lock().unwrap().len(),
            pool_len,
            "mempool grew with duplicate verifications"
        );
        // Land the verification: the miner earns the point.
        drain_pool(&mut state, &mempool);
        assert_eq!(state.points(&miner.address()), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hash_budget_is_respected_per_tick() {
        // A puzzle far above the floor (near-impossible target)
        // cannot be solved in one tick: the agent spends at most
        // the budget and continues next tick.
        let dir = tmpdir("budget");
        let mut agent = runtime(&dir, 100);
        let mut state = funded_state(agent.address(), other_address());
        // Create an impossible puzzle directly in the state
        // (bypassing the agent's own creation, which uses the
        // floor target): a target of [0,0,...,1] is effectively
        // unsolvable in 100 hashes.
        let task = sicash_core::TaskRecord {
            id: Hash([0xAA; 32]),
            spec: TaskSpec {
                params: TaskParams::HashPuzzle {
                    target: Hash({
                        let mut t = [0u8; 32];
                        t[31] = 1;
                        t
                    }),
                },
            },
            creator: other_address(),
            status: TaskStatus::Open,
            created_epoch: 0,
        };
        state.tasks.insert(task.id, task);
        let mempool = Arc::new(Mutex::new(Mempool::with_defaults()));
        agent.tick(&state, &mempool, DEV_CHAIN_ID, 1_800_000_000);
        assert_eq!(agent.hashes_computed, 100);
        assert!(agent.solving.is_some());
        agent.tick(&state, &mempool, DEV_CHAIN_ID, 1_800_000_001);
        assert_eq!(agent.hashes_computed, 200);
        assert_eq!(agent.claims_submitted, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
