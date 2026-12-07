//! Fork tooling (Phase D, W1 — G4, ADR-095): state export, fork
//! genesis building, and fork-genesis verification.
//!
//! ADR-056 decides recovery as a community-coordinated fork —
//! operators agree out-of-band on a fixed binary, "restart from
//! an agreed height and state, and re-launch" — but until this
//! module that sentence was prose, not tooling: there was no way
//! to export the state at an agreed height, no way to build a
//! fork genesis that carries balances over, and no way to verify
//! the agreed state offline (Phase 11 gap draft
//! `docs/phase11/e/adr-drafts/draft-fork-tooling-gap.md`).
//!
//! The three commands (see `main.rs` dispatch):
//! - `export-state --datadir <path> --height <n> --out <file>`:
//!   replays the stopped node's `chain.log` onto its genesis
//!   state exactly the way `RealNode::replay` does (same
//!   `State::apply_block` path, same evidence slashes, same
//!   order) and writes a deterministic snapshot of the state at
//!   height `n`.
//! - `make-fork-genesis --snapshot <file> --chain-id <n>
//!   --out <file>`: builds a fork genesis from the snapshot
//!   under a NEW chain id (never the source chain's id).
//! - `verify-fork-genesis --genesis <file>
//!   --state-root <hex> [--snapshot <file>]`: checks the genesis
//!   builds to exactly the agreed state root, and (with
//!   `--snapshot`) that it carries exactly the snapshot's state.
//!
//! Snapshot format (line-based, like the genesis file):
//! ```text
//! format = sicash-fork-snapshot/1
//! source_chain_id = <dec>
//! source_height = <dec>
//! param <name> <value>          # the source genesis params (11 lines)
//! state_root = <hex>            # SHA-256 of the `state` bytes
//! state = <hex>                 # canonical State::encode() bytes
//! ```
//! The snapshot carries the FULL canonical state encoding
//! (`State::encode`, PROTOCOL_SPEC.md §2.5 as implemented —
//! balances, nonces, validators, epoch, burns, tasks, claims,
//! points, difficulty, epoch point buckets, bridge ledger,
//! slashed total, emission parameters, epoch length, transition
//! state, cumulative issuance), because only the full encoding rebuilds to the same
//! state root: a `fund`/`validator`-only genesis would silently
//! drop nonces, points, claims, tasks, burns, and the bridge
//! ledger, and the fork would start from a different root with
//! replayable transactions. The chain id is NOT part of the
//! state encoding, so the same bytes rebuild to the same root
//! under the new chain id — that is what makes `verify` a
//! meaningful equality check across the fork boundary.
//!
//! A fork genesis carries the snapshot with a `snapshot <hex>`
//! line (see `genesis.rs`): `TestnetGenesis::into_state`
//! restores the decoded state instead of funding + bonding.
//! The fork chain restarts height numbering at 0 with the
//! exported state as its genesis state; the source height is
//! recorded in the snapshot header for audit only.
//!
//! Safety rules of this module:
//! - Export reads a STOPPED node's data directory. There is no
//!   lock file to detect a running node; exporting from a live
//!   node can read a `chain.log` mid-append (the replay's torn-
//!   tail rule truncates it) and can disagree with the node's
//!   live state. The command refuses a datadir with no
//!   `genesis.txt` and no blocks, and prints the tip height when
//!   the requested height is beyond it.
//! - Export replays only FINALIZED blocks (`chain.log` holds
//!   finalized blocks only), so the exported height is always a
//!   finalized height. An agreed fork height must be finalized
//!   on every operator's node before export.
//! - `make-fork-genesis` refuses a new chain id equal to the
//!   source chain id or zero, and refuses a snapshot whose
//!   recorded `state_root` does not match SHA-256 of its `state`
//!   bytes, or whose bytes do not round-trip through decode +
//!   re-encode (non-canonical bytes are rejected, never trusted).
//! - Nothing here touches consensus, networking, mining, or the
//!   live chain. No command in this module starts a node, talks
//!   to a peer, or submits a transaction.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use sicash_core::encoding::Reader;
use sicash_core::{
    from_hex, to_hex, Account, Address, Amount, BlockContext, BridgeLedger, BurnLedgers,
    ClaimRecord, ClaimRejectReason, ClaimStatus, DecodeError, Hash, State, TaskRecord,
    TaskSpec, ValidatorRecord, MAX_EVIDENCE_LEN,
};

use crate::genesis::{GenesisParams, TestnetGenesis};
use crate::store::ChainLog;

/// Fork-tooling failures.
#[derive(Debug)]
pub enum ForkError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// A snapshot / genesis file could not be parsed.
    Parse(String),
    /// A state-encoding decode failure.
    Decode(DecodeError),
    /// Replay / state application failure.
    Apply(String),
    /// A verification check failed (message states expected vs got).
    Verify(String),
}

impl std::fmt::Display for ForkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ForkError::Io(e) => write!(f, "fork I/O error: {e}"),
            ForkError::Parse(m) | ForkError::Apply(m) | ForkError::Verify(m) => {
                f.write_str(m)
            }
            ForkError::Decode(e) => write!(f, "state decode error: {e}"),
        }
    }
}

impl std::error::Error for ForkError {}

impl From<std::io::Error> for ForkError {
    fn from(e: std::io::Error) -> Self {
        ForkError::Io(e)
    }
}

impl From<DecodeError> for ForkError {
    fn from(e: DecodeError) -> Self {
        ForkError::Decode(e)
    }
}

impl From<crate::genesis::GenesisError> for ForkError {
    fn from(e: crate::genesis::GenesisError) -> Self {
        ForkError::Parse(format!("genesis file: {e}"))
    }
}

impl From<crate::store::StoreError> for ForkError {
    fn from(e: crate::store::StoreError) -> Self {
        ForkError::Apply(e.to_string())
    }
}

/// The snapshot format version. Bumped only when the file format
/// changes; the state encoding inside is versioned by the binary
/// that wrote it (a snapshot is only ever consumed by a node
/// binary whose `State::encode` matches the writer's).
pub const SNAPSHOT_FORMAT: &str = "sicash-fork-snapshot/1";

/// A parsed fork snapshot: the agreed state at an agreed height.
#[derive(Clone, Debug)]
pub struct ForkSnapshot {
    /// Chain the state was exported from.
    pub source_chain_id: u64,
    /// Finalized height the state is taken at.
    pub source_height: u64,
    /// The source chain's genesis parameters (all 11, as recorded
    /// in its genesis file): the fork genesis re-records them, so
    /// the parameters the state does NOT carry (minimum bond,
    /// validator cap, burn, windows) survive the fork unchanged.
    pub params: GenesisParams,
    /// SHA-256 of `state_bytes` (== the state root at the height).
    pub state_root: Hash,
    /// Canonical `State::encode()` bytes.
    pub state_bytes: Vec<u8>,
}

impl ForkSnapshot {
    /// Render the snapshot file text (deterministic: fixed line
    /// order, one hex line for the state bytes).
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("# SICASH fork state snapshot (ADR-095).\n");
        out.push_str("# Exported from a STOPPED node: source chain, finalized height,\n");
        out.push_str("# and the full canonical state encoding. Verify with:\n");
        out.push_str("#   sicash-node verify-fork-genesis --genesis <fork-genesis> --state-root <state_root>\n");
        out.push_str(&format!("format = {SNAPSHOT_FORMAT}\n"));
        out.push_str(&format!("source_chain_id = {}\n", self.source_chain_id));
        out.push_str(&format!("source_height = {}\n", self.source_height));
        out.push_str(&self.params.render());
        out.push_str(&format!("state_root = {}\n", self.state_root.to_hex()));
        out.push_str(&format!("state = {}\n", to_hex(&self.state_bytes)));
        out
    }

    /// Parse snapshot file text. The recorded `state_root` is
    /// checked against SHA-256 of the `state` bytes here — a
    /// snapshot that fails this check is rejected before any
    /// other use.
    pub fn parse(text: &str) -> Result<Self, ForkError> {
        let mut format: Option<String> = None;
        let mut source_chain_id: Option<u64> = None;
        let mut source_height: Option<u64> = None;
        let mut state_root: Option<Hash> = None;
        let mut state_bytes: Option<Vec<u8>> = None;
        let params = GenesisParams::parse_from_text(text).map_err(ForkError::from)?;
        for (lineno, raw) in text.lines().enumerate() {
            let line = lineno + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let keyword = parts.next().unwrap_or("");
            let rest = parts.collect::<Vec<_>>().join(" ");
            let value = rest
                .trim()
                .strip_prefix('=')
                .map(|s| s.trim())
                .unwrap_or(rest.trim());
            match keyword {
                "format" => format = Some(value.to_string()),
                "source_chain_id" => {
                    source_chain_id = Some(parse_u64(value, line, "source_chain_id")?)
                }
                "source_height" => {
                    source_height = Some(parse_u64(value, line, "source_height")?)
                }
                "param" => {}
                "state_root" => {
                    state_root = Some(parse_hash32(value, line, "state_root")?);
                }
                "state" => {
                    state_bytes = Some(from_hex(value).map_err(|e| {
                        ForkError::Parse(format!("line {line}: state is not hex: {e}"))
                    })?);
                }
                other => {
                    return Err(ForkError::Parse(format!(
                        "line {line}: unknown keyword '{other}'"
                    )))
                }
            }
        }
        let format = format
            .ok_or_else(|| ForkError::Parse("snapshot is missing 'format'".to_string()))?;
        if format != SNAPSHOT_FORMAT {
            return Err(ForkError::Parse(format!(
                "unsupported snapshot format '{format}' (expected '{SNAPSHOT_FORMAT}')"
            )));
        }
        let source_chain_id = source_chain_id
            .ok_or_else(|| ForkError::Parse("snapshot is missing 'source_chain_id'".into()))?;
        if source_chain_id == 0 {
            return Err(ForkError::Parse(
                "snapshot source_chain_id is zero".to_string(),
            ));
        }
        let source_height = source_height
            .ok_or_else(|| ForkError::Parse("snapshot is missing 'source_height'".into()))?;
        let state_root = state_root
            .ok_or_else(|| ForkError::Parse("snapshot is missing 'state_root'".into()))?;
        let state_bytes = state_bytes
            .ok_or_else(|| ForkError::Parse("snapshot is missing 'state'".into()))?;
        if Hash::of(&state_bytes) != state_root {
            return Err(ForkError::Verify(format!(
                "snapshot state_root {} does not match SHA-256 of its state bytes",
                state_root.to_hex()
            )));
        }
        Ok(Self {
            source_chain_id,
            source_height,
            params,
            state_root,
            state_bytes,
        })
    }

    /// Load from a file.
    pub fn load(path: &Path) -> Result<Self, ForkError> {
        let text = fs::read_to_string(path)?;
        Self::parse(&text)
    }

    /// Decode the snapshot's state bytes, and check the decoded
    /// state re-encodes to exactly the same bytes (canonical
    /// form) and to the recorded root. Non-canonical bytes are
    /// rejected here, never passed on to a genesis build.
    pub fn decode_state(&self) -> Result<State, ForkError> {
        let state = decode_state(&self.state_bytes)?;
        if state.encode() != self.state_bytes {
            return Err(ForkError::Verify(
                "snapshot state bytes are not canonical: decode + re-encode differs".to_string(),
            ));
        }
        if state.state_root() != self.state_root {
            return Err(ForkError::Verify(format!(
                "decoded state root {} does not match snapshot state_root {}",
                state.state_root().to_hex(),
                self.state_root.to_hex()
            )));
        }
        Ok(state)
    }
}

fn parse_u64(value: &str, line: usize, what: &str) -> Result<u64, ForkError> {
    value.parse::<u64>().map_err(|_| {
        ForkError::Parse(format!("line {line}: '{value}' is not a non-negative integer ({what})"))
    })
}

fn parse_hash32(value: &str, line: usize, what: &str) -> Result<Hash, ForkError> {
    let bytes = from_hex(value).map_err(|e| {
        ForkError::Parse(format!("line {line}: {what} is not hex: {e}"))
    })?;
    if bytes.len() != 32 {
        return Err(ForkError::Parse(format!(
            "line {line}: {what} must be 32 bytes, found {}",
            bytes.len()
        )));
    }
    Ok(Hash(bytes.try_into().unwrap()))
}

/// Decode a full state from its canonical encoding — the exact
/// inverse of `State::encode` (PROTOCOL_SPEC.md §2.5 as
/// implemented, including the Phase 12/13 appended fields and
/// the Phase D `issued_total` ledger appended last).
/// Field order below MUST match `State::encode` field for field;
/// a mismatch surfaces as a decode error or a failed
/// re-encode check in `ForkSnapshot::decode_state`, never as a
/// silently wrong state.
///
/// Two pre-existing encoding facts (core, out of scope here)
/// limit the round-trip:
/// - `ClaimRecord::verified_epoch` is stored as `u64`, `0` =
///   `None`, so a claim verified in epoch 0 decodes as
///   never-verified. The economically material field
///   (`points_awarded`) round-trips exactly; only the dispute-
///   window anchor is affected (see ADR-095).
/// - `ValidatorRecord::unbonding_complete_epoch` is stored the
///   same way (`0` = `None`); `ValidatorRecord::decode_from`
///   (core) already applies that rule, so this decoder inherits
///   it exactly.
pub fn decode_state(bytes: &[u8]) -> Result<State, ForkError> {
    let mut r = Reader::new(bytes);
    let mut state = State::default();

    let account_count = r.u32()? as usize;
    let mut accounts = BTreeMap::new();
    for _ in 0..account_count {
        let addr = Address(r.fixed()?);
        let balance = Amount(r.u128()?);
        let nonce = r.u64()?;
        accounts.insert(addr, Account { balance, nonce });
    }
    state.accounts = accounts;

    let validator_count = r.u32()? as usize;
    let mut validators = BTreeMap::new();
    for _ in 0..validator_count {
        let rec = ValidatorRecord::decode_from(&mut r)?;
        validators.insert(rec.address, rec);
    }
    state.validators = validators;

    state.current_epoch = r.u64()?;
    state.burns = BurnLedgers {
        mining: Amount(r.u128()?),
        fee: Amount(r.u128()?),
        bridge: Amount(r.u128()?),
    };

    let task_count = r.u32()? as usize;
    let mut tasks = BTreeMap::new();
    for _ in 0..task_count {
        let rec = decode_task_record_from(&mut r)?;
        tasks.insert(rec.id, rec);
    }
    state.tasks = tasks;

    let claim_count = r.u32()? as usize;
    let mut claims = BTreeMap::new();
    for _ in 0..claim_count {
        let rec = decode_claim_record_from(&mut r)?;
        claims.insert(rec.id, rec);
    }
    state.claims = claims;

    let points_count = r.u32()? as usize;
    let mut points = BTreeMap::new();
    for _ in 0..points_count {
        let addr = Address(r.fixed()?);
        points.insert(addr, r.u64()?);
    }
    state.points = points;

    state.difficulty_target = r.fixed()?;
    state.solutions_in_epoch = r.u64()?;

    let bucket_count = r.u32()? as usize;
    let mut epoch_points = BTreeMap::new();
    for _ in 0..bucket_count {
        let epoch = r.u64()?;
        let addr = Address(r.fixed()?);
        epoch_points.insert((epoch, addr), r.u64()?);
    }
    state.epoch_points = epoch_points;

    state.bridge = BridgeLedger::decode_from(&mut r)?;
    state.slashed_total = Amount(r.u128()?);
    state.halving_interval_epochs = r.u64()?;
    state.initial_pool_per_epoch = r.u64()?;
    state.epoch_length_blocks = r.u64()?;
    let transition_height = r.u64()?;
    state.transition_height = if transition_height == u64::MAX {
        None
    } else {
        Some(transition_height)
    };
    state.transition_stake_threshold = r.u64()?;
    state.transition_height_threshold = r.u64()?;
    // Phase D (W6): cumulative issuance ledger, appended last
    // after the transition fields. This decoder tracks
    // `State::encode` field for field (append-only rule): if a
    // later phase appends another field, this line moves with it
    // and the re-encode check in `ForkSnapshot::decode_state`
    // catches any drift loudly.
    state.issued_total = Amount(r.u128()?);

    r.finish()?;
    Ok(state)
}

/// Decode one `TaskRecord` from the reader's current position —
/// the streaming form of `sicash_core::modules::
/// decode_task_record` (which takes whole bytes and demands
/// `finish()`). Field order mirrors `TaskRecord::encode`:
/// `id(32) || spec || creator(32) || status(u8) ||
/// created_epoch(u64 BE)`.
fn decode_task_record_from(r: &mut Reader<'_>) -> Result<TaskRecord, ForkError> {
    let id = Hash(r.fixed()?);
    let spec = TaskSpec::decode_from(r)?;
    let creator = Address(r.fixed()?);
    let status = sicash_core::TaskStatus::from_tag(r.u8()?)?;
    let created_epoch = r.u64()?;
    Ok(TaskRecord {
        id,
        spec,
        creator,
        status,
        created_epoch,
    })
}

/// Decode one `ClaimRecord` from the reader's current position.
/// There is no core decoder for claims (state is rebuilt by
/// replay, never by loading serialized state), so this mirrors
/// `ClaimRecord::encode` field for field: `id(32) ||
/// task_id(32) || claimant(32) || evidence_len(u32 BE) ||
/// evidence || status(u8) || reject_reason(u8) ||
/// points_awarded(u64 BE) || verified_by(0 | 1 || address(32))
/// || dispute_count(u32 BE) || created_epoch(u64 BE) ||
/// verified_epoch(u64 BE, 0 = None)`.
fn decode_claim_record_from(r: &mut Reader<'_>) -> Result<ClaimRecord, ForkError> {
    let id = Hash(r.fixed()?);
    let task_id = Hash(r.fixed()?);
    let claimant = Address(r.fixed()?);
    let evidence = r.bytes(MAX_EVIDENCE_LEN)?;
    let status = ClaimStatus::from_tag(r.u8()?)?;
    let reject_tag = r.u8()?;
    let reject_reason = if reject_tag == 0 {
        None
    } else {
        Some(ClaimRejectReason::from_tag(reject_tag).ok_or_else(|| {
            ForkError::Decode(DecodeError::InvalidValue("unknown claim reject reason tag"))
        })?)
    };
    let points_awarded = r.u64()?;
    let verified_by = match r.u8()? {
        0 => None,
        1 => Some(Address(r.fixed()?)),
        _ => {
            return Err(ForkError::Decode(DecodeError::InvalidValue(
                "claim verified_by flag must be 0 or 1",
            )))
        }
    };
    let dispute_count = r.u32()?;
    let created_epoch = r.u64()?;
    let verified_epoch = r.u64()?;
    Ok(ClaimRecord {
        id,
        task_id,
        claimant,
        evidence,
        status,
        reject_reason,
        points_awarded,
        verified_by,
        dispute_count,
        created_epoch,
        verified_epoch: if verified_epoch == 0 {
            None
        } else {
            Some(verified_epoch)
        },
    })
}

/// Replay a stopped node's `chain.log` onto its genesis state,
/// exactly the way `RealNode::replay` does (same
/// `State::apply_block` path, same evidence slashes in the same
/// order, each evidence key at most once), and return the
/// snapshot of the state at `height` together with the genesis
/// parameters the node was initialized with. `height` must be a
/// finalized height present in the log (`0..=tip`).
pub fn export_state_at(datadir: &Path, height: u64) -> Result<ForkSnapshot, ForkError> {
    let genesis_path = datadir.join("genesis.txt");
    if !genesis_path.exists() {
        return Err(ForkError::Parse(format!(
            "no genesis.txt in {}: export needs the node's genesis (params + chain id)",
            datadir.display()
        )));
    }
    let (genesis, params) = TestnetGenesis::load_with_params(&genesis_path)?;
    let mut state = genesis
        .into_state()
        .map_err(|e| ForkError::Apply(format!("genesis does not build: {e}")))?;
    let log = ChainLog::open(datadir)?;
    let (blocks, truncated) = log.replay().map_err(|e| ForkError::Apply(e.to_string()))?;
    if truncated > 0 {
        return Err(ForkError::Apply(format!(
            "chain log has a torn tail ({truncated} bytes truncated on load); \
             re-run export after the node re-syncs those heights"
        )));
    }
    if blocks.is_empty() {
        return Err(ForkError::Apply(
            "chain log is empty: no finalized blocks to export (is this node initialized, has it ever finalized?)"
                .to_string(),
        ));
    }
    let tip = blocks.len() as u64 - 1;
    if height > tip {
        return Err(ForkError::Apply(format!(
            "requested height {height} is beyond the finalized tip {tip}"
        )));
    }
    let mut prev_height: Option<u64> = None;
    let mut prev_hash = Hash::zero();
    // Evidence keys are `(voter, height, round, vote-type)` tuples
    // (see `RealNode::applied_evidence`); each key slashes at most
    // once, exactly as in live replay.
    let mut applied_evidence: HashSet<_> = HashSet::new();
    for fin in blocks.iter().take((height + 1) as usize) {
        let header_height = fin.block.header.height;
        if Some(header_height) != prev_height.map(|h| h + 1).or(Some(0)) {
            return Err(ForkError::Apply(format!(
                "chain log gap: expected height {}, got {header_height}",
                prev_height.map(|h| h + 1).unwrap_or(0)
            )));
        }
        let ctx = BlockContext {
            chain_id: genesis.chain_id,
            prev_height,
            prev_hash,
        };
        state.apply_block(&fin.block, &ctx).map_err(|e| {
            ForkError::Apply(format!("height {header_height}: {e}"))
        })?;
        for ev in &fin.evidence {
            let key = ev.key();
            if !applied_evidence.insert(key) {
                continue;
            }
            sicash_consensus::slash_for_evidence(&mut state, &ev.first.vote.voter);
        }
        prev_hash = fin.block.header.hash();
        prev_height = Some(header_height);
    }
    let state_bytes = state.encode();
    let snapshot = ForkSnapshot {
        source_chain_id: genesis.chain_id,
        source_height: height,
        params,
        state_root: Hash::of(&state_bytes),
        state_bytes,
    };
    // The state root is SHA-256 of the bytes by construction;
    // `decode_state` + re-encode is the second check (it also
    // proves a fork node can actually rebuild this state).
    let _ = snapshot.decode_state()?;
    Ok(snapshot)
}

/// Build a fork genesis from a snapshot under a new chain id.
/// The genesis carries the snapshot (`snapshot <hex>` line) plus
/// the source chain's parameters, so a node initialized on it
/// restores the exported state exactly (same state root) under
/// the new chain id. Refuses a new chain id equal to the source
/// id or zero — a fork that reuses the old chain id is not a
/// fork, it is a silent split of the old chain.
pub fn build_fork_genesis(
    snapshot: &ForkSnapshot,
    new_chain_id: u64,
) -> Result<TestnetGenesis, ForkError> {
    if new_chain_id == 0 {
        return Err(ForkError::Parse(
            "fork chain id must be nonzero".to_string(),
        ));
    }
    if new_chain_id == snapshot.source_chain_id {
        return Err(ForkError::Verify(format!(
            "fork chain id {new_chain_id} equals the source chain id; \
             a fork MUST use a new chain id (ADR-056: a chain is identified by its genesis)"
        )));
    }
    // The snapshot bytes must decode + re-encode canonically
    // before they are baked into a genesis file.
    let _ = snapshot.decode_state()?;
    Ok(TestnetGenesis::new_with_snapshot(
        new_chain_id,
        snapshot.params,
        snapshot.state_bytes.clone(),
    ))
}

/// Render a fork genesis file: `chain_id`, the source chain's
/// `param` lines, an audit comment, and the `snapshot` line.
pub fn render_fork_genesis(snapshot: &ForkSnapshot, new_chain_id: u64) -> Result<String, ForkError> {
    let _ = build_fork_genesis(snapshot, new_chain_id)?;
    let mut out = String::new();
    out.push_str("# SICASH fork genesis (ADR-095).\n");
    out.push_str(&format!(
        "# Fork of chain {} at finalized height {} (state root {}).\n",
        snapshot.source_chain_id,
        snapshot.source_height,
        snapshot.state_root.to_hex()
    ));
    out.push_str("# The `snapshot` line carries the full exported state; a node\n");
    out.push_str("# initialized on this file restores it exactly (same state root)\n");
    out.push_str("# under the new chain id. Heights restart at 0 on the fork.\n");
    out.push_str(&format!("chain_id = {new_chain_id}\n"));
    out.push_str(&snapshot.params.render());
    out.push_str(&format!("snapshot {}\n", to_hex(&snapshot.state_bytes)));
    Ok(out)
}

/// Verify a fork genesis builds to exactly `expected_root`, and
/// (when a snapshot is given) that it carries exactly that
/// snapshot's state. Returns the built state's root on success.
pub fn verify_fork_genesis(
    genesis: &TestnetGenesis,
    expected_root: &Hash,
    snapshot: Option<&ForkSnapshot>,
) -> Result<Hash, ForkError> {
    if let Some(snap) = snapshot {
        if snap.state_root != *expected_root {
            return Err(ForkError::Verify(format!(
                "snapshot state_root {} does not match the expected root {}",
                snap.state_root.to_hex(),
                expected_root.to_hex()
            )));
        }
        let snap_state = snap.decode_state()?;
        let _ = snap_state;
        match &genesis.snapshot {
            None => {
                return Err(ForkError::Verify(
                    "genesis carries no snapshot line, but a snapshot was given for cross-check"
                        .to_string(),
                ))
            }
            Some(bytes) if bytes != &snap.state_bytes => {
                return Err(ForkError::Verify(
                    "genesis snapshot bytes differ from the given snapshot's state bytes"
                        .to_string(),
                ))
            }
            Some(_) => {}
        }
    }
    let state = genesis
        .into_state()
        .map_err(|e| ForkError::Apply(format!("genesis does not build: {e}")))?;
    let root = state.state_root();
    if root != *expected_root {
        return Err(ForkError::Verify(format!(
            "genesis state root {} does not match expected root {}",
            root.to_hex(),
            expected_root.to_hex()
        )));
    }
    Ok(root)
}

/// Summary counts for operator output (accounts, validators,
/// tasks, claims, points entries, epoch, transition state).
pub fn summarize(state: &State) -> String {
    format!(
        "accounts={} validators={} tasks={} claims={} points={} epoch={} transition={}",
        state.accounts.len(),
        state.validators.len(),
        state.tasks.len(),
        state.claims.len(),
        state.points.len(),
        state.current_epoch,
        match state.transition_height {
            Some(h) => format!("fired@{h}"),
            None => "pow".to_string(),
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{
        ClaimStatus, TaskParams, TaskStatus,
    };

    fn rich_state() -> State {
        let mut s = State::default();
        let pk_a = [0x11u8; 32];
        let pk_b = [0x22u8; 32];
        let addr_a = Address::from_pubkey(&pk_a);
        let addr_b = Address::from_pubkey(&pk_b);
        s.accounts.insert(
            addr_a,
            Account {
                balance: Amount(999_900),
                nonce: 7,
            },
        );
        s.accounts.insert(
            addr_b,
            Account {
                balance: Amount(500),
                nonce: 0,
            },
        );
        let mut rec_a = ValidatorRecord::new(addr_a, pk_a, 0);
        rec_a.bonded_stake = Amount(100);
        s.validators.insert(addr_a, rec_a);
        let mut rec_b = ValidatorRecord::new(addr_b, pk_b, 3);
        rec_b.bonded_stake = Amount(50);
        rec_b.unbonding_stake = Amount(20);
        rec_b.unbonding_complete_epoch = Some(5);
        s.validators.insert(addr_b, rec_b);
        s.current_epoch = 2;
        s.burns.mining = Amount(500);
        s.burns.fee = Amount(3);
        s.points.insert(addr_a, 4);
        s.epoch_points.insert((1, addr_a), 4);
        s.epoch_points.insert((2, addr_b), 1);
        s.difficulty_target = [0xAA; 32];
        s.solutions_in_epoch = 9;
        s.slashed_total = Amount(10);
        s.issued_total = Amount(7_200);
        s.halving_interval_epochs = 730;
        s.initial_pool_per_epoch = 14_384;
        s.epoch_length_blocks = 1_440;
        s.transition_height = Some(12_000);
        s.transition_stake_threshold = 100_000;
        s.transition_height_threshold = 43_200;
        // A task + a claim, so the VCR registries round-trip too.
        let spec = TaskSpec {
            params: TaskParams::HashPuzzle {
                target: Hash([0x01; 32]),
            },
        };
        let task = TaskRecord {
            id: TaskRecord::derive_id(&addr_a, 7, &spec),
            spec,
            creator: addr_a,
            status: TaskStatus::Open,
            created_epoch: 1,
        };
        let claim = ClaimRecord {
            id: ClaimRecord::derive_id(&task.id, &addr_b, b"evidence"),
            task_id: task.id,
            claimant: addr_b,
            evidence: b"evidence".to_vec(),
            status: ClaimStatus::Verified,
            reject_reason: None,
            points_awarded: 1,
            verified_by: Some(addr_a),
            dispute_count: 0,
            created_epoch: 1,
            verified_epoch: Some(2),
        };
        s.tasks.insert(task.id, task);
        s.claims.insert(claim.id, claim);
        s
    }

    #[test]
    fn decode_state_round_trips_a_rich_state() {
        let s = rich_state();
        let bytes = s.encode();
        let back = decode_state(&bytes).unwrap();
        assert_eq!(back.encode(), bytes);
        assert_eq!(back.state_root(), s.state_root());
        assert_eq!(back.accounts, s.accounts);
        assert_eq!(back.validators, s.validators);
        assert_eq!(back.tasks, s.tasks);
        assert_eq!(back.claims, s.claims);
        assert_eq!(back.points, s.points);
        assert_eq!(back.epoch_points, s.epoch_points);
        assert_eq!(back.bridge, s.bridge);
        assert_eq!(back.slashed_total, s.slashed_total);
        assert_eq!(back.issued_total, s.issued_total);
        assert_eq!(back.transition_height, Some(12_000));
    }

    #[test]
    fn decode_state_rejects_trailing_bytes_and_truncation() {
        let mut bytes = rich_state().encode();
        bytes.push(0x00);
        assert!(decode_state(&bytes).is_err());
        bytes.truncate(bytes.len() - 5);
        assert!(decode_state(&bytes).is_err());
        assert!(decode_state(&[]).is_err());
    }

    #[test]
    fn snapshot_render_parse_and_root_check() {
        let s = rich_state();
        let snap = ForkSnapshot {
            source_chain_id: 42,
            source_height: 9,
            params: GenesisParams::decided(),
            state_root: s.state_root(),
            state_bytes: s.encode(),
        };
        let text = snap.render();
        let back = ForkSnapshot::parse(&text).unwrap();
        assert_eq!(back.source_chain_id, 42);
        assert_eq!(back.source_height, 9);
        assert_eq!(back.state_root, snap.state_root);
        assert_eq!(back.state_bytes, snap.state_bytes);
        assert_eq!(back.params, GenesisParams::decided());
        assert_eq!(back.decode_state().unwrap().state_root(), s.state_root());
        // Tamper with the state bytes: the recorded root must
        // catch it at parse time.
        let tampered = text.replacen("state = ", "state = 00", 1);
        // (replacen on the hex prefix corrupts the payload; the
        // root check must fail — either as bad hex or as a root
        // mismatch.)
        assert!(ForkSnapshot::parse(&tampered).is_err());
        // Tamper with the recorded root instead: same outcome.
        let tampered_root = text.replace(&s.state_root().to_hex(), &Hash([0xEE; 32]).to_hex());
        assert!(ForkSnapshot::parse(&tampered_root).is_err());
    }

    #[test]
    fn fork_genesis_builds_to_the_same_root_under_a_new_chain_id() {
        let s = rich_state();
        let snap = ForkSnapshot {
            source_chain_id: 42,
            source_height: 9,
            params: GenesisParams::decided(),
            state_root: s.state_root(),
            state_bytes: s.encode(),
        };
        let text = render_fork_genesis(&snap, 43).unwrap();
        let genesis = TestnetGenesis::parse(&text).unwrap();
        assert_eq!(genesis.chain_id, 43);
        assert!(genesis.snapshot.is_some());
        let root = verify_fork_genesis(&genesis, &snap.state_root, Some(&snap)).unwrap();
        assert_eq!(root, snap.state_root);
        // A fork genesis built from the snapshot also verifies
        // without the snapshot file (root-only check).
        let root2 = verify_fork_genesis(&genesis, &snap.state_root, None).unwrap();
        assert_eq!(root2, snap.state_root);
    }

    #[test]
    fn make_fork_genesis_refuses_the_source_chain_id() {
        let s = rich_state();
        let snap = ForkSnapshot {
            source_chain_id: 42,
            source_height: 9,
            params: GenesisParams::decided(),
            state_root: s.state_root(),
            state_bytes: s.encode(),
        };
        assert!(build_fork_genesis(&snap, 42).is_err());
        assert!(build_fork_genesis(&snap, 0).is_err());
        assert!(build_fork_genesis(&snap, 43).is_ok());
    }

    #[test]
    fn verify_catches_a_wrong_expected_root() {
        let s = rich_state();
        let snap = ForkSnapshot {
            source_chain_id: 42,
            source_height: 9,
            params: GenesisParams::decided(),
            state_root: s.state_root(),
            state_bytes: s.encode(),
        };
        let text = render_fork_genesis(&snap, 43).unwrap();
        let genesis = TestnetGenesis::parse(&text).unwrap();
        assert!(verify_fork_genesis(&genesis, &Hash([0xEE; 32]), Some(&snap)).is_err());
        // A genesis whose snapshot bytes differ from the given
        // snapshot is rejected even when its own root matches.
        let mut other = rich_state();
        other.accounts.insert(
            Address::from_pubkey(&[0x33u8; 32]),
            Account {
                balance: Amount(1),
                nonce: 0,
            },
        );
        let other_snap = ForkSnapshot {
            source_chain_id: 42,
            source_height: 9,
            params: GenesisParams::decided(),
            state_root: other.state_root(),
            state_bytes: other.encode(),
        };
        assert!(verify_fork_genesis(&genesis, &snap.state_root, Some(&other_snap)).is_err());
    }

    #[test]
    fn genesis_with_snapshot_rejects_fund_lines() {
        let s = rich_state();
        let snap = ForkSnapshot {
            source_chain_id: 42,
            source_height: 9,
            params: GenesisParams::decided(),
            state_root: s.state_root(),
            state_bytes: s.encode(),
        };
        let mut text = render_fork_genesis(&snap, 43).unwrap();
        text.push_str("fund 0000000000000000000000000000000000000000000000000000000000000000 1\n");
        assert!(TestnetGenesis::parse(&text).is_err());
    }
}
