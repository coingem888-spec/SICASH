//! Node persistence: an append-only log of finalized blocks plus
//! a human-readable status file.
//!
//! Design (ADR-018): the node never serializes its whole state.
//! Instead, every finalized block is appended to `chain.log` as
//! `length(u32 BE) || FinalizedBlock` (canonical encoding) and
//! the log is replayed from the genesis state on startup. The
//! replay applies each block through the same code path as live
//! finalization (`State::apply_block` + slashes from the block's
//! evidence, ADR-015), so a restarted node lands on exactly the
//! state its peers have — there is no separate snapshot format
//! to drift from the live path.
//!
//! Crash safety: a block is appended (and the file synced) *before*
//! the node advances its engine past that height, so a crash can
//! lose at most the heights after the last logged block — and
//! those are re-synced from peers. A torn tail (a partial record
//! from a crash mid-write) is truncated on load: the log is only
//! ever read up to the last complete record, and the truncated
//! heights are re-synced.
//!
//! `status.json` is a small operator-facing file, updated after
//! every finalized height (atomic write via temp file + rename):
//! `{"height": N, "state_root": "<hex>", "finalized": N,
//! "peers": P, "uptime_secs": S}`. The local-testnet script polls
//! it; it is not part of consensus.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sicash_consensus::FinalizedBlock;

/// Log file name inside the data directory.
pub const CHAIN_LOG_NAME: &str = "chain.log";
/// Status file name inside the data directory.
pub const STATUS_NAME: &str = "status.json";
/// Known-peer file name inside the data directory.
pub const PEERS_NAME: &str = "peers.txt";

/// Persistence failures.
#[derive(Debug)]
pub enum StoreError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// A complete record does not decode.
    Corrupt { offset: u64, reason: String },
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "store I/O error: {e}"),
            StoreError::Corrupt { offset, reason } => {
                write!(f, "corrupt chain log at offset {offset}: {reason}")
            }
        }
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

/// The append-only finalized-block log.
pub struct ChainLog {
    path: PathBuf,
    file: File,
}

impl ChainLog {
    /// Open (or create) the log in `datadir`. Does not read it;
    /// use [`ChainLog::replay`] for that.
    pub fn open(datadir: &Path) -> Result<Self, StoreError> {
        let path = datadir.join(CHAIN_LOG_NAME);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self { path, file })
    }

    /// Append one finalized block and sync the file, so a crash
    /// after this call cannot lose the block.
    pub fn append(&mut self, fin: &FinalizedBlock) -> Result<(), StoreError> {
        let payload = fin.encode();
        let len = (payload.len() as u32).to_be_bytes();
        self.file.write_all(&len)?;
        self.file.write_all(&payload)?;
        self.file.sync_all()?;
        Ok(())
    }

    /// Replay the log: read every complete record in order. A
    /// torn tail (a partial length prefix or a payload cut short
    /// by a crash mid-write) ends the replay at the last complete
    /// record, and the file is truncated to that offset so the
    /// next append does not write after garbage. A complete record
    /// that does not decode is corruption, not a torn tail, and
    /// is reported as an error — silently skipping a complete
    /// record would hide a disk or software fault.
    ///
    /// Returns the finalized blocks in height order, and the
    /// number of bytes truncated from the tail (0 when clean).
    pub fn replay(&self) -> Result<(Vec<FinalizedBlock>, u64), StoreError> {
        let mut file = File::open(&self.path)?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        let total = buf.len() as u64;
        let mut blocks = Vec::new();
        let mut offset: usize = 0;
        let mut truncated: u64 = 0;
        while offset < buf.len() {
            if buf.len() - offset < 4 {
                // Partial length prefix: torn tail.
                truncated = total - offset as u64;
                break;
            }
            let len = u32::from_be_bytes(buf[offset..offset + 4].try_into().unwrap()) as usize;
            if len > sicash_networking::MAX_MESSAGE_BYTES {
                return Err(StoreError::Corrupt {
                    offset: offset as u64,
                    reason: format!("record length {len} exceeds the message limit"),
                });
            }
            if buf.len() - offset - 4 < len {
                // Partial payload: torn tail.
                truncated = total - offset as u64;
                break;
            }
            let record = &buf[offset + 4..offset + 4 + len];
            let fin = FinalizedBlock::decode(record).map_err(|e| StoreError::Corrupt {
                offset: offset as u64,
                reason: e.to_string(),
            })?;
            blocks.push(fin);
            offset += 4 + len;
        }
        if truncated > 0 {
            let f = OpenOptions::new().write(true).open(&self.path)?;
            f.set_len(total - truncated)?;
        }
        Ok((blocks, truncated))
    }
}

/// Write the operator status file atomically (temp file + rename).
/// Phase 9 (ADR-048): besides height and state root it carries
/// the connected peer count and the node uptime, so a monitoring
/// script can read liveness from the file without an RPC call.
/// The local-testnet script reads only `height`/`state_root`.
pub fn write_status(
    datadir: &Path,
    height: u64,
    state_root: &sicash_core::Hash,
    peers: usize,
    uptime_secs: u64,
) -> Result<(), StoreError> {
    let tmp = datadir.join(format!("{STATUS_NAME}.tmp"));
    let final_path = datadir.join(STATUS_NAME);
    let body = format!(
        "{{\"height\": {height}, \"state_root\": \"{}\", \"finalized\": {height}, \"peers\": {peers}, \"uptime_secs\": {uptime_secs}}}\n",
        state_root.to_hex()
    );
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &final_path)?;
    Ok(())
}

/// Load known peer addresses from `peers.txt` (one `host:port`
/// per line). Missing file means "no known peers yet".
/// Malformed lines are skipped, never fatal: a corrupt peers
/// file must not prevent startup (the bootstrap list still
/// works).
pub fn load_peer_addrs(datadir: &Path) -> Vec<sicash_networking::PeerAddress> {
    let text = match fs::read_to_string(datadir.join(PEERS_NAME)) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| sicash_networking::PeerAddress::parse(l).ok())
        .collect()
}

/// Save known peer addresses atomically (temp file + rename).
pub fn save_peer_addrs(
    datadir: &Path,
    addrs: &[sicash_networking::PeerAddress],
) -> Result<(), StoreError> {
    let tmp = datadir.join(format!("{PEERS_NAME}.tmp"));
    let final_path = datadir.join(PEERS_NAME);
    let mut body = String::from("# SICASH known peers (learned by peer exchange).\n");
    for a in addrs {
        body.push_str(&format!("{a}\n"));
    }
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &final_path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_core::{Address, Block, BlockHeader, Genesis, Hash, State, DEV_CHAIN_ID};

    fn state_at() -> State {
        let genesis = Genesis::empty(DEV_CHAIN_ID);
        genesis.into_state()
    }

    fn fin_for(height: u64) -> FinalizedBlock {
        let state = state_at();
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let pk = k.verifying_key().to_bytes();
        let proposer = Address::from_pubkey(&pk);
        let block = Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[]),
                state_root: state.state_root(),
                timestamp: 1_800_000_000 + height,
                proposer,
                // Phase 13: the proposer's real pubkey (the key
                // is right here; the block is only encoded and
                // replayed in this test, never applied).
                proposer_pubkey: pk,
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        FinalizedBlock {
            block,
            precommits: vec![],
            evidence: vec![],
        }
    }

    fn tmpdir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sicash-test-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn append_and_replay_roundtrip() {
        let dir = tmpdir("roundtrip");
        let mut log = ChainLog::open(&dir).unwrap();
        log.append(&fin_for(0)).unwrap();
        log.append(&fin_for(1)).unwrap();
        log.append(&fin_for(2)).unwrap();
        let (blocks, truncated) = log.replay().unwrap();
        assert_eq!(truncated, 0);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].block.header.height, 0);
        assert_eq!(blocks[2].block.header.height, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn torn_tail_is_truncated_and_replayable() {
        let dir = tmpdir("torn");
        let mut log = ChainLog::open(&dir).unwrap();
        log.append(&fin_for(0)).unwrap();
        log.append(&fin_for(1)).unwrap();
        // Simulate a crash mid-write: append a partial record.
        {
            let mut f = OpenOptions::new()
                .append(true)
                .open(dir.join(CHAIN_LOG_NAME))
                .unwrap();
            let payload = fin_for(2).encode();
            f.write_all(&(payload.len() as u32).to_be_bytes()).unwrap();
            f.write_all(&payload[..payload.len() / 2]).unwrap();
        }
        let (blocks, truncated) = log.replay().unwrap();
        assert!(truncated > 0);
        assert_eq!(blocks.len(), 2);
        // The log is truncated: a new append lands cleanly after
        // height 1, and a second replay sees all three blocks.
        let mut log = ChainLog::open(&dir).unwrap();
        log.append(&fin_for(2)).unwrap();
        let (blocks, truncated) = log.replay().unwrap();
        assert_eq!(truncated, 0);
        assert_eq!(blocks.len(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_write_roundtrip() {
        let dir = tmpdir("status");
        write_status(&dir, 7, &Hash([0xAB; 32]), 3, 42).unwrap();
        let text = fs::read_to_string(dir.join(STATUS_NAME)).unwrap();
        assert!(text.contains("\"height\": 7"));
        assert!(text.contains(&"ab".repeat(32)));
        assert!(text.contains("\"peers\": 3"));
        assert!(text.contains("\"uptime_secs\": 42"));
        write_status(&dir, 8, &Hash([0xCD; 32]), 0, 43).unwrap();
        let text = fs::read_to_string(dir.join(STATUS_NAME)).unwrap();
        assert!(text.contains("\"height\": 8"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn peers_save_load_roundtrip() {
        use sicash_networking::PeerAddress;
        let dir = tmpdir("peers");
        assert!(load_peer_addrs(&dir).is_empty());
        let addrs = vec![
            PeerAddress("127.0.0.1:9333".to_string()),
            PeerAddress("10.0.0.2:9334".to_string()),
        ];
        save_peer_addrs(&dir, &addrs).unwrap();
        assert_eq!(load_peer_addrs(&dir), addrs);
        // A corrupt line is skipped, not fatal.
        fs::write(dir.join(PEERS_NAME), "127.0.0.1:9333\nnot-an-address\n").unwrap();
        assert_eq!(
            load_peer_addrs(&dir),
            vec![PeerAddress("127.0.0.1:9333".to_string())]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
