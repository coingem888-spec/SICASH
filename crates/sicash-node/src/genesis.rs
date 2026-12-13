//! Genesis file for a testnet: who holds what at block 0, and who
//! the initial validators are.
//!
//! Format (line-based, `#` comments, blank lines ignored):
//!
//! ```text
//! chain_id = 596...       # decimal, must match the node's config
//! param epoch-length-blocks 1440
//! param initial-pool-per-epoch 14384
//! fund <address-hex> <amount>
//! validator <pubkey-hex> <stake>
//! snapshot <hex>          # fork genesis only (ADR-095): canonical
//!                         # State::encode() bytes; restores the full
//!                         # exported state instead of fund/validator
//! ```
//!
//! `fund` lines build the `Genesis::initial_balances` map; each
//! `validator` line bonds that stake from the validator's own
//! funded account (the account must hold at least the stake —
//! `bond` enforces it, exactly as in the Phase 2 simulation
//! harness). The file is shared by every node of one testnet, so
//! every node builds the identical initial state; the file itself
//! is copied into each node's data directory at `init` time and
//! is the only source of genesis truth at `run` time.
//!
//! A `snapshot` line (Phase D, ADR-095) is the fork-genesis form:
//! it carries the full canonical state encoding exported from a
//! source chain at an agreed finalized height. When present,
//! `fund`/`validator` lines MUST be absent (the snapshot already
//! holds every balance and bond — mixing the two would be
//! ambiguous), and `into_state` restores the decoded state
//! instead of funding + bonding. The chain id is NOT part of the
//! state encoding, so the restored state has the same state root
//! under the fork's new chain id. The four state-carried
//! parameters (epoch length, halving interval, initial pool,
//! transition thresholds S/H) are cross-checked against the
//! file's `param` lines; a mismatch is an error, never silently
//! resolved in either direction.
//!
//! `param` lines (Phase 12, ADR-081) record the decided
//! mainnet parameters (epoch length, emission schedule,
//! transition trigger, burn, windows — see `GenesisParams`)
//! in the genesis file itself, so a fresh launch carries its
//! parameters in its genesis rather than in operator memory.
//! `param` line may be omitted: the missing value defaults
//! to the decided value (`GenesisParams::decided`). An unknown
//! `param` name or a bad value is a parse error, never silently
//! ignored. The parameters are APPLIED, not just recorded:
//! `TestnetGenesis` retains them on the struct and `into_state`
//! copies the five the state machine needs
//! (`halving_interval_epochs`, `initial_pool_per_epoch`,
//! `epoch_length_blocks`, `transition_stake_threshold`,
//! `transition_height_threshold`) into the core `Genesis`
//! (ADR-088, Phase 13) — the other parameters remain
//! compile-time constants in the state machine.
//!
//! The chain id is ALWAYS an input, never hardcoded: genesis
//! generation takes it as a parameter
//! (`render_genesis(chain_id, ...)`, `TestnetGenesis::new`)
//! and `parse` requires a `chain_id` line. The fresh-launch
//! chain id is a Boss decision; no value for it appears
//! anywhere in this file.
//!
//! There is no founder allocation anywhere here: a genesis file
//! is an explicit, inspectable input, and the real mainnet
//! genesis rules are blocker B1 (ADR-002). For the local testnet
//! the funding is valueless test funds, labelled as such.

use std::fs;
use std::path::Path;

use sicash_core::{from_hex, Address, Amount, Genesis};

/// The decided Phase 12 mainnet parameters, recorded in the
/// genesis file (`param` lines) — ADR-061–064, ADR-066–080.
/// All values are Boss decisions (2026-11-29); none is a
/// simulation placeholder. The fresh-launch chain id is NOT
/// one of these parameters: it is a separate Boss decision and
/// is supplied as the `chain_id` input, never stored here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenesisParams {
    /// Blocks per epoch (ADR-067/068): 1,440 = 1 day at
    /// 60 s/block.
    pub epoch_length_blocks: u64,
    /// Reward pool per epoch in the first era (ADR-071):
    /// 14,384/day. Halves every `halving_interval_epochs`.
    pub initial_pool_per_epoch: u64,
    /// Halving interval in epochs (ADR-070): 730 = 2 years.
    pub halving_interval_epochs: u64,
    /// Minimum bond to become a validator (ADR-080): 1,000.
    pub minimum_bond: u64,
    /// Bonded-stake threshold S of the hybrid transition
    /// trigger (ADR-063/080): 100,000.
    pub transition_stake_threshold: u64,
    /// Height H of the hybrid transition trigger (ADR-063/
    /// 080): 43,200 blocks (30 days).
    pub transition_height: u64,
    /// Initial validator-set cap at the transition (ADR-080):
    /// 100 validators.
    pub validator_cap: u64,
    /// Mining burn per solution, flat (ADR-072/073): 500.
    /// Anti-spam, not a supply sink.
    pub burn_per_solution: u64,
    /// Dispute window in epochs (ADR-028/076): 2.
    pub dispute_window_epochs: u64,
    /// Evidence window in epochs (ADR-078): 2.
    pub evidence_window_epochs: u64,
    /// Unbonding delay in epochs (ADR-009/079): 2.
    pub unbonding_delay_epochs: u64,
}

impl GenesisParams {
    /// The decided values (ADR-061–064, ADR-066–080).
    pub fn decided() -> Self {
        Self {
            epoch_length_blocks: 1_440,
            initial_pool_per_epoch: 14_384,
            halving_interval_epochs: 730,
            minimum_bond: 1_000,
            transition_stake_threshold: 100_000,
            transition_height: 43_200,
            validator_cap: 100,
            burn_per_solution: 500,
            dispute_window_epochs: 2,
            evidence_window_epochs: 2,
            unbonding_delay_epochs: 2,
        }
    }

    /// The B2 bootstrap length (ADR-066) is a RULE, not a
    /// constant: N = dispute window + 2. Under the decided
    /// values N = 4 epochs.
    pub fn bootstrap_epochs(&self) -> u64 {
        self.dispute_window_epochs + 2
    }

    /// The scheduled reward pool for `epoch` under the
    /// Bitcoin-style halving (ADR-069/070/071): the initial
    /// pool halved once per interval, integer (floor)
    /// division like Bitcoin. Era 13 pays 1/day; era 14+
    /// pays 0 (total converges to 20,996,990, under the
    /// 21,000,000 cap).
    pub fn scheduled_pool_for_epoch(&self, epoch: u64) -> u64 {
        // Defensive: `validate` rejects a zero interval at
        // parse time, but the fields are public — never
        // divide by zero on a hand-built value.
        if self.halving_interval_epochs == 0 {
            return 0;
        }
        let era = epoch / self.halving_interval_epochs;
        if era >= 64 {
            0
        } else {
            self.initial_pool_per_epoch >> era
        }
    }

    /// Render the `param` lines for a genesis file, in the
    /// fixed order below (field order is part of the file
    /// format: a generated file always lists them the same
    /// way). Fresh-launch generation API for the coordinator
    /// (wired at integration); exercised by unit tests.
    /// `#[allow(dead_code)]` because no CLI path generates a
    /// genesis file yet — see `render_genesis`.
    #[allow(dead_code)]
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (name, value) in self.as_pairs() {
            out.push_str(&format!("param {name} {value}\n"));
        }
        out
    }

    /// (name, value) pairs in render order. See `render` for
    /// the `#[allow(dead_code)]` note.
    #[allow(dead_code)]
    pub fn as_pairs(&self) -> [(&'static str, u64); 11] {
        [
            ("epoch-length-blocks", self.epoch_length_blocks),
            ("initial-pool-per-epoch", self.initial_pool_per_epoch),
            ("halving-interval-epochs", self.halving_interval_epochs),
            ("minimum-bond", self.minimum_bond),
            (
                "transition-stake-threshold",
                self.transition_stake_threshold,
            ),
            ("transition-height", self.transition_height),
            ("validator-cap", self.validator_cap),
            ("burn-per-solution", self.burn_per_solution),
            ("dispute-window-epochs", self.dispute_window_epochs),
            ("evidence-window-epochs", self.evidence_window_epochs),
            ("unbonding-delay-epochs", self.unbonding_delay_epochs),
        ]
    }

    /// Set one parameter by its file name. Unknown names are
    /// rejected — a typo in a genesis file must fail loudly,
    /// never silently fall back to the default.
    fn set(&mut self, name: &str, value: u64, line: usize) -> Result<(), GenesisError> {
        match name {
            "epoch-length-blocks" => self.epoch_length_blocks = value,
            "initial-pool-per-epoch" => self.initial_pool_per_epoch = value,
            "halving-interval-epochs" => self.halving_interval_epochs = value,
            "minimum-bond" => self.minimum_bond = value,
            "transition-stake-threshold" => self.transition_stake_threshold = value,
            "transition-height" => self.transition_height = value,
            "validator-cap" => self.validator_cap = value,
            "burn-per-solution" => self.burn_per_solution = value,
            "dispute-window-epochs" => self.dispute_window_epochs = value,
            "evidence-window-epochs" => self.evidence_window_epochs = value,
            "unbonding-delay-epochs" => self.unbonding_delay_epochs = value,
            other => {
                return Err(GenesisError::Parse {
                    line,
                    reason: format!("unknown genesis parameter '{other}'"),
                })
            }
        }
        Ok(())
    }

    /// Validate the parameters (audit R10): every parameter
    /// must be non-zero. Zero is invalid for each of them —
    /// an epoch length or halving interval of 0 divides by
    /// zero in the epoch/emission math, a validator cap of
    /// 0 empties the post-transition set, a zero pool or
    /// burn removes the reward/anti-spam mechanism the
    /// parameter exists for, zero transition thresholds
    /// fire the transition at genesis, and zero windows
    /// make evidence inadmissible / unbonding instant. A
    /// genesis file must fail loudly on any of these rather
    /// than start a chain whose parameters say one thing
    /// and run another.
    pub fn validate(&self) -> Result<(), GenesisError> {
        for (name, value) in self.as_pairs() {
            if value == 0 {
                return Err(GenesisError::Parse {
                    line: 0,
                    reason: format!(
                        "genesis parameter '{name}' must be non-zero (zero is invalid for this parameter)"
                    ),
                });
            }
        }
        Ok(())
    }

    /// Parse the `param` lines of genesis file text. Missing
    /// lines default to the decided values. A duplicate line
    /// for one parameter is an error (two values for one
    /// parameter is ambiguous — the file must say one thing).
    pub fn parse_from_text(text: &str) -> Result<Self, GenesisError> {
        let mut params = Self::decided();
        let mut seen: Vec<&str> = Vec::new();
        for (lineno, raw) in text.lines().enumerate() {
            let line = lineno + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            if parts.next().unwrap_or("") != "param" {
                continue;
            }
            let name = parts.next().ok_or_else(|| GenesisError::Parse {
                line,
                reason: "param needs <name> <value>".to_string(),
            })?;
            if seen.contains(&name) {
                return Err(GenesisError::Parse {
                    line,
                    reason: format!("duplicate genesis parameter '{name}'"),
                });
            }
            seen.push(name);
            let value = parts.next().ok_or_else(|| GenesisError::Parse {
                line,
                reason: "param needs <name> <value>".to_string(),
            })?;
            let value = value.parse::<u64>().map_err(|_| GenesisError::Parse {
                line,
                reason: format!("'{value}' is not a non-negative integer"),
            })?;
            reject_extra_tokens(&mut parts, line, "param")?;
            params.set(name, value, line)?;
        }
        params.validate()?;
        Ok(params)
    }
}

/// Reject tokens after a line's expected fields (audit
/// R10): silently ignoring them lets a genesis file say
/// one thing and mean another. A trailing `#` comment is
/// still allowed (it starts a comment, it is not data).
fn reject_extra_tokens(
    parts: &mut std::str::SplitWhitespace<'_>,
    line: usize,
    keyword: &str,
) -> Result<(), GenesisError> {
    if let Some(extra) = parts.next() {
        if !extra.starts_with('#') {
            return Err(GenesisError::Parse {
                line,
                reason: format!("unexpected extra token '{extra}' after {keyword} fields"),
            });
        }
    }
    Ok(())
}

impl Default for GenesisParams {
    fn default() -> Self {
        Self::decided()
    }
}

/// Generate genesis file text for a fresh launch. The chain id
/// is an INPUT parameter: the caller supplies it (for the
/// fresh launch, the value Boss decides — it is never
/// hardcoded here). `funds` and `validators` are in file
/// order; `params` are rendered first, after the chain id.
/// Fresh-launch generation API for the coordinator (wired at
/// integration); exercised by unit tests. `#[allow(dead_code)]`
/// because no CLI path generates a genesis file yet.
#[allow(dead_code)]
pub fn render_genesis(
    chain_id: u64,
    funds: &[(Address, Amount)],
    validators: &[([u8; 32], Amount)],
    params: &GenesisParams,
) -> String {
    use sicash_core::to_hex;
    let mut out = String::new();
    out.push_str(&format!("chain_id = {chain_id}\n"));
    out.push_str(&params.render());
    for (addr, amount) in funds {
        out.push_str(&format!("fund {} {}\n", to_hex(&addr.0), amount.0));
    }
    for (pk, stake) in validators {
        out.push_str(&format!("validator {} {}\n", to_hex(pk), stake.0));
    }
    out
}

/// A parsed genesis file: funding plus validator bonds.
///
/// A fork genesis (ADR-095) instead carries `snapshot`: the full
/// exported state. The two forms are exclusive — see
/// `TestnetGenesis::parse_with_params`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestnetGenesis {
    /// Chain id (must match the node's config).
    pub chain_id: u64,
    /// (address, amount) funding lines, in file order.
    pub funds: Vec<(Address, Amount)>,
    /// (public key, stake) validator lines, in file order.
    pub validators: Vec<([u8; 32], Amount)>,
    /// Canonical `State::encode()` bytes from a `snapshot` line
    /// (fork genesis only, ADR-095). `None` for an ordinary
    /// genesis; `Some` means `into_state` restores this state
    /// instead of funding + bonding.
    pub snapshot: Option<Vec<u8>>,
    /// Decided protocol parameters (Phase 12): the `param`
    /// lines of the genesis file, or the decided values when
    /// a line is absent. Retained on the struct so the node
    /// can read them (`epoch_length_blocks` drives the epoch
    /// advance; the emission parameters go into the state).
    /// A genesis file with non-decided params is a test-only
    /// chain — the decided values are the only mainnet ones.
    pub params: GenesisParams,
}

/// Genesis file failures.
#[derive(Debug)]
pub enum GenesisError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// A line could not be parsed.
    Parse { line: usize, reason: String },
    /// `chain_id` is missing or zero.
    BadChainId,
}

impl std::fmt::Display for GenesisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GenesisError::Io(e) => write!(f, "genesis I/O error: {e}"),
            GenesisError::Parse { line, reason } => {
                write!(f, "genesis line {line}: {reason}")
            }
            GenesisError::BadChainId => {
                write!(f, "genesis chain_id is missing or zero")
            }
        }
    }
}

impl std::error::Error for GenesisError {}

impl From<std::io::Error> for GenesisError {
    fn from(e: std::io::Error) -> Self {
        GenesisError::Io(e)
    }
}

fn parse_hex32(s: &str, line: usize) -> Result<[u8; 32], GenesisError> {
    let bytes = from_hex(s).map_err(|e| GenesisError::Parse {
        line,
        reason: format!("bad hex: {e}"),
    })?;
    if bytes.len() != 32 {
        return Err(GenesisError::Parse {
            line,
            reason: format!("expected 32 bytes, found {}", bytes.len()),
        });
    }
    Ok(bytes.try_into().unwrap())
}

fn parse_amount(s: &str, line: usize) -> Result<Amount, GenesisError> {
    s.parse::<u128>()
        .map(Amount)
        .map_err(|_| GenesisError::Parse {
            line,
            reason: format!("'{s}' is not a non-negative integer"),
        })
}

impl TestnetGenesis {
    /// Build a genesis value directly. The chain id is an
    /// input parameter — callers supply it (for a fresh
    /// launch, the value Boss decides); it is never
    /// hardcoded here or anywhere in this crate.
    /// `#[allow(dead_code)]` because the parser builds via
    /// `new_with_snapshot_or_plain` now (a snapshot genesis
    /// has no funds); this stays the plain constructor for
    /// fresh-launch generation (see `render_genesis`).
    #[allow(dead_code)]
    pub fn new(
        chain_id: u64,
        funds: Vec<(Address, Amount)>,
        validators: Vec<([u8; 32], Amount)>,
        params: GenesisParams,
    ) -> Self {
        Self {
            chain_id,
            funds,
            validators,
            snapshot: None,
            params,
        }
    }

    /// Build a fork genesis value directly (ADR-095): a new
    /// chain id, the source chain's parameters, and the
    /// exported state bytes. `crate::fork::build_fork_genesis`
    /// is the validated constructor (it refuses the source
    /// chain id and checks the snapshot round-trips); this is
    /// the plain struct builder underneath it.
    pub fn new_with_snapshot(
        chain_id: u64,
        params: GenesisParams,
        snapshot: Vec<u8>,
    ) -> Self {
        Self {
            chain_id,
            funds: Vec::new(),
            validators: Vec::new(),
            snapshot: Some(snapshot),
            params,
        }
    }

    /// Internal constructor for the parser: `snapshot` is
    /// `Some` for a fork genesis, `None` for an ordinary one.
    fn new_with_snapshot_or_plain(
        chain_id: u64,
        funds: Vec<(Address, Amount)>,
        validators: Vec<([u8; 32], Amount)>,
        params: GenesisParams,
        snapshot: Option<Vec<u8>>,
    ) -> Self {
        Self {
            chain_id,
            funds,
            validators,
            snapshot,
            params,
        }
    }

    /// Parse genesis file text. `param` lines are validated
    /// (unknown name / bad value / duplicate is an error) and
    /// retained on the returned struct (`params`); missing
    /// lines default to the decided values
    /// (`GenesisParams::decided`). Use `parse_with_params`
    /// when the parameters are needed separately.
    pub fn parse(text: &str) -> Result<Self, GenesisError> {
        let (g, _) = Self::parse_with_params(text)?;
        Ok(g)
    }

    /// Parse genesis file text, returning the genesis and
    /// its recorded parameters together. Missing `param`
    /// lines default to the decided values
    /// (`GenesisParams::decided`).
    pub fn parse_with_params(text: &str) -> Result<(Self, GenesisParams), GenesisError> {
        let params = GenesisParams::parse_from_text(text)?;
        let mut chain_id: Option<u64> = None;
        let mut funds = Vec::new();
        let mut validators = Vec::new();
        let mut snapshot: Option<Vec<u8>> = None;
        for (lineno, raw) in text.lines().enumerate() {
            let line = lineno + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let keyword = parts.next().unwrap_or("");
            match keyword {
                "chain_id" => {
                    // Audit R10: a second chain_id line used
                    // to win silently. One chain, one id.
                    if chain_id.is_some() {
                        return Err(GenesisError::Parse {
                            line,
                            reason: "duplicate chain_id line".to_string(),
                        });
                    }
                    // `chain_id = <n>` or `chain_id <n>`.
                    let rest = parts.collect::<Vec<_>>().join(" ");
                    let value = rest
                        .trim()
                        .strip_prefix('=')
                        .map(|s| s.trim())
                        .unwrap_or(rest.trim());
                    chain_id = Some(value.parse::<u64>().map_err(|_| GenesisError::Parse {
                        line,
                        reason: format!("'{value}' is not a non-negative integer"),
                    })?);
                }
                "param" => {
                    // Validated by `GenesisParams::parse_from_text`
                    // above and retained on the struct as `params`.
                }
                "fund" => {
                    let addr = parts.next().ok_or_else(|| GenesisError::Parse {
                        line,
                        reason: "fund needs <address-hex> <amount>".to_string(),
                    })?;
                    let amount = parts.next().ok_or_else(|| GenesisError::Parse {
                        line,
                        reason: "fund needs <address-hex> <amount>".to_string(),
                    })?;
                    reject_extra_tokens(&mut parts, line, "fund")?;
                    let addr = Address(parse_hex32(addr, line)?);
                    // Audit R10: a duplicate fund for one
                    // address used to overwrite silently in
                    // `into_state` (insert into the balance
                    // map) — neither summed nor rejected.
                    if funds.iter().any(|(a, _)| *a == addr) {
                        return Err(GenesisError::Parse {
                            line,
                            reason: format!(
                                "duplicate fund line for address {}",
                                sicash_core::to_hex(&addr.0)
                            ),
                        });
                    }
                    funds.push((addr, parse_amount(amount, line)?));
                }
                "validator" => {
                    let pk = parts.next().ok_or_else(|| GenesisError::Parse {
                        line,
                        reason: "validator needs <pubkey-hex> <stake>".to_string(),
                    })?;
                    let stake = parts.next().ok_or_else(|| GenesisError::Parse {
                        line,
                        reason: "validator needs <pubkey-hex> <stake>".to_string(),
                    })?;
                    reject_extra_tokens(&mut parts, line, "validator")?;
                    let pk = parse_hex32(pk, line)?;
                    // Audit R10: a duplicate validator line
                    // for one pubkey is ambiguous (two bonds
                    // for one validator) — reject it.
                    if validators.iter().any(|(k, _)| *k == pk) {
                        return Err(GenesisError::Parse {
                            line,
                            reason: format!(
                                "duplicate validator line for pubkey {}",
                                sicash_core::to_hex(&pk)
                            ),
                        });
                    }
                    validators.push((pk, parse_amount(stake, line)?));
                }
                "snapshot" => {
                    // ADR-095 (fork genesis): the full exported
                    // state, hex of the canonical encoding. One
                    // line only — two snapshots would be ambiguous.
                    if snapshot.is_some() {
                        return Err(GenesisError::Parse {
                            line,
                            reason: "duplicate snapshot line".to_string(),
                        });
                    }
                    let hex = parts.next().ok_or_else(|| GenesisError::Parse {
                        line,
                        reason: "snapshot needs <state-hex>".to_string(),
                    })?;
                    reject_extra_tokens(&mut parts, line, "snapshot")?;
                    let bytes = from_hex(hex).map_err(|e| GenesisError::Parse {
                        line,
                        reason: format!("snapshot is not hex: {e}"),
                    })?;
                    snapshot = Some(bytes);
                }
                other => {
                    return Err(GenesisError::Parse {
                        line,
                        reason: format!("unknown keyword '{other}'"),
                    })
                }
            }
        }
        let chain_id = chain_id.ok_or(GenesisError::BadChainId)?;
        if chain_id == 0 {
            return Err(GenesisError::BadChainId);
        }
        // A snapshot genesis carries no fund/validator lines:
        // the snapshot already holds every balance and bond.
        if snapshot.is_some() && (!funds.is_empty() || !validators.is_empty()) {
            return Err(GenesisError::Parse {
                line: 0,
                reason: "a genesis with a snapshot line must not also have fund/validator lines".to_string(),
            });
        }
        // Parse-time gate (ADR-095): a snapshot line must decode
        // to a canonical state here, with the full detail in the
        // error — `into_state` cannot carry that detail (core's
        // `StateError` has no generic genesis variant), so the
        // parse is where a bad snapshot is rejected.
        if let Some(bytes) = &snapshot {
            let state = crate::fork::decode_state(bytes).map_err(|e| GenesisError::Parse {
                line: 0,
                reason: format!("snapshot does not decode to a canonical state: {e}"),
            })?;
            if state.encode() != *bytes {
                return Err(GenesisError::Parse {
                    line: 0,
                    reason: "snapshot bytes are not canonical: decode + re-encode differs"
                        .to_string(),
                });
            }
        }
        Ok((Self::new_with_snapshot_or_plain(chain_id, funds, validators, params, snapshot), params))
    }

    /// Load from a file.
    pub fn load(path: &Path) -> Result<Self, GenesisError> {
        let text = fs::read_to_string(path)?;
        Self::parse(&text)
    }

    /// Load from a file, returning the genesis and its
    /// recorded parameters together.
    pub fn load_with_params(path: &Path) -> Result<(Self, GenesisParams), GenesisError> {
        let text = fs::read_to_string(path)?;
        Self::parse_with_params(&text)
    }

    /// Build the initial state: funded accounts, then each
    /// validator's bond (the bond requires the account to hold at
    /// least the stake — enforced by `State::bond`, exactly as in
    /// the Phase 2 simulation harness).
    ///
    /// Fork genesis (ADR-095): when a `snapshot` line is present,
    /// the exported state is restored instead. The four
    /// state-carried parameters (epoch length, halving interval,
    /// initial pool, transition thresholds S/H) are cross-checked
    /// against this file's `param` lines — a mismatch is an
    /// error, because the file and the state must say one thing.
    ///
    /// Error carrier (wart, recorded in ADR-095): core's
    /// `StateError` has no generic genesis variant, so a snapshot
    /// failure here is reported as `InvalidTransaction(
    /// InvalidTaskSpec(..))`. The real gate is the parse-time
    /// check in `parse_with_params` (which returns the full
    /// `GenesisError::Parse` detail); a failure here would mean
    /// the bytes changed between parse and build, which cannot
    /// happen for a parsed file.
    pub fn into_state(&self) -> Result<sicash_core::State, sicash_core::StateError> {
        if let Some(bytes) = &self.snapshot {
            let mut state = crate::fork::decode_state(bytes).map_err(|_| {
                sicash_core::StateError::InvalidTransaction(
                    sicash_core::ValidationError::InvalidTaskSpec(
                        "fork snapshot does not decode",
                    ),
                )
            })?;
            // Cross-check the state-carried parameters against
            // the file's param lines (naming trap, contract §2:
            // `GenesisParams::transition_height` is the H
            // THRESHOLD; `State::transition_height` is the
            // FIRED height).
            let mismatch = |what: &'static str| {
                sicash_core::StateError::InvalidTransaction(
                    sicash_core::ValidationError::InvalidTaskSpec(what),
                )
            };
            if state.epoch_length_blocks != self.params.epoch_length_blocks {
                return Err(mismatch(
                    "fork snapshot epoch length disagrees with the genesis param lines",
                ));
            }
            if state.halving_interval_epochs != self.params.halving_interval_epochs {
                return Err(mismatch(
                    "fork snapshot halving interval disagrees with the genesis param lines",
                ));
            }
            if state.initial_pool_per_epoch != self.params.initial_pool_per_epoch {
                return Err(mismatch(
                    "fork snapshot initial pool disagrees with the genesis param lines",
                ));
            }
            if state.transition_stake_threshold != self.params.transition_stake_threshold {
                return Err(mismatch(
                    "fork snapshot transition stake threshold disagrees with the genesis param lines",
                ));
            }
            if state.transition_height_threshold != self.params.transition_height {
                return Err(mismatch(
                    "fork snapshot transition height threshold disagrees with the genesis param lines",
                ));
            }
            // The restored state belongs to THIS (fork) chain
            // (audit fix E-10): the snapshot bytes carry no
            // chain id (the encoding excludes it so the root
            // survives the fork boundary), so the state's chain
            // id is set from this genesis file. Without it the
            // state machine would refuse this chain's own
            // blocks and bridge transitions.
            state.chain_id = self.chain_id;
            return Ok(state);
        }
        let mut genesis = Genesis::empty(self.chain_id);
        // Phase 12: the emission parameters come from this
        // genesis's recorded params (decided values unless
        // the file overrode them for a test chain).
        genesis.halving_interval_epochs = self.params.halving_interval_epochs;
        genesis.initial_pool_per_epoch = self.params.initial_pool_per_epoch;
        // Phase 12: the epoch length comes from the params too,
        // so the proposer and every validator advance on the
        // same schedule (ADR-088 — a mismatch here is a
        // consensus split at the first epoch boundary).
        genesis.epoch_length_blocks = self.params.epoch_length_blocks;
        // Phase 13: the hybrid transition thresholds S and H
        // come from the params too (same pattern). A test
        // genesis may shorten them (W4's testnet uses S = 100,
        // H = 200) so the transition is reachable locally; the
        // decided values are the only mainnet ones. NOTE the
        // naming trap (contract §2): `GenesisParams::
        // transition_height` is the H THRESHOLD; `State::
        // transition_height` is the FIRED height.
        genesis.transition_stake_threshold = self.params.transition_stake_threshold;
        genesis.transition_height_threshold = self.params.transition_height;
        // Phase 13: the transition thresholds come from the
        // params too (ADR-063/080). Naming warning: the param
        // is called `transition_height` in the file format but
        // it is the H THRESHOLD, not the fired height.
        genesis.transition_stake_threshold = self.params.transition_stake_threshold;
        genesis.transition_height_threshold = self.params.transition_height;
        for (addr, amount) in &self.funds {
            genesis.initial_balances.insert(*addr, *amount);
        }
        let mut state = genesis.into_state();
        for (pk, stake) in &self.validators {
            let addr = Address::from_pubkey(pk);
            state.bond(&addr, pk, *stake)?;
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::to_hex;

    fn sample_text() -> String {
        let pk = [0x11u8; 32];
        let addr = Address::from_pubkey(&pk);
        format!(
            "# comment\n\nchain_id = 42\nfund {} 1000000\nvalidator {} 100\n",
            to_hex(&addr.0),
            to_hex(&pk)
        )
    }

    #[test]
    fn parse_fields() {
        let g = TestnetGenesis::parse(&sample_text()).unwrap();
        assert_eq!(g.chain_id, 42);
        assert_eq!(g.funds.len(), 1);
        assert_eq!(g.funds[0].1, Amount(1_000_000));
        assert_eq!(g.validators.len(), 1);
        assert_eq!(g.validators[0].1, Amount(100));
        // Re-parsing the same text gives the same value.
        assert_eq!(TestnetGenesis::parse(&sample_text()).unwrap(), g);
    }

    #[test]
    fn into_state_funds_and_bonds() {
        let g = TestnetGenesis::parse(&sample_text()).unwrap();
        let state = g.into_state().unwrap();
        let pk = [0x11u8; 32];
        let addr = Address::from_pubkey(&pk);
        assert_eq!(state.balance(&addr), Amount(1_000_000 - 100));
        assert_eq!(state.total_bonded_stake(), Amount(100));
        assert_eq!(state.bonded_validators().len(), 1);
    }

    #[test]
    fn into_state_rejects_unfunded_bond() {
        let text = format!("chain_id = 42\nvalidator {} 100\n", to_hex(&[0x11u8; 32]));
        let g = TestnetGenesis::parse(&text).unwrap();
        // No fund line: the account does not exist, so bond fails.
        assert!(g.into_state().is_err());
    }

    #[test]
    fn parse_rejects_bad_lines() {
        assert!(matches!(
            TestnetGenesis::parse("chain_id = 0\n"),
            Err(GenesisError::BadChainId)
        ));
        assert!(matches!(
            TestnetGenesis::parse("fund 00 10\n"),
            Err(GenesisError::Parse { .. })
        ));
        assert!(matches!(
            TestnetGenesis::parse("chain_id = 42\nwat 1 2\n"),
            Err(GenesisError::Parse { .. })
        ));
    }

    // Phase 12 (ADR-081): the decided parameters, their file
    // form, and the chain-id-as-input generation helper.

    #[test]
    fn decided_params_match_adrs() {
        // ADR-067/068 (epoch), ADR-069/070/071 (emission),
        // ADR-072/073 (burn), ADR-076/078/079 (windows),
        // ADR-080 (bond / transition / cap).
        let p = GenesisParams::decided();
        assert_eq!(p.epoch_length_blocks, 1_440);
        assert_eq!(p.initial_pool_per_epoch, 14_384);
        assert_eq!(p.halving_interval_epochs, 730);
        assert_eq!(p.minimum_bond, 1_000);
        assert_eq!(p.transition_stake_threshold, 100_000);
        assert_eq!(p.transition_height, 43_200);
        assert_eq!(p.validator_cap, 100);
        assert_eq!(p.burn_per_solution, 500);
        assert_eq!(p.dispute_window_epochs, 2);
        assert_eq!(p.evidence_window_epochs, 2);
        assert_eq!(p.unbonding_delay_epochs, 2);
        // B2 bootstrap length is a rule (window + 2), not a
        // constant (ADR-066): 4 epochs under decided values.
        assert_eq!(p.bootstrap_epochs(), 4);
    }

    #[test]
    fn scheduled_pool_halves_per_era() {
        let p = GenesisParams::decided();
        assert_eq!(p.scheduled_pool_for_epoch(0), 14_384);
        assert_eq!(p.scheduled_pool_for_epoch(729), 14_384);
        assert_eq!(p.scheduled_pool_for_epoch(730), 7_192);
        assert_eq!(p.scheduled_pool_for_epoch(1_460), 3_596);
        // Era 13 pays 1/day; era 14+ pays 0 (ADR-071: total
        // converges to 20,996,990, under the 21,000,000 cap).
        assert_eq!(p.scheduled_pool_for_epoch(730 * 13), 1);
        assert_eq!(p.scheduled_pool_for_epoch(730 * 14), 0);
    }

    #[test]
    fn params_parse_defaults_and_overrides() {
        // No param lines: every value is the decided one.
        let (g, p) = TestnetGenesis::parse_with_params(&sample_text()).unwrap();
        assert_eq!(g.chain_id, 42);
        assert_eq!(p, GenesisParams::decided());
        // One override: only that value changes.
        let text = "chain_id = 42\nparam burn-per-solution 100\n";
        let (_, p) = TestnetGenesis::parse_with_params(text).unwrap();
        assert_eq!(p.burn_per_solution, 100);
        assert_eq!(p.epoch_length_blocks, 1_440);
        // Unknown name, bad value, duplicate: all errors.
        assert!(TestnetGenesis::parse_with_params("chain_id = 42\nparam nope 1\n").is_err());
        assert!(
            TestnetGenesis::parse_with_params("chain_id = 42\nparam burn-per-solution xx\n")
                .is_err()
        );
        assert!(TestnetGenesis::parse_with_params(
            "chain_id = 42\nparam burn-per-solution 1\nparam burn-per-solution 2\n"
        )
        .is_err());
    }

    #[test]
    fn parse_rejects_zero_params_duplicates_and_extra_tokens() {
        // Audit R10: zero parameters, duplicate
        // chain_id/fund/validator lines, and stray tokens
        // all fail loudly instead of silently winning or
        // being ignored.
        for param in [
            "epoch-length-blocks",
            "initial-pool-per-epoch",
            "halving-interval-epochs",
            "minimum-bond",
            "transition-stake-threshold",
            "transition-height",
            "validator-cap",
            "burn-per-solution",
            "dispute-window-epochs",
            "evidence-window-epochs",
            "unbonding-delay-epochs",
        ] {
            let text = format!("chain_id = 42\nparam {param} 0\n");
            assert!(
                TestnetGenesis::parse(&text).is_err(),
                "param {param} 0 must be rejected"
            );
        }
        assert!(TestnetGenesis::parse("chain_id = 42\nchain_id = 43\n").is_err());
        let pk = [0x11u8; 32];
        let addr = Address::from_pubkey(&pk);
        let dup_fund = format!(
            "chain_id = 42\nfund {} 10\nfund {} 20\n",
            to_hex(&addr.0),
            to_hex(&addr.0)
        );
        assert!(TestnetGenesis::parse(&dup_fund).is_err());
        let dup_val = format!(
            "chain_id = 42\nfund {} 1000\nvalidator {} 100\nvalidator {} 200\n",
            to_hex(&addr.0),
            to_hex(&pk),
            to_hex(&pk)
        );
        assert!(TestnetGenesis::parse(&dup_val).is_err());
        let extra = format!(
            "chain_id = 42\nfund {} 10 trailing\n",
            to_hex(&addr.0)
        );
        assert!(TestnetGenesis::parse(&extra).is_err());
        // A trailing comment is still fine.
        let commented = format!(
            "chain_id = 42\nfund {} 10 # operator note\n",
            to_hex(&addr.0)
        );
        assert!(TestnetGenesis::parse(&commented).is_ok());
        // The halving math never divides by zero even on a
        // hand-built zero interval.
        let mut p = GenesisParams::decided();
        p.halving_interval_epochs = 0;
        assert_eq!(p.scheduled_pool_for_epoch(10), 0);
        assert!(p.validate().is_err());
    }

    #[test]
    fn render_genesis_round_trips_with_chain_id_input() {
        // The chain id is an input parameter, never hardcoded:
        // the same generator renders any chain id.
        let pk = [0x11u8; 32];
        let addr = Address::from_pubkey(&pk);
        for chain_id in [42u64, 6001401926297059331u64] {
            let text = render_genesis(
                chain_id,
                &[(addr, Amount(1_000_000))],
                &[(pk, Amount(100))],
                &GenesisParams::decided(),
            );
            let (g, p) = TestnetGenesis::parse_with_params(&text).unwrap();
            assert_eq!(g.chain_id, chain_id);
            assert_eq!(p, GenesisParams::decided());
            assert_eq!(g.funds.len(), 1);
            assert_eq!(g.validators.len(), 1);
            // The rendered text carries the decided params.
            assert!(text.contains("param epoch-length-blocks 1440"));
            assert!(text.contains("param transition-height 43200"));
        }
    }
}
