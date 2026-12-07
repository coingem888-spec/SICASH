//! SICASH RandomX proof-of-work: seed-epoch mining and verification.
//!
//! RandomX is the PoW algorithm for SICASH (ADR-061). There is no
//! SHA-256d PoW and no ChainLat here: a block is valid only when the
//! RandomX hash of its header (plus nonce) is below the block target.
//!
//! This crate is the ONLY place that touches RandomX. `sicash-core`
//! keeps exactly two external dependencies (`sha2`, `ed25519-dalek`)
//! and must never depend on consensus, networking, or the node, so
//! the PoW lives here, behind a minimal API the node wires in:
//!
//! * [`seed_for_epoch`] / [`epoch_for_height`] — the seed-epoch
//!   design. RandomX initialises its cache (and dataset) from a
//!   seed key; the seed changes every [`SEED_EPOCH_BLOCKS`] blocks,
//!   so every miner and verifier on the same height derives the
//!   same seed deterministically. The seed is SHA-256 of a domain
//!   string plus the epoch number (little-endian).
//! * [`PowMiner`] — finds a nonce whose RandomX hash meets the
//!   target. Light mode (cache-only VM) mines correctly on any
//!   machine; full mode (2 GiB dataset VM) is faster and is what a
//!   production miner runs.
//! * [`PowVerifier`] — checks one candidate header + nonce against
//!   the target with a light (cache-only) VM. One hash, no dataset,
//!   deterministic.
//!
//! PoW input bytes: `header || nonce_le`. `header` is the canonical
//! block-header encoding WITHOUT the nonce (the coordinator wires
//! `BlockHeader::encode()` here); the 8-byte little-endian nonce is
//! appended by this crate, so miner and verifier always agree
//! byte-for-byte.
//!
//! Target comparison follows the SICASH convention already used by
//! `sicash-core::meets_difficulty`: hash and target are 32-byte
//! BIG-ENDIAN integers and the hash wins when `hash < target`.
//! (Monero compares little-endian; SICASH does not — consistency
//! with the rest of the protocol wins over Monero compatibility.)
//!
//! Flags: VMs are created with `RandomXFlag::get_recommended_flags()`
//! (JIT + hard AES when the CPU supports them), falling back to
//! `FLAG_DEFAULT` if the recommended set fails. No large-page
//! assumption is made: the recommended flags are what the CPU
//! reports, and RandomX falls back to regular pages on its own.
//!
//! Performance on the dev VM (measured 2026-11-30, release build):
//! one light-mode hash costs ~130 ms with the recommended flags
//! (~730 ms with `FLAG_DEFAULT` — the JIT is worth ~5.6x), so the
//! suite's mining tests use a deliberately tiny 4-bit target
//! (~16 hashes expected). Cache/VM setup is sub-second. Full-mode
//! mining needs the ~2.1 GiB dataset on top of this; the dataset
//! path is implemented but not exercised in the default suite (see
//! the ignored `full_dataset_miner_hashes` test).

use std::error::Error;
use std::fmt;

use randomx_rs::{RandomXCache, RandomXDataset, RandomXFlag, RandomXVM};
use sha2::{Digest, Sha256};

/// Number of blocks per RandomX seed epoch.
///
/// PROVISIONAL — mirrors Monero's 2048-block seed rotation. This is
/// an implementation parameter, not a decided mainnet value: the
/// coordinator (or Boss) confirms it before any mainnet use. The
/// mechanism (seed changes per epoch, derived deterministically)
/// does not depend on the exact number.
pub const SEED_EPOCH_BLOCKS: u64 = 2048;

/// RandomX hash size in bytes (32).
pub const HASH_SIZE: usize = 32;

/// Nonce size in bytes (u64, little-endian).
pub const NONCE_SIZE: usize = 8;

/// Domain string for seed derivation. Bumped if the derivation ever
/// changes, so old and new seeds can never collide.
const SEED_DOMAIN: &[u8] = b"sicash-randomx-seed/v1";

/// Errors from PoW setup, mining, and verification.
#[derive(Debug)]
pub enum PowError {
    /// The RandomX library reported a failure (allocation, VM
    /// creation, or hashing).
    RandomX(randomx_rs::RandomXError),
    /// A caller-supplied argument is invalid (empty seed, empty
    /// header, wrong-length target, ...).
    InvalidInput(String),
}

impl fmt::Display for PowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PowError::RandomX(e) => write!(f, "RandomX error: {e}"),
            PowError::InvalidInput(msg) => write!(f, "invalid PoW input: {msg}"),
        }
    }
}

impl Error for PowError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            PowError::RandomX(e) => Some(e),
            PowError::InvalidInput(_) => None,
        }
    }
}

impl From<randomx_rs::RandomXError> for PowError {
    fn from(e: randomx_rs::RandomXError) -> Self {
        PowError::RandomX(e)
    }
}

/// The RandomX seed key for a seed epoch.
///
/// SHA-256(`"sicash-randomx-seed/v1" || epoch_le_bytes`).
/// Deterministic: same epoch, same seed, on every machine.
pub fn seed_for_epoch(epoch: u64) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(SEED_DOMAIN);
    hasher.update(epoch.to_le_bytes());
    hasher.finalize().into()
}

/// The seed epoch a block height belongs to: `height / SEED_EPOCH_BLOCKS`.
pub fn epoch_for_height(height: u64) -> u64 {
    height / SEED_EPOCH_BLOCKS
}

/// The RandomX seed key for a block height (via its seed epoch).
pub fn seed_for_height(height: u64) -> [u8; 32] {
    seed_for_epoch(epoch_for_height(height))
}

/// The exact bytes RandomX hashes for a header + nonce: the header
/// bytes followed by the 8-byte little-endian nonce.
pub fn pow_input(header: &[u8], nonce: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(header.len() + NONCE_SIZE);
    out.extend_from_slice(header);
    out.extend_from_slice(&nonce.to_le_bytes());
    out
}

/// True when `hash < target`, both 32-byte big-endian integers — the
/// same winning condition as `sicash-core::meets_difficulty`.
pub fn hash_meets_target(hash: &[u8; 32], target: &[u8; 32]) -> bool {
    hash.as_slice() < target.as_slice()
}

/// A mined solution: the nonce that won, and the RandomX hash it
/// produced for the mined header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinedSolution {
    /// The winning nonce.
    pub nonce: u64,
    /// `RandomX(header || nonce_le)`; guaranteed `< target` at mine time.
    pub hash: [u8; 32],
}

fn recommended_flags() -> RandomXFlag {
    RandomXFlag::get_recommended_flags()
}

/// Create a cache-only (light) VM for `seed`, trying the recommended
/// flags first and falling back to `FLAG_DEFAULT`.
fn new_light_vm(seed: &[u8]) -> Result<(RandomXVM, RandomXCache), PowError> {
    if seed.is_empty() {
        return Err(PowError::InvalidInput("seed is empty".to_string()));
    }
    let cache = RandomXCache::new(recommended_flags(), seed)?;
    match RandomXVM::new(recommended_flags(), Some(cache.clone()), None) {
        Ok(vm) => Ok((vm, cache)),
        Err(_) => {
            // Recommended flags (e.g. JIT) failed on this machine;
            // plain flags always work on a supported CPU.
            let cache = RandomXCache::new(RandomXFlag::FLAG_DEFAULT, seed)?;
            let vm = RandomXVM::new(RandomXFlag::FLAG_DEFAULT, Some(cache.clone()), None)?;
            Ok((vm, cache))
        }
    }
}

fn hash_with_vm(vm: &RandomXVM, header: &[u8], nonce: u64) -> Result<[u8; 32], PowError> {
    if header.is_empty() {
        return Err(PowError::InvalidInput("header is empty".to_string()));
    }
    let input = pow_input(header, nonce);
    let out = vm.calculate_hash(&input)?;
    let hash: [u8; 32] = out
        .try_into()
        .map_err(|_| PowError::RandomX(randomx_rs::RandomXError::Other(
            "RandomX returned a hash of the wrong length".to_string(),
        )))?;
    Ok(hash)
}

/// Finds nonces whose RandomX hash meets the block target.
///
/// Light mode (cache-only VM) is correct everywhere and is what the
/// tests use. Full mode builds the ~2 GiB dataset and hashes faster;
/// it needs ~2.1 GiB of free RAM and is for production miners, not
/// for verification — verifiers never need the dataset.
pub struct PowMiner {
    vm: RandomXVM,
    // Kept alive: the VM borrows the cache/dataset memory.
    #[allow(dead_code)]
    cache: RandomXCache,
    #[allow(dead_code)]
    dataset: Option<RandomXDataset>,
}

impl PowMiner {
    /// Light miner for an explicit seed: cache-only VM.
    pub fn new_light(seed: &[u8]) -> Result<Self, PowError> {
        let (vm, cache) = new_light_vm(seed)?;
        Ok(Self { vm, cache, dataset: None })
    }

    /// Light miner for a block height (seed from its seed epoch).
    pub fn for_height_light(height: u64) -> Result<Self, PowError> {
        Self::new_light(&seed_for_height(height))
    }

    /// Full miner for an explicit seed: dataset VM (~2.1 GiB RAM).
    /// Dataset initialisation takes a while (tens of seconds) and
    /// allocates the full dataset; call once and reuse the miner.
    pub fn new_full(seed: &[u8]) -> Result<Self, PowError> {
        if seed.is_empty() {
            return Err(PowError::InvalidInput("seed is empty".to_string()));
        }
        let flags = recommended_flags() | RandomXFlag::FLAG_FULL_MEM;
        let cache = RandomXCache::new(flags, seed)?;
        let dataset = RandomXDataset::new(flags, cache.clone(), 0)?;
        let vm = match RandomXVM::new(flags, Some(cache.clone()), Some(dataset.clone())) {
            Ok(vm) => vm,
            Err(_) => {
                let flags = RandomXFlag::FLAG_DEFAULT | RandomXFlag::FLAG_FULL_MEM;
                let cache = RandomXCache::new(flags, seed)?;
                let dataset = RandomXDataset::new(flags, cache.clone(), 0)?;
                RandomXVM::new(flags, Some(cache.clone()), Some(dataset.clone()))?
            }
        };
        Ok(Self { vm, cache, dataset: Some(dataset) })
    }

    /// Full miner for a block height (seed from its seed epoch).
    pub fn for_height_full(height: u64) -> Result<Self, PowError> {
        Self::new_full(&seed_for_height(height))
    }

    /// The RandomX hash of `header || nonce_le` under this miner's seed.
    pub fn hash(&self, header: &[u8], nonce: u64) -> Result<[u8; 32], PowError> {
        hash_with_vm(&self.vm, header, nonce)
    }

    /// Search nonces from `start_nonce`, testing at most
    /// `max_iterations` of them, and return the first whose hash
    /// meets `target`. Returns `Ok(None)` when the budget is
    /// exhausted without a solution — the caller retries with a new
    /// start nonce (or a new header). Deterministic for a fixed
    /// header, target, and start nonce.
    pub fn mine(
        &self,
        header: &[u8],
        target: &[u8; 32],
        start_nonce: u64,
        max_iterations: u64,
    ) -> Result<Option<MinedSolution>, PowError> {
        if header.is_empty() {
            return Err(PowError::InvalidInput("header is empty".to_string()));
        }
        let mut nonce = start_nonce;
        for _ in 0..max_iterations {
            let hash = self.hash(header, nonce)?;
            if hash_meets_target(&hash, target) {
                return Ok(Some(MinedSolution { nonce, hash }));
            }
            nonce = match nonce.checked_add(1) {
                Some(n) => n,
                None => break, // Nonce space exhausted.
            };
        }
        Ok(None)
    }
}

/// Verifies PoW candidates with a light (cache-only) VM: one hash,
/// no dataset, deterministic.
///
/// A verifier is bound to one seed epoch. The node keeps one per
/// current epoch and rebuilds it at epoch boundaries (cache init
/// costs ~1 s; the VM itself is then cheap per hash).
pub struct PowVerifier {
    vm: RandomXVM,
    // Kept alive: the VM borrows the cache memory.
    #[allow(dead_code)]
    cache: RandomXCache,
}

impl PowVerifier {
    /// Verifier for an explicit seed.
    pub fn new(seed: &[u8]) -> Result<Self, PowError> {
        let (vm, cache) = new_light_vm(seed)?;
        Ok(Self { vm, cache })
    }

    /// Verifier for a block height (seed from its seed epoch).
    pub fn for_height(height: u64) -> Result<Self, PowError> {
        Self::new(&seed_for_height(height))
    }

    /// The RandomX hash of `header || nonce_le` under this verifier's seed.
    pub fn hash(&self, header: &[u8], nonce: u64) -> Result<[u8; 32], PowError> {
        hash_with_vm(&self.vm, header, nonce)
    }

    /// True exactly when `RandomX(header || nonce_le) < target`
    /// (big-endian) under this verifier's seed. Any change to the
    /// header bytes, the nonce, the target, or the seed changes the
    /// outcome: a tampered candidate fails.
    pub fn verify(
        &self,
        header: &[u8],
        nonce: u64,
        target: &[u8; 32],
    ) -> Result<bool, PowError> {
        let hash = self.hash(header, nonce)?;
        Ok(hash_meets_target(&hash, target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loose test target: 4 leading zero bits (`2^252`), so a
    /// solution is expected after ~16 hashes. Deliberately tiny:
    /// a light-mode RandomX hash costs ~130 ms on this VM (see
    /// the suite-time note in the crate docs), so an 8-bit target
    /// (~256 hashes) made each mining test take ~35 s. The target
    /// is a test parameter, not a protocol value.
    fn test_target_4bit() -> [u8; 32] {
        let mut t = [0u8; 32];
        t[0] = 0x10;
        t
    }

    fn test_header() -> Vec<u8> {
        // A fixed 32-byte stand-in for a canonical header encoding.
        // Real headers come from `BlockHeader::encode()` (coordinator
        // wiring); the PoW only needs opaque bytes + nonce.
        (0u8..32).collect()
    }

    #[test]
    fn seed_epoch_derivation_is_deterministic() {
        assert_eq!(seed_for_epoch(0), seed_for_epoch(0));
        assert_eq!(seed_for_epoch(7), seed_for_epoch(7));
        assert_ne!(seed_for_epoch(0), seed_for_epoch(1));
        assert_ne!(seed_for_epoch(1), seed_for_epoch(2));
        // No seed is degenerate.
        assert!(seed_for_epoch(0).iter().any(|&b| b != 0));
    }

    #[test]
    fn epoch_for_height_boundaries() {
        assert_eq!(epoch_for_height(0), 0);
        assert_eq!(epoch_for_height(SEED_EPOCH_BLOCKS - 1), 0);
        assert_eq!(epoch_for_height(SEED_EPOCH_BLOCKS), 1);
        assert_eq!(epoch_for_height(2 * SEED_EPOCH_BLOCKS), 2);
        assert_eq!(seed_for_height(0), seed_for_epoch(0));
        assert_eq!(seed_for_height(SEED_EPOCH_BLOCKS), seed_for_epoch(1));
    }

    #[test]
    fn pow_input_appends_nonce_little_endian() {
        let header = [0xAA, 0xBB];
        let input = pow_input(&header, 0x0102030405060708);
        assert_eq!(input, vec![0xAA, 0xBB, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]);
        assert_eq!(input.len(), header.len() + NONCE_SIZE);
    }

    #[test]
    fn target_comparison_is_big_endian_hash_lt_target() {
        let mut hash = [0u8; 32];
        let mut target = [0u8; 32];
        target[0] = 0x01;
        // Zero hash meets any non-zero target.
        assert!(hash_meets_target(&hash, &target));
        // Hash equal to the target does not meet it (strict <).
        hash[0] = 0x01;
        assert!(!hash_meets_target(&hash, &target));
        // Hash above the target does not meet it.
        hash[0] = 0x02;
        assert!(!hash_meets_target(&hash, &target));
        // Nothing meets the all-zero target.
        assert!(!hash_meets_target(&[0u8; 32], &[0u8; 32]));
        // Any hash meets the all-ones target (unless it is all-ones).
        assert!(hash_meets_target(&[0u8; 32], &[0xFFu8; 32]));
        assert!(!hash_meets_target(&[0xFFu8; 32], &[0xFFu8; 32]));
    }

    #[test]
    fn empty_seed_and_header_are_rejected() {
        assert!(PowMiner::new_light(&[]).is_err());
        assert!(PowVerifier::new(&[]).is_err());
        let miner = PowMiner::for_height_light(0).unwrap();
        assert!(miner.hash(&[], 0).is_err());
        assert!(miner.mine(&[], &test_target_4bit(), 0, 10).is_err());
        let verifier = PowVerifier::for_height(0).unwrap();
        assert!(verifier.verify(&[], 0, &test_target_4bit()).is_err());
    }

    #[test]
    fn mined_block_verifies() {
        let header = test_header();
        let target = test_target_4bit();
        let miner = PowMiner::for_height_light(0).unwrap();
        let solution = miner
            .mine(&header, &target, 0, 100_000)
            .unwrap()
            .expect("4-bit target should solve within 100k iterations");
        assert!(hash_meets_target(&solution.hash, &target));
        // The miner's own hash for that nonce matches the solution.
        assert_eq!(miner.hash(&header, solution.nonce).unwrap(), solution.hash);
        // A fresh verifier for the same height agrees, and its hash
        // for the same input is identical (deterministic across VMs).
        let verifier = PowVerifier::for_height(0).unwrap();
        assert_eq!(verifier.hash(&header, solution.nonce).unwrap(), solution.hash);
        assert!(verifier.verify(&header, solution.nonce, &target).unwrap());
    }

    #[test]
    fn tampered_nonce_fails_verification() {
        let header = test_header();
        let target = test_target_4bit();
        let miner = PowMiner::for_height_light(0).unwrap();
        let solution = miner
            .mine(&header, &target, 0, 100_000)
            .unwrap()
            .expect("4-bit target should solve within 100k iterations");
        let verifier = PowVerifier::for_height(0).unwrap();
        assert!(verifier.verify(&header, solution.nonce, &target).unwrap());
        assert!(!verifier
            .verify(&header, solution.nonce.wrapping_add(1), &target)
            .unwrap());
    }

    #[test]
    fn tampered_header_fails_verification() {
        let header = test_header();
        let target = test_target_4bit();
        let miner = PowMiner::for_height_light(0).unwrap();
        let solution = miner
            .mine(&header, &target, 0, 100_000)
            .unwrap()
            .expect("4-bit target should solve within 100k iterations");
        let verifier = PowVerifier::for_height(0).unwrap();
        assert!(verifier.verify(&header, solution.nonce, &target).unwrap());
        let mut bad_header = header.clone();
        bad_header[0] ^= 0xFF;
        assert!(!verifier.verify(&bad_header, solution.nonce, &target).unwrap());
        let mut bad_header2 = header.clone();
        *bad_header2.last_mut().unwrap() ^= 0x01;
        assert!(!verifier.verify(&bad_header2, solution.nonce, &target).unwrap());
    }

    #[test]
    fn tampered_target_fails_verification() {
        let header = test_header();
        let target = test_target_4bit();
        let miner = PowMiner::for_height_light(0).unwrap();
        let solution = miner
            .mine(&header, &target, 0, 100_000)
            .unwrap()
            .expect("4-bit target should solve within 100k iterations");
        let verifier = PowVerifier::for_height(0).unwrap();
        assert!(verifier.verify(&header, solution.nonce, &target).unwrap());
        // A target tightened to exactly the mined hash rejects it:
        // the winning condition is strict (`hash < target`), so
        // `hash < hash` is false. Deterministic, no probability.
        assert!(!verifier
            .verify(&header, solution.nonce, &solution.hash)
            .unwrap());
        // The all-zero target rejects every hash, deterministically.
        assert!(!verifier
            .verify(&header, solution.nonce, &[0u8; 32])
            .unwrap());
        // A looser target still accepts it (target direction sane).
        assert!(verifier
            .verify(&header, solution.nonce, &[0xFFu8; 32])
            .unwrap());
    }

    #[test]
    fn wrong_seed_epoch_fails_verification() {
        let header = test_header();
        let target = test_target_4bit();
        let miner = PowMiner::for_height_light(0).unwrap();
        let solution = miner
            .mine(&header, &target, 0, 100_000)
            .unwrap()
            .expect("4-bit target should solve within 100k iterations");
        // Verifier on the next seed epoch uses a different seed, so
        // the same header + nonce hashes differently and fails.
        let other_epoch = PowVerifier::for_height(SEED_EPOCH_BLOCKS).unwrap();
        assert!(!other_epoch
            .verify(&header, solution.nonce, &target)
            .unwrap());
    }

    #[test]
    fn mine_budget_exhaustion_returns_none() {
        let header = test_header();
        // An unattainable target (all-zero) never solves, however
        // many iterations are tried; the miner must return None,
        // not loop forever.
        let miner = PowMiner::for_height_light(0).unwrap();
        assert_eq!(
            miner.mine(&header, &[0u8; 32], 0, 50).unwrap(),
            None
        );
    }

    /// Full-dataset miner: builds the ~2.1 GiB RandomX dataset.
    /// Ignored by default — it needs ~2.1 GiB free RAM and tens of
    /// seconds for dataset init, which the small dev VM may not have.
    /// Run explicitly with `cargo test -p sicash-pow -- --ignored`.
    #[test]
    #[ignore]
    fn full_dataset_miner_hashes() {
        let header = test_header();
        let target = test_target_4bit();
        let miner = PowMiner::for_height_full(0).unwrap();
        let solution = miner
            .mine(&header, &target, 0, 100_000)
            .unwrap()
            .expect("4-bit target should solve within 100k iterations");
        // Full-mem and light VMs must agree on the hash: same seed,
        // same input, same RandomX result.
        let verifier = PowVerifier::for_height(0).unwrap();
        assert_eq!(verifier.hash(&header, solution.nonce).unwrap(), solution.hash);
        assert!(verifier.verify(&header, solution.nonce, &target).unwrap());
    }
}
