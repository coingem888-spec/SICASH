//! The testnet faucet (Phase 9, ADR-046).
//!
//! The faucet is deliberately NOT a network service and NOT a
//! protocol feature. It is a CLI command (`sicash-node faucet`)
//! that signs a plain `Transfer` from a dedicated faucet key —
//! the same transaction path any operator uses, through the same
//! mempool and state machine. There is no privileged mint, no
//! faucet transaction type, and no on-chain faucet account with
//! special powers: the faucet account is an ordinary account
//! funded in the public-testnet genesis, and when its balance
//! runs out the faucet stops working until the testnet is
//! re-genesis'd (a deliberate property — test tokens are
//! worthless and the faucet is rate-limited, not infinite).
//!
//! Rate limiting lives in a local state file
//! (`faucet-state.txt` in the faucet operator's data directory),
//! not on-chain: the chain cannot tell one drip from any other
//! transfer, and putting faucet policy in consensus would make
//! the faucet a protocol rule. The limits:
//! - at most `FAUCET_MAX_DRIP` test tokens per drip
//!   (default `FAUCET_DEFAULT_AMOUNT`);
//! - one drip per address per `FAUCET_COOLDOWN_SECS` (24 h);
//! - at most `FAUCET_DAILY_CAP` test tokens per UTC day across
//!   all recipients.
//!
//! The state file is append-only in spirit (one `drip` line per
//! successful drip) but is rewritten on each drip, keeping only
//! the last two days of lines: older lines can never affect a
//! decision (the cooldown is 24 h, the cap is today's total),
//! so the file stays bounded. A drip is recorded only AFTER
//! the transfer is accepted by the mempool — a failed submit
//! never consumes the recipient's cooldown. Writers serialise
//! through `FaucetLock` (ADR-118): the CLI holds an exclusive
//! `flock` on `faucet-state.txt.lock` across load → decide →
//! submit → record → save, so two concurrent drips can never
//! both pass `decide` against the same state.

use std::fs::{self, File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// Default drip size, in test tokens.
pub const FAUCET_DEFAULT_AMOUNT: u128 = 1_000;
/// Largest single drip, in test tokens.
pub const FAUCET_MAX_DRIP: u128 = 1_000;
/// One drip per address per this many seconds (24 h).
pub const FAUCET_COOLDOWN_SECS: u64 = 86_400;
/// Largest total dripped per UTC day, in test tokens.
pub const FAUCET_DAILY_CAP: u128 = 100_000;
/// Faucet state file name inside the data directory.
pub const FAUCET_STATE_NAME: &str = "faucet-state.txt";
/// Seconds of history the state file keeps (2 days: the
/// cooldown window plus one day of margin).
const KEEP_SECS: u64 = 2 * FAUCET_COOLDOWN_SECS;

/// One recorded drip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drip {
    /// Recipient address (lowercase hex).
    pub address: String,
    /// Unix seconds the drip was submitted.
    pub at: u64,
    /// Amount dripped.
    pub amount: u128,
}

/// The faucet's local rate-limit state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaucetState {
    pub drips: Vec<Drip>,
}

/// Faucet state lock file name inside the data directory.
pub const FAUCET_LOCK_NAME: &str = "faucet-state.txt.lock";

/// An exclusive advisory file lock (`flock(2)`) on the faucet
/// state, held across load → decide → submit → record → save
/// (ADR-118).
///
/// Two `sicash-node faucet` processes — the faucet service plus
/// a manual operator drip, or two service requests racing — must
/// never interleave that sequence: both could `decide` OK
/// against the same state and both drip, breaking the
/// per-address cooldown and the daily cap. `save` alone is
/// atomic (temp file + rename) but atomicity is not
/// serialisation — the check-then-record window is the race, so
/// the lock, not the rename, closes it.
///
/// The lock is advisory and local to one machine: it serialises
/// writers that share this data directory, which is exactly the
/// faucet service's deployment (one datadir, one faucet key).
/// It is released when the guard is dropped — closing the fd
/// releases a `flock` lock; an explicit `LOCK_UN` is issued
/// first so the release does not depend on drop order. A
/// crashed holder releases the lock when the OS closes its fd,
/// so a dead process can never wedge the faucet.
pub struct FaucetLock {
    file: File,
}

impl FaucetLock {
    /// Path of the lock file inside a data directory.
    pub fn path_in(datadir: &Path) -> PathBuf {
        datadir.join(FAUCET_LOCK_NAME)
    }

    /// Acquire the lock, blocking until the previous holder
    /// releases it. Creates the lock file if it does not exist.
    pub fn acquire(datadir: &Path) -> Result<Self, FaucetError> {
        match Self::acquire_inner(datadir, false)? {
            Some(lock) => Ok(lock),
            None => Err(FaucetError::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "faucet lock unexpectedly unavailable",
            ))),
        }
    }

    /// Try to acquire the lock without blocking. Returns
    /// `Ok(None)` if another process currently holds it.
    /// Test-only; the CLI and the service use `acquire`.
    #[cfg(test)]
    pub fn try_acquire(datadir: &Path) -> Result<Option<Self>, FaucetError> {
        Self::acquire_inner(datadir, true)
    }

    fn acquire_inner(datadir: &Path, nonblocking: bool) -> Result<Option<Self>, FaucetError> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .open(Self::path_in(datadir))?;
        let mut op = libc::LOCK_EX;
        if nonblocking {
            op |= libc::LOCK_NB;
        }
        // SAFETY: `flock` on a fd we own, with a valid op flag.
        let rc = unsafe { libc::flock(file.as_raw_fd(), op) };
        if rc != 0 {
            let e = std::io::Error::last_os_error();
            if nonblocking && e.kind() == std::io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(FaucetError::Io(e));
        }
        Ok(Some(Self { file }))
    }
}

impl Drop for FaucetLock {
    fn drop(&mut self) {
        // SAFETY: `flock` on a fd we own. The result is ignored:
        // closing the fd releases the lock regardless.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
#[derive(Debug)]
pub enum FaucetError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// A state-file line could not be parsed.
    Parse { line: usize, reason: String },
    /// The drip violates a rate limit (message states the rule).
    RateLimited(String),
}

impl std::fmt::Display for FaucetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FaucetError::Io(e) => write!(f, "faucet I/O error: {e}"),
            FaucetError::Parse { line, reason } => {
                write!(f, "faucet state line {line}: {reason}")
            }
            FaucetError::RateLimited(m) => write!(f, "faucet rate limit: {m}"),
        }
    }
}

impl std::error::Error for FaucetError {}

impl From<std::io::Error> for FaucetError {
    fn from(e: std::io::Error) -> Self {
        FaucetError::Io(e)
    }
}

/// UTC-day start (unix seconds) for a timestamp.
fn day_start(unix_secs: u64) -> u64 {
    unix_secs - (unix_secs % FAUCET_COOLDOWN_SECS)
}

impl FaucetState {
    /// Empty state (no drips yet).
    pub fn new() -> Self {
        Self::default()
    }

    /// Decide whether a drip is allowed. Pure: no I/O, no clock
    /// reads — `now` is an explicit input, so the rule is
    /// testable and the decision is attributable to one moment.
    pub fn decide(&self, address: &str, amount: u128, now: u64) -> Result<(), FaucetError> {
        if amount == 0 {
            return Err(FaucetError::RateLimited(
                "drip amount must be greater than 0".to_string(),
            ));
        }
        if amount > FAUCET_MAX_DRIP {
            return Err(FaucetError::RateLimited(format!(
                "drip amount {amount} exceeds the per-drip maximum {FAUCET_MAX_DRIP}"
            )));
        }
        for drip in &self.drips {
            if drip.address == address && now < drip.at.saturating_add(FAUCET_COOLDOWN_SECS) {
                let wait = drip.at.saturating_add(FAUCET_COOLDOWN_SECS) - now;
                return Err(FaucetError::RateLimited(format!(
                    "address {address} already received a drip; next drip in {wait}s"
                )));
            }
        }
        let today = day_start(now);
        let spent_today: u128 = self
            .drips
            .iter()
            .filter(|d| d.at >= today)
            .map(|d| d.amount)
            .sum();
        if spent_today.saturating_add(amount) > FAUCET_DAILY_CAP {
            return Err(FaucetError::RateLimited(format!(
                "daily faucet cap {FAUCET_DAILY_CAP} would be exceeded (already dripped {spent_today} today)"
            )));
        }
        Ok(())
    }

    /// Record a drip that was accepted by the mempool. Callers
    /// must call `decide` first and `save` after.
    pub fn record(&mut self, address: &str, amount: u128, now: u64) {
        self.drips.push(Drip {
            address: address.to_string(),
            amount,
            at: now,
        });
    }

    /// Render the state file, keeping only the last two days of
    /// drips (older lines can never affect a decision).
    pub fn render(&self, now: u64) -> String {
        let mut out = String::from(
            "# SICASH faucet drip log (TEST tokens only — worthless by design).\n\
             # One line per drip: drip <address-hex> <unix-secs> <amount>\n",
        );
        let cutoff = now.saturating_sub(KEEP_SECS);
        for drip in &self.drips {
            if drip.at >= cutoff {
                out.push_str(&format!(
                    "drip {} {} {}\n",
                    drip.address, drip.at, drip.amount
                ));
            }
        }
        out
    }

    /// Parse state file text.
    pub fn parse(text: &str) -> Result<Self, FaucetError> {
        let mut drips = Vec::new();
        for (lineno, raw) in text.lines().enumerate() {
            let line = lineno + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            match parts.next().unwrap_or("") {
                "drip" => {
                    let address = parts.next().ok_or_else(|| FaucetError::Parse {
                        line,
                        reason: "drip needs <address-hex> <unix-secs> <amount>".to_string(),
                    })?;
                    let at = parts.next().ok_or_else(|| FaucetError::Parse {
                        line,
                        reason: "drip needs <address-hex> <unix-secs> <amount>".to_string(),
                    })?;
                    let amount = parts.next().ok_or_else(|| FaucetError::Parse {
                        line,
                        reason: "drip needs <address-hex> <unix-secs> <amount>".to_string(),
                    })?;
                    if parts.next().is_some() {
                        return Err(FaucetError::Parse {
                            line,
                            reason: "trailing fields after drip amount".to_string(),
                        });
                    }
                    let at = at.parse::<u64>().map_err(|_| FaucetError::Parse {
                        line,
                        reason: format!("'{at}' is not a non-negative integer"),
                    })?;
                    let amount = amount.parse::<u128>().map_err(|_| FaucetError::Parse {
                        line,
                        reason: format!("'{amount}' is not a non-negative integer"),
                    })?;
                    drips.push(Drip {
                        address: address.to_string(),
                        at,
                        amount,
                    });
                }
                other => {
                    return Err(FaucetError::Parse {
                        line,
                        reason: format!("unknown keyword '{other}'"),
                    })
                }
            }
        }
        Ok(Self { drips })
    }

    /// Load the state file; a missing file means "no drips yet".
    pub fn load(path: &Path) -> Result<Self, FaucetError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(e) => Err(FaucetError::Io(e)),
        }
    }

    /// Save the state file atomically (temp file + rename).
    pub fn save(&self, path: &Path, now: u64) -> Result<(), FaucetError> {
        let tmp = path.with_extension("txt.tmp");
        fs::write(&tmp, self.render(now))?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// State file path inside a data directory.
    pub fn path_in(datadir: &Path) -> PathBuf {
        datadir.join(FAUCET_STATE_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(b: &str) -> String {
        b.to_string()
    }

    #[test]
    fn first_drip_is_allowed_up_to_the_max() {
        let s = FaucetState::new();
        assert!(s.decide(&addr("aa"), 1, 1_800_000_000).is_ok());
        assert!(s
            .decide(&addr("aa"), FAUCET_MAX_DRIP, 1_800_000_000)
            .is_ok());
        assert!(s
            .decide(&addr("aa"), FAUCET_MAX_DRIP + 1, 1_800_000_000)
            .is_err());
        assert!(s.decide(&addr("aa"), 0, 1_800_000_000).is_err());
    }

    #[test]
    fn same_address_must_wait_out_the_cooldown() {
        let mut s = FaucetState::new();
        let now = 1_800_000_000;
        s.record(&addr("aa"), 1_000, now);
        // One second before the cooldown ends: refused.
        assert!(s
            .decide(&addr("aa"), 1_000, now + FAUCET_COOLDOWN_SECS - 1)
            .is_err());
        // At exactly the cooldown end: allowed.
        assert!(s
            .decide(&addr("aa"), 1_000, now + FAUCET_COOLDOWN_SECS)
            .is_ok());
        // A different address is unaffected.
        assert!(s.decide(&addr("bb"), 1_000, now + 1).is_ok());
    }

    #[test]
    fn daily_cap_blocks_further_drips_but_not_tomorrow() {
        let mut s = FaucetState::new();
        let now = 1_800_000_000;
        // Fill the day: 100 drips of 1,000 to 100 addresses.
        for i in 0..100u32 {
            s.record(&format!("addr{i:03}"), FAUCET_MAX_DRIP, now);
        }
        assert!(s.decide(&addr("new"), 1, now).is_err());
        // Tomorrow the cap resets.
        assert!(s
            .decide(&addr("new"), 1, now + FAUCET_COOLDOWN_SECS)
            .is_ok());
    }

    #[test]
    fn render_prunes_lines_older_than_two_days() {
        let mut s = FaucetState::new();
        let now = 1_800_000_000;
        s.record(&addr("old"), 1_000, now - 3 * FAUCET_COOLDOWN_SECS);
        s.record(&addr("recent"), 1_000, now - 100);
        let text = s.render(now);
        assert!(!text.contains("old"));
        assert!(text.contains("recent"));
        // A re-parse sees only the kept lines.
        let back = FaucetState::parse(&text).unwrap();
        assert_eq!(back.drips.len(), 1);
        assert_eq!(back.drips[0].address, "recent");
    }

    #[test]
    fn parse_rejects_bad_lines() {
        assert!(FaucetState::parse("drip aa notanumber 5\n").is_err());
        assert!(FaucetState::parse("drip aa 5\n").is_err());
        assert!(FaucetState::parse("wat aa 5 5\n").is_err());
        assert!(FaucetState::parse("drip aa 5 5 extra\n").is_err());
        // Comments and blank lines are fine.
        assert!(FaucetState::parse("# c\n\ndrip aa 5 5\n").is_ok());
    }

    #[test]
    fn lock_is_exclusive_across_handles() {
        // ADR-118: a second handle cannot take the lock while the
        // first holds it, and can take it once the first drops.
        let dir = std::env::temp_dir()
            .join(format!("sicash-test-faucet-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let first = FaucetLock::acquire(&dir).unwrap();
        assert!(FaucetLock::try_acquire(&dir).unwrap().is_none());
        drop(first);
        assert!(FaucetLock::try_acquire(&dir).unwrap().is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decide_record_save_under_lock_roundtrips() {
        // The guarded sequence, as `cmd_faucet` runs it: lock,
        // load, decide, record, save — then a second holder sees
        // the recorded drip and the cooldown applies.
        let dir = std::env::temp_dir().join(format!(
            "sicash-test-faucet-lock-seq-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = FaucetState::path_in(&dir);
        let now = 1_800_000_000;
        {
            let _lock = FaucetLock::acquire(&dir).unwrap();
            let mut s = FaucetState::load(&path).unwrap();
            assert!(s.decide(&addr("aa"), 1_000, now).is_ok());
            s.record(&addr("aa"), 1_000, now);
            s.save(&path, now).unwrap();
        }
        {
            let _lock = FaucetLock::acquire(&dir).unwrap();
            let s = FaucetState::load(&path).unwrap();
            assert!(s.decide(&addr("aa"), 1_000, now + 1).is_err());
            assert!(s.decide(&addr("bb"), 1_000, now + 1).is_ok());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_roundtrip_in_tempdir() {
        let dir = std::env::temp_dir().join(format!("sicash-test-faucet-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = FaucetState::path_in(&dir);
        // Missing file loads as empty.
        assert_eq!(FaucetState::load(&path).unwrap(), FaucetState::new());
        let mut s = FaucetState::new();
        s.record(&addr("aa"), 1_000, 1_800_000_000);
        s.save(&path, 1_800_000_000).unwrap();
        let back = FaucetState::load(&path).unwrap();
        assert_eq!(back, s);
        let _ = fs::remove_dir_all(&dir);
    }
}
