//! The real node: drives the Phase 2 consensus engine over the
//! Phase 3 TCP network.
//!
//! This is the Phase 2 simulation harness's `SimNode` logic,
//! transplanted onto real processes (see
//! `sicash-consensus::sim`): propose when designated, prevote,
//! precommit, apply finalized blocks, carry double-sign evidence
//! into proposals (ADR-015). The differences from the sim are all
//! consequences of running on a real network and are recorded
//! here, not hidden:
//!
//! - The sim delivers messages through an in-process queue; the
//!   node receives them from `TcpNetwork` reader threads via an
//!   `mpsc` channel, and consensus runs only on the main loop
//!   thread — no engine state is ever touched from a network
//!   thread.
//! - The sim advances a virtual clock one second per step; the
//!   node ticks every 100 ms on the wall clock and forces a round
//!   end after 2 s without progress.
//! - The sim never persists anything; the node appends every
//!   finalized block to `chain.log` before advancing past it, and
//!   replays the log on restart.
//! - The sim broadcasts every proposal, including an invalid one
//!   (a Byzantine proposer *wants* others to see it). The real
//!   node does not broadcast its own proposal when its own engine
//!   rejects it — an honest proposer has no reason to send a
//!   block it knows is invalid, and the rejection is logged.
//! - Dialing happens on a background thread: a blocking
//!   `connect` to a dead peer must never stall the consensus
//!   loop for five seconds.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use sicash_consensus::engine::{
    fmt_tally_entry, short_address, short_hash, verify_finality_proof, Engine,
    FinalityProofError, FinalizedBlock,
};
use sicash_consensus::validator_set_for_height;
use sicash_consensus::vote::{verify_double_sign_evidence, SignedVote};
use sicash_consensus::{
    DoubleSignEvidence, Proposal, ProposalOutcome, Vote, VoteOutcome, VoteType,
};
use sicash_core::block_daa::pow_target_for_height;
use sicash_core::payout::POW_BLOCK_REWARD;
use sicash_core::{
    Address, Amount, Block, BlockContext, BlockHeader, Hash, SignedTransaction, State,
    StateError,
};
use sicash_mempool::{Mempool, MAX_BLOCK_TXS};
use sicash_networking::{
    check_chain_id, check_protocol_version, verify_hello, Inbound, PeerAddress, PeerBook,
    PeerId, TcpNetwork, WireMessage, MAX_MESSAGE_BYTES,
};

use crate::agent::{AgentConfig, AgentRuntime};
use crate::config::Config;
use crate::genesis::{GenesisError, GenesisParams, TestnetGenesis};
use crate::gossip::{Gossip, GossipClass, PeerScores, MAX_STRIKES};
use crate::rpc::{RpcContext, RpcInfo, SharedView};
use crate::store::{load_last_vote, save_last_vote, ChainLog, DatadirLock, StoreError};
use crate::tiebreak::{TieBreak, TieBreakEvent};

/// Main-loop tick: how often the node checks for work.
pub const TICK: Duration = Duration::from_millis(100);
/// Round timeout: force a round end after this long without
/// progress (the sim used 8+ steps at 1 s/step; the real node
/// ticks faster and the network is localhost, so 2 s is ample).
pub const ROUND_TIMEOUT: Duration = Duration::from_secs(2);
/// Maximum randomized proposal delay (ADR-106) before a node
/// proposes its own PoW block in a round: uniform in
/// `[0, POW_PROPOSE_JITTER_MAX)`, drawn fresh every round from
/// the node's per-process seed (see `pow_propose_delay`).
/// Deliberately below `ROUND_TIMEOUT`: the node always gets to
/// propose within the round when no peer proposal arrives
/// first — the delay only orders the round's proposals, it
/// never skips a round.
pub const POW_PROPOSE_JITTER_MAX: Duration = Duration::from_millis(1000);

/// This round's proposal delay for one node (ADR-106): a
/// deterministic splitmix64 mix of the node's per-process seed
/// and the (height, round), uniform in
/// `[0, POW_PROPOSE_JITTER_MAX)`. Two nodes draw independent
/// delays (different seeds), and a node draws a fresh delay
/// every round — so the order in which the round's proposals
/// reach each engine is a fresh random draw per round instead
/// of a replay of the same tick-phase alignment. Pure: the
/// same (seed, height, round) always draws the same delay,
/// which is what makes the gate unit-testable without sleeping.
pub fn pow_propose_delay(seed: u64, height: u64, round: u32) -> Duration {
    let mut x = seed
        ^ height.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (round as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    // splitmix64 finalizer.
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    Duration::from_millis(x % POW_PROPOSE_JITTER_MAX.as_millis() as u64)
}

/// Maximum randomized round-timeout jitter (ADR-111): uniform in
/// `[0, ROUND_TIMEOUT_JITTER_MAX)`, drawn fresh every round from
/// the node's per-process seed (see `round_timeout_jitter`).
/// Deliberately below `ROUND_TIMEOUT`: a round ends after 2–2.5 s,
/// never later — the jitter only decorrelates tick phases, it
/// never slows uncontested round turnover by more than 500 ms.
pub const ROUND_TIMEOUT_JITTER_MAX: Duration = Duration::from_millis(500);

/// This round's timeout jitter for one node (ADR-111): a
/// deterministic splitmix64 mix of the node's per-process seed
/// and the (height, round), uniform in
/// `[0, ROUND_TIMEOUT_JITTER_MAX)`. Two nodes draw independent
/// jitters (different seeds), and a node draws a fresh jitter
/// every round — so the order in which the round's timeouts fire
/// is a fresh random draw per round instead of a replay of the
/// same tick-phase alignment. Pure: the same (seed, height,
/// round) always draws the same jitter, which is what makes the
/// draw unit-testable without sleeping. Different mixing
/// constants from `pow_propose_delay`, so the two draws are
/// independent even for the same (seed, height, round).
pub fn round_timeout_jitter(seed: u64, height: u64, round: u32) -> Duration {
    let mut x = seed
        ^ height.wrapping_mul(0x2545_F491_4F6C_DD1D)
        ^ (round as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    // splitmix64 finalizer.
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    Duration::from_millis(x % ROUND_TIMEOUT_JITTER_MAX.as_millis() as u64)
}
/// code-analysis §4 L7). Pure functions, so tests pin the exact
/// strings the live logs will carry; the call sites only
/// `eprintln!` them.
///
/// Format a prevote tally snapshot for the round-end log line:
/// `{9f3c..77e1:1230, 1a2b..90cd:820, nil:0}`.
fn fmt_prevote_tally(tally: &[(Option<Hash>, u128)]) -> String {
    let entries: Vec<String> = tally
        .iter()
        .map(|(choice, power)| fmt_tally_entry(choice, *power))
        .collect();
    format!("{{{}}}", entries.join(", "))
}

/// Format a prevote polka for the round-end log line: `none`,
/// `nil`, or `hash:9f3c..77e1`.
fn fmt_polka(polka: Option<Option<Hash>>) -> String {
    match polka {
        None => "none".to_string(),
        Some(None) => "nil".to_string(),
        Some(Some(hash)) => format!("hash:{}", short_hash(&hash)),
    }
}

/// How often to retry dials and sync requests.
pub const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(2);
/// Maximum finalized blocks per sync response.
pub const SYNC_LIMIT: u32 = 16;

/// Maximum inbound messages handled per main-loop tick
/// (audit N3). The loop used to drain the whole inbox
/// before acting, so a flooding peer could starve
/// `act()`/round timeouts/maintenance for as long as the
/// flood lasted. The remainder stays queued for the next
/// tick (100 ms later); honest traffic never approaches
/// this many messages per tick.
pub const MAX_INBOUND_BATCH: usize = 512;

/// Minimum gap between rejection log lines from the same peer
/// (Phase D, G2): a peer that keeps sending rejectable proposals
/// or sync blocks is logged at most once per interval, so one
/// misconfigured joiner cannot flood the operator's log.
pub const REJECTION_LOG_INTERVAL: Duration = Duration::from_secs(10);
/// Nonce-chunk size for the background miner (Phase 13,
/// contract §6): the miner checks job currency between
/// chunks. A light RandomX hash costs ~130 ms on this VM, so a
/// chunk is the unit of responsiveness to invalidation — a
/// chunk that finds no solution costs up to ~2 s (16 nonces)
/// before the thread notices a newer job. Cut from 64 (~8 s)
/// by ADR-116 (audit B6): at the mining difficulties this
/// phase runs at, a solution normally arrives on the first
/// nonce of a chunk, so the extra `try_recv` per chunk (one
/// per ~2 s instead of one per ~8 s) is negligible, and the
/// worst case — grinding a stale job after the tip advanced —
/// drops from 8.3 s to ~2.1 s of wasted hashing.
pub const MINER_CHUNK_NONCES: u64 = 16;
/// Miner-idle re-job delay (Phase D, miner-idle deadlock fix):
/// after the miner solves its job, the main loop keeps
/// re-proposing that block every round — but if it has not
/// finalized within this long, the job is retired and a fresh
/// job for the same height is prepared, so the miner cannot
/// idle forever on a block that never finalizes (live stall at
/// height 179, 2026-12-01: 11+ min, both miners at 0 CPU).
/// 30 s is ~15 rounds at ROUND_TIMEOUT (2 s): far beyond any
/// healthy finalization (a proposal normally finalizes within
/// a few rounds), yet far below the >10 min watchdog restart.
/// Retiring earlier would churn jobs on slow-but-healthy
/// heights; retiring later just lengthens the stall. The
/// retired block is abandoned exactly as a node restart
/// abandons it — the proven live recovery — and the fresh job
/// is proposed in a LATER round (never the same round: one
/// proposal per round per proposer, no equivocation).
pub const MINER_IDLE_REJOB_DELAY: Duration = Duration::from_secs(30);

/// Chain mode at one height (Phase 13, contract §1): a pure
/// function of the pre-block state plus the height. No wall
/// clock anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChainMode {
    /// Still in PoW mining mode: the transition has not fired.
    Pow,
    /// In BFT PoS mode: the transition fired at or before this
    /// height (first PoS height or later).
    Pos,
}

/// The chain's mode at `height` from the pre-block `state`:
/// `Pos` when the state already transitioned at or before
/// `height`, or when the trigger fires at `height` from the
/// pre-block state (bonded `>= S` or `height >= H` — this
/// height is then the FIRST PoS height); `Pow` otherwise.
/// This is the ONE derivation every node path uses (mining job
/// preparation, `act()`, the RPC status) — never a second copy.
pub(crate) fn mode_at_height(state: &State, height: u64) -> ChainMode {
    if state.transition_height.map_or(false, |t| height >= t)
        || state.transition_fires_at(height)
    {
        ChainMode::Pos
    } else {
        ChainMode::Pow
    }
}

/// PoW block reward for `height` from the PRE-block state
/// (Phase 13, ADR-089): 5 while this height is a PoW block, 0
/// once it is PoS. This is the display / job-preparation form
/// — it evaluates the trigger from the pre-block state, unlike
/// `State::block_reward_for_height`, which must be called
/// AFTER `evaluate_transition_for_height` on a scratch.
pub(crate) fn block_reward_at_height(state: &State, height: u64) -> u64 {
    match mode_at_height(state, height) {
        ChainMode::Pos => 0,
        ChainMode::Pow => POW_BLOCK_REWARD,
    }
}

/// The output of the single block-building scratch computation.
struct BlockParts {
    /// Transactions that applied, in order.
    included: Vec<SignedTransaction>,
    tx_root: Hash,
    state_root: Hash,
    /// True when this height is a PoS block (no reward).
    is_pos: bool,
}

/// The single block-building scratch computation (Phase 13):
/// evaluate the transition FIRST (W1's helper, on the
/// pre-block state — a block whose own reward or Bond tx
/// pushes bonded over S does NOT itself trigger the
/// transition; the next height does), then advance to the
/// block's epoch, then apply the candidates in order, then
/// credit the PoW reward (5 in PoW, 0 in PoS).
///
/// This mirrors `State::apply_block` step for step — same
/// order (evaluate → advance → txs → credit; the contract §6
/// lists advance → evaluate, but W1 landed evaluate first and
/// the order is unobservable: the epoch advance never touches
/// bonded stake, so both orders evaluate the trigger on the
/// same values), same helpers, no second implementation.
/// `build_block`, the mining job, and the mined-proposal
/// rebuild all call this — a root computed here is the root
/// `apply_block` computes (ADR-088 lesson).
fn build_block_parts(
    state: &State,
    chain_id: u64,
    height: u64,
    proposer: Address,
    proposer_pubkey: &[u8; 32],
    candidates: Vec<SignedTransaction>,
) -> Result<BlockParts, StateError> {
    let mut scratch = state.clone();
    let is_pos = scratch.evaluate_transition_for_height(height);
    scratch.advance_to_height(height)?;
    let mut included = Vec::new();
    for stx in candidates {
        if scratch
            .apply_signed_transaction(&stx, chain_id)
            .is_ok()
        {
            included.push(stx);
        }
    }
    let reward = scratch.block_reward_for_height(height);
    debug_assert_eq!(reward, if is_pos { 0 } else { POW_BLOCK_REWARD });
    scratch.credit_block_reward(&proposer, proposer_pubkey, Amount(reward as u128))?;
    Ok(BlockParts {
        tx_root: Block::compute_tx_root(&included),
        state_root: scratch.state_root(),
        included,
        is_pos,
    })
}

/// True when `sol` is still worth proposing: it belongs to the
/// active job for the current tip. Anything else is stale — the
/// tip advanced since the solution was found, or the job was
/// dropped after a rejected proposal — and must be dropped,
/// never proposed.
fn solution_is_current(job: &Option<MiningJob>, sol: &MinedSolution, height: u64) -> bool {
    matches!(job, Some(job)
        if job.id == sol.job_id && job.height == sol.height && sol.height == height)
}

/// A mining job (Phase 13, contract §6): the header template
/// plus the exact tx list it was mined on. The template's
/// roots come from `build_block_parts`, the same computation
/// `apply_block` runs — so a solution for this template
/// applies with the same roots.
#[derive(Clone, Debug)]
struct MiningJob {
    /// Monotonic id: distinguishes a fresh job for the same
    /// height from a stale one.
    id: u64,
    height: u64,
    prev_hash: Hash,
    /// Header template with nonce 0; the mined solution fills
    /// the nonce in. Timestamp is fixed at preparation: the
    /// rebuilt block reuses it, so the roots cannot drift.
    header: BlockHeader,
    /// `header.encode_without_nonce()`: the exact RandomX input
    /// the miner grinds. Computed once, at preparation.
    header_bytes: Vec<u8>,
    target: [u8; 32],
    /// The exact tx list, fixed for the job. Mempool changes
    /// do NOT invalidate the job — new txs wait for the next
    /// block.
    txs: Vec<SignedTransaction>,
}

/// A command to the background miner thread.
enum MinerCommand {
    /// Mine this job (abandoning any current job).
    Mine(MiningJob),
    /// Drop the current job and wait for the next command.
    Stop,
}

/// A solution found by the background miner thread.
#[derive(Clone, Copy)]
struct MinedSolution {
    job_id: u64,
    height: u64,
    nonce: u64,
}

/// An event from the background miner thread to the main loop
/// (Phase D, miner-idle deadlock fix): the thread reports not
/// only solutions but also when it drops its job without one,
/// so the main loop can tell "the miner holds no job" apart
/// from "the miner is still grinding".
enum MinerEvent {
    /// The miner solved the job (and now holds no job: it
    /// blocks on `job_rx` until the main loop sends a fresh
    /// one). Carries the job id so a stale solution — sent
    /// before a `Stop` or a job drop — is never mistaken for
    /// the current job's.
    Solved(MinedSolution),
    /// The miner dropped the job WITHOUT a solution (RandomX
    /// init failure, or a mining error) and now holds no job.
    /// Carries the dropped job's id: an `Idle` that arrives
    /// after the job was already replaced is stale and must
    /// be ignored, or the main loop would retire a job the
    /// miner is still grinding.
    Idle { job_id: u64 },
}

/// The background miner thread (Phase 13, contract §6). It
/// does ONLY hashing on bytes — no state access, no mempool
/// access. It owns one `PowMiner` per seed epoch (the seed
/// changes every 2,048 heights; cache init costs ~1 s, so the
/// VM is reused across jobs in one epoch), mines in
/// `MINER_CHUNK_NONCES`-nonce chunks, checks for a newer job
/// between chunks, and sends each solution to the main loop on
/// the channel. After sending a solution it waits for the next
/// job: the main loop sends a fresh job when the tip advances,
/// or — Phase D fix — when the solved job's block has not
/// finalized within `MINER_IDLE_REJOB_DELAY` (the miner would
/// otherwise idle forever on a height that never advances).
/// It also reports `MinerEvent::Idle` when it drops a job
/// without a solution (init / mining failure), so the main
/// loop can re-issue a job for that case too instead of
/// waiting on a height that never moves.
/// Returns when the node is gone (all senders dropped).
/// What collapsing a run of queued miner commands yields.
enum Drained {
    /// The latest queued `Mine` (a trailing `Stop` overrides
    /// any earlier `Mine`).
    Job(MiningJob),
    /// No job: the queue ended in a `Stop`, or was empty.
    Idle,
    /// The node dropped its sender: exit the thread.
    Closed,
}

/// Collapse the commands queued behind `first` to the latest
/// one: while the miner was busy (RandomX init, or a chunk),
/// the main loop may have sent a fresh job every round. Only
/// the latest matters — the rest are for rounds already past.
/// A `Stop` after the last `Mine` wins and idles the thread.
fn drain_latest(
    first: MiningJob,
    job_rx: &Receiver<MinerCommand>,
) -> Drained {
    use std::sync::mpsc::TryRecvError;
    let mut latest = Some(first);
    loop {
        match job_rx.try_recv() {
            Ok(MinerCommand::Mine(job)) => latest = Some(job),
            Ok(MinerCommand::Stop) => latest = None,
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => return Drained::Closed,
        }
    }
    match latest {
        Some(job) => Drained::Job(job),
        None => Drained::Idle,
    }
}

fn miner_thread(job_rx: Receiver<MinerCommand>, event_tx: Sender<MinerEvent>) {
    use std::sync::mpsc::TryRecvError;
    let mut current: Option<MiningJob> = None;
    let mut miner: Option<(u64, sicash_pow::PowMiner)> = None;
    let mut next_nonce: u64 = 0;
    loop {
        let job = match current.take() {
            None => match job_rx.recv() {
                Ok(MinerCommand::Mine(job)) => match drain_latest(job, &job_rx) {
                    Drained::Job(job) => job,
                    // Trailing Stop (or a closed channel): idle
                    // / exit instead of mining a stale job.
                    Drained::Idle => continue,
                    Drained::Closed => return,
                },
                Ok(MinerCommand::Stop) => continue,
                Err(_) => return, // Node is gone.
            },
            Some(job) => job,
        };
        // (Re)build the RandomX VM when the job's seed epoch
        // changes. On init failure, report idle and wait — the
        // main loop re-issues a fresh job after the idle
        // delay instead of leaving the miner blocked forever
        // on a height that never advances (same deadlock
        // shape as the solved-job case, different trigger).
        let epoch = sicash_pow::epoch_for_height(job.height);
        if miner.as_ref().map(|(e, _)| *e) != Some(epoch) {
            match sicash_pow::PowMiner::for_height_light(job.height) {
                Ok(m) => miner = Some((epoch, m)),
                Err(e) => {
                    eprintln!("miner: RandomX init failed for height {}: {e}", job.height);
                    if event_tx.send(MinerEvent::Idle { job_id: job.id }).is_err() {
                        return; // Node is gone.
                    }
                    continue;
                }
            }
        }
        let vm = &miner.as_ref().expect("miner built").1;
        match vm.mine(&job.header_bytes, &job.target, next_nonce, MINER_CHUNK_NONCES) {
            Ok(Some(sol)) => {
                next_nonce = 0;
                if event_tx
                    .send(MinerEvent::Solved(MinedSolution {
                        job_id: job.id,
                        height: job.height,
                        nonce: sol.nonce,
                    }))
                    .is_err()
                {
                    return; // Node is gone.
                }
                // Wait for the next job (blocking).
                current = None;
            }
            Ok(None) => {
                next_nonce = next_nonce.saturating_add(MINER_CHUNK_NONCES);
                // A newer command replaces the job; no command
                // means keep grinding this one.
                match job_rx.try_recv() {
                    Ok(MinerCommand::Mine(new)) => match drain_latest(new, &job_rx) {
                        Drained::Job(job) => {
                            current = Some(job);
                            next_nonce = 0;
                        }
                        Drained::Idle => {
                            current = None;
                            next_nonce = 0;
                        }
                        Drained::Closed => return,
                    },
                    Ok(MinerCommand::Stop) => {
                        current = None;
                        next_nonce = 0;
                    }
                    Err(TryRecvError::Empty) => current = Some(job),
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            Err(e) => {
                eprintln!("miner: RandomX mining failed for height {}: {e}", job.height);
                next_nonce = 0;
                current = None;
                // Report idle (as for init failure): the main
                // loop re-issues a fresh job after the idle
                // delay instead of leaving the miner blocked
                // forever on a height that never advances.
                if event_tx.send(MinerEvent::Idle { job_id: job.id }).is_err() {
                    return; // Node is gone.
                }
            }
        }
    }
}

/// Node failures. A node that hits one of these exits with an
/// error message instead of continuing on a corrupt state.
#[derive(Debug)]
pub enum NodeError {
    Config(String),
    Genesis(GenesisError),
    Store(StoreError),
    Network(sicash_networking::NetworkError),
    Io(std::io::Error),
    /// A finalized block failed to apply to the local state.
    /// This must never happen (the engine validated the block
    /// before finalizing it); if it does, the node stops loudly
    /// rather than continuing on a divergent state.
    ApplyFailed(String),
    /// The replayed chain log does not start at height 0 or has
    /// a gap.
    LogGap {
        expected: u64,
        got: u64,
    },
}

impl std::fmt::Display for NodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NodeError::Config(m) => write!(f, "config: {m}"),
            NodeError::Genesis(e) => write!(f, "genesis: {e}"),
            NodeError::Store(e) => write!(f, "store: {e}"),
            NodeError::Network(e) => write!(f, "network: {e}"),
            NodeError::Io(e) => write!(f, "I/O: {e}"),
            NodeError::ApplyFailed(m) => write!(f, "finalized block failed to apply: {m}"),
            NodeError::LogGap { expected, got } => {
                write!(f, "chain log gap: expected height {expected}, got {got}")
            }
        }
    }
}

impl std::error::Error for NodeError {}

impl From<GenesisError> for NodeError {
    fn from(e: GenesisError) -> Self {
        NodeError::Genesis(e)
    }
}

impl From<StoreError> for NodeError {
    fn from(e: StoreError) -> Self {
        NodeError::Store(e)
    }
}

impl From<sicash_networking::NetworkError> for NodeError {
    fn from(e: sicash_networking::NetworkError) -> Self {
        NodeError::Network(e)
    }
}

impl From<std::io::Error> for NodeError {
    fn from(e: std::io::Error) -> Self {
        NodeError::Io(e)
    }
}

/// Unix seconds now (wall clock). The engine never reads a clock
/// itself; the node passes `now` in explicitly.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// One dial result from the background dialer thread.
///
/// `Ok` carries the dialled address as well as the peer id
/// (ADR-110): the dialer is the only place that knows which
/// address produced this peer, and the main loop needs it to
/// clear `dial_outstanding` — a `by_id` lookup would race the
/// Hello, which is processed after the dial drain.
enum DialResult {
    Ok(PeerId, PeerAddress),
    Failed(PeerAddress, String),
}

/// The real node. Owns the state, the engine, the network, and
/// the gossip/sync policy. Everything consensus touches runs on
/// the main loop thread (`run`).
///
/// Phase 6 additions: the node owns the mempool (pending
/// transactions; drained into blocks, pruned after finality),
/// a shared snapshot of the finalized state for the RPC thread,
/// and optionally the agent runtime (one tick per loop
/// iteration). The RPC server runs on its own thread and only
/// ever reads the snapshot — never the live state — so no
/// consensus state is touched from a network thread.
pub struct RealNode {
    chain_id: u64,
    my_address: Address,
    my_peer_id: PeerId,
    signing_key: SigningKey,
    state: State,
    engine: Engine,
    net: Arc<TcpNetwork>,
    inbox: Receiver<Inbound>,
    book: PeerBook,
    gossip: Gossip,
    scores: PeerScores,
    /// Finalized blocks in height order (index = height). Served
    /// to syncing peers; rebuilt by replay on restart.
    finalized: Vec<FinalizedBlock>,
    /// Evidence keys already applied as slashes (ADR-015).
    applied_evidence: BTreeSet<(Address, u64, u32, VoteType)>,
    prev_hash: Hash,
    prev_height: Option<u64>,
    proposed_round: Option<u32>,
    round_since: Instant,
    /// Per-process seed for the ADR-106 proposal jitter
    /// (`pow_propose_delay`): OS entropy at `open()`, so two
    /// nodes draw independent delays every round.
    propose_seed: u64,
    /// This round's drawn proposal delay, and the
    /// (height, round) it was drawn for. Redrawn whenever the
    /// engine moves to a new (height, round).
    propose_delay: Duration,
    propose_delay_key: (u64, u32),
    /// Cross-round valid-value tie-break (ADR-107): the
    /// per-height candidate hashes seen this height and the
    /// frozen min-hash winner, if a split round froze one.
    /// PoW mode only; cleared on height advance.
    tiebreak: TieBreak,
    /// The frozen tie-break winner's full proposal, retained
    /// across rounds (Part F wedge fix, complement): the engine
    /// holds at most the current round's proposal, so without
    /// this the loser cannot prevote the winner in a round its
    /// re-proposal misses. Set when a validated proposal's hash
    /// is the frozen winner, or at freeze time from the last
    /// validated competitor / the held proposal; cleared on
    /// void and on height advance. Never consulted for the
    /// first-seen decision — only fed to the engine as a
    /// prevote fallback while standing down.
    winner_proposal: Option<Proposal>,
    /// The latest competing proposal that lost this node's
    /// per-round first-seen race but passed
    /// `check_proposal_valid`: a validated block this height
    /// the engine does not hold. Read at freeze time, when the
    /// winner may be this competitor rather than the held
    /// proposal. Cleared on height advance.
    last_valid_competitor: Option<Proposal>,
    last_round: u32,
    last_height: u64,
    last_finalized_at: Instant,
    last_maintenance: Instant,
    datadir: PathBuf,
    /// Exclusive datadir lock (audit R1), held for the
    /// node's whole lifetime: a second process on this
    /// datadir fails fast at `open` instead of double-signing
    /// with the same key. Never read after acquisition — the
    /// held fd IS the lock.
    _datadir_lock: DatadirLock,
    /// The most recent vote this node signed (audit R1),
    /// persisted to `last_vote.bin` before broadcast and
    /// reloaded at startup. `emit_vote` refuses any new vote
    /// that would conflict with it or fall behind it in
    /// (height, round, step) order — the restart
    /// double-sign guard.
    last_signed_vote: Option<SignedVote>,
    /// Last (height, round, type) a vote refusal was logged
    /// for, so a persistent refusal (e.g. waiting out rounds
    /// behind the persisted vote after a restart) logs once
    /// per round instead of once per tick.
    vote_refusal_logged: Option<(u64, u32, VoteType)>,
    log: ChainLog,
    dial_tx: Sender<PeerAddress>,
    dial_rx: Receiver<DialResult>,
    dial_outstanding: HashSet<PeerAddress>,
    dial_last_attempt: HashMap<PeerAddress, Instant>,
    /// Address each peer was dialled at, by peer id (ADR-114):
    /// populated on every successful dial. The Hello book
    /// (`by_id`) only records INBOUND peers — a peer dialled
    /// outbound has its Hello consumed by the dialler's
    /// handshake, so it never lands in `by_id` — and
    /// `maintenance()` built its "already connected" set from
    /// `by_id` alone, so it re-dialled every healthy outbound
    /// peer every 5 s (the throttle) forever: a redundant TLS
    /// handshake per peer per 5 s, ~600/hour/node live. This
    /// map closes that gap: a peer is skipped when EITHER map
    /// says it is connected at a known address. The entry is
    /// kept across disconnects (the address stays valid); the
    /// skip is conditioned on `is_connected`, never on the
    /// entry alone, so a dropped peer is still re-dialled.
    dial_addr_by_peer: HashMap<PeerId, PeerAddress>,
    /// Peers already sent this connection's ADR-128 catch-up
    /// bundle. A peer enters the set when its bundle is sent
    /// and leaves it when it disconnects, so a reconnecting
    /// peer is sent a fresh bundle for the then-current
    /// height, while a stable connection is sent exactly one.
    catchup_sent: HashSet<PeerId>,
    /// Last time a rejection from each peer was logged (Phase
    /// D, G2): proposal/sync rejections are rate-limited to one
    /// log line per peer per `REJECTION_LOG_INTERVAL`, so a
    /// wrong-chain peer retrying forever cannot flood the log
    /// (the Phase 11 exercise saw 468–584 identical lines in
    /// ~30 s from one joiner).
    rejection_log_last: HashMap<PeerId, Instant>,
    until_height: Option<u64>,
    deadline: Option<Instant>,
    started_at: Instant,
    /// Pending transactions (Phase 6, ADR-032). Shared with the
    /// RPC thread, which submits to it; the main loop drains it
    /// into blocks and prunes it after finality.
    mempool: Arc<Mutex<Mempool>>,
    /// Snapshot of the finalized state for the RPC thread
    /// (Phase 6, ADR-033). Refreshed after every finalized
    /// block and after replay.
    shared: Arc<Mutex<SharedView>>,
    /// The agent runtime (Phase 6, ADR-034). `None` unless the
    /// node was started with `--agent`.
    agent: Option<AgentRuntime>,
    /// Unix socket path the RPC is bound to, when the node runs
    /// in socket mode (Phase 10, ADR-050). `None` in TCP mode.
    /// The file is removed when the node shuts down cleanly
    /// (see `run` and `Drop`); a stale file left by a kill is
    /// reclaimed at the next start (`rpc::bind_unix_socket`).
    rpc_socket_path: Option<PathBuf>,
    /// Mining enabled (Phase 13): ON by default in PoW mode;
    /// `run --no-mine` disables it (the node still
    /// validates/votes).
    mining_enabled: bool,
    /// The active mining job, if any — always for the current
    /// tip, or `None`. Dropped when the tip advances, when our
    /// proposal for the round is rejected, when the mode flips
    /// to PoS (no new job is prepared in PoS mode), and — Phase
    /// D fix — when the miner has been idle on a solved job
    /// longer than `MINER_IDLE_REJOB_DELAY` (the solved block
    /// never finalized; a fresh job for the same height is
    /// prepared in its place).
    mining_job: Option<MiningJob>,
    /// Highest engine round observed from a peer's same-height
    /// vote or proposal. Rounds are local 2s timeouts, so a node
    /// whose main loop stalls (first RandomX verifier init on
    /// the consensus thread, tens of seconds in this environment)
    /// falls many rounds behind its peers and its proposals are
    /// rejected as stale forever — both sides advance at the
    /// same rate, so the gap never closes on its own. Proposing
    /// at the highest seen round lets the engine jump to the
    /// network's round on our own (valid) proposal instead.
    highest_round_seen: u32,
    /// Next mining-job id (monotonic; distinguishes a fresh job
    /// for the same height from a stale one).
    next_job_id: u64,
    /// Sender for mining jobs to the background miner thread
    /// (`None` when mining is disabled — no thread is spawned).
    miner_job_tx: Option<Sender<MinerCommand>>,
    /// Events from the background miner thread (`None` when
    /// mining is disabled): solutions, and idle reports when
    /// the miner drops a job without solving it.
    miner_solution_rx: Option<Receiver<MinerEvent>>,
    /// A solution drained from the channel this tick, waiting
    /// to be proposed in `act()`.
    pending_solution: Option<MinedSolution>,
    /// When the miner thread last reported holding no job
    /// (a solution was drained, or an idle report for the
    /// current job) — `None` while it holds a job. The
    /// re-job timer in `maybe_prepare_mining_job` reads this:
    /// a miner idle longer than `MINER_IDLE_REJOB_DELAY` gets
    /// a fresh job for the same height. Set only from drained
    /// events whose job id matches the current job (a stale
    /// event must never retire a job the miner is grinding).
    miner_idle_since: Option<Instant>,
}

impl Drop for RealNode {
    fn drop(&mut self) {
        self.remove_rpc_socket();
    }
}

impl RealNode {
    /// Remove the RPC socket file, if this node bound one.
    /// Best-effort and idempotent: a missing file (already
    /// removed, or reclaimed by a later start) is not an error.
    fn remove_rpc_socket(&self) {
        if let Some(path) = &self.rpc_socket_path {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Open a node from a data directory: load the genesis (if
    /// present), replay the chain log, build the engine at the
    /// replayed height, bind the listener and the RPC listener,
    /// and (when `agent_enabled`) start the agent runtime.
    ///
    /// `rpc_socket` (Phase 10, ADR-050) selects the RPC
    /// transport: `Some(path)` binds the Unix socket only (the
    /// TCP `rpc_addr` is ignored); `None` binds loopback TCP as
    /// in Phase 6. The caller (the `run` command) decides the
    /// precedence between the config's `rpc_socket`, the
    /// `--rpc-socket` flag, and the `--rpc-addr` flag.
    ///
    /// `mining_enabled` (Phase 13): `false` (`run --no-mine`)
    /// disables the background miner thread — the node still
    /// validates and votes, it just never proposes a mined
    /// block. `true` spawns the miner thread; mining itself
    /// only runs while the mode at the current height is PoW.
    pub fn open(
        datadir: PathBuf,
        cfg: &Config,
        signing_key: SigningKey,
        bootstrap: Vec<PeerAddress>,
        until_height: Option<u64>,
        run_secs: Option<u64>,
        rpc_addr: String,
        rpc_socket: Option<PathBuf>,
        agent_enabled: bool,
        mining_enabled: bool,
    ) -> Result<Self, NodeError> {
        // Audit R1: claim the datadir exclusively BEFORE any
        // other startup side effect (binding ports, replaying
        // the log). A second live process on this datadir
        // fails fast here instead of signing votes with the
        // same key concurrently.
        let datadir_lock = DatadirLock::acquire(&datadir)?;
        let public_key = signing_key.verifying_key().to_bytes();
        let my_address = Address::from_pubkey(&public_key);
        let my_peer_id = PeerId::from_pubkey(&public_key);

        // Audit R1: reload the last-signed vote. It is the
        // node's memory of what it already signed before a
        // crash/restart; `emit_vote` refuses conflicting or
        // out-of-order votes against it. A vote by a
        // DIFFERENT voter (the datadir's key was rotated)
        // cannot double-sign against this key and is ignored
        // with a warning; a vote that does not verify for
        // this chain is corruption and fails startup.
        let last_signed_vote = match load_last_vote(&datadir)? {
            Some(signed) => {
                if signed.vote.voter != my_address {
                    eprintln!(
                        "warning: ignoring persisted last-signed vote by {} (this node's address is {}); the datadir key appears to have been rotated",
                        signed.vote.voter.to_hex(),
                        my_address.to_hex()
                    );
                    None
                } else if let Err(e) = signed.verify(cfg.chain_id) {
                    return Err(NodeError::Config(format!(
                        "persisted last-signed vote does not verify for chain {}: {e}; \
                         refusing to start without trustworthy vote state (inspect last_vote.bin in the datadir)",
                        cfg.chain_id
                    )));
                } else {
                    println!(
                        "loaded last-signed vote height={} round={} type={:?}; conflicting votes will be refused",
                        signed.vote.height, signed.vote.round, signed.vote.vote_type
                    );
                    Some(signed)
                }
            }
            None => None,
        };

        // Genesis: the file the node was initialized with, if
        // any; otherwise the empty genesis (no validators — the
        // node idles and can still sync, but never finalizes).
        let genesis_path = datadir.join("genesis.txt");
        let genesis = if genesis_path.exists() {
            let g = TestnetGenesis::load(&genesis_path)?;
            if g.chain_id != cfg.chain_id {
                return Err(NodeError::Config(format!(
                    "genesis chain_id {} does not match config chain_id {}",
                    g.chain_id, cfg.chain_id
                )));
            }
            g
        } else {
            TestnetGenesis {
                chain_id: cfg.chain_id,
                funds: vec![],
                validators: vec![],
                // No genesis file: no snapshot either (ADR-095).
                snapshot: None,
                // No genesis file: the decided parameters.
                params: GenesisParams::decided(),
            }
        };
        // Phase 12: the epoch length comes from the genesis
        // params (decided 1,440; a test genesis may shorten
        // it) and flows into the state via `into_state` — the
        // state carries it (`State::epoch_length_blocks`), so
        // the node does not keep a second copy. The epoch
        // advance itself lives in `State::apply_block`
        // (ADR-088).
        let state = genesis
            .into_state()
            .map_err(|e| NodeError::Config(format!("genesis does not build: {e}")))?;

        // ADR-113: the address this node advertises to peers in
        // its Hellos (from `advertise_addr` in the config, when
        // set — the bootstrap binds 0.0.0.0:9333 and must
        // advertise its public address instead).
        let advertise = cfg
            .advertise_addr
            .as_ref()
            .map(|s| {
                PeerAddress::parse(s)
                    .map_err(|e| NodeError::Config(format!("bad advertise_addr: {e}")))
            })
            .transpose()?;
        let (net, inbox, actual_addr) = TcpNetwork::bind(
            &PeerAddress::parse(&cfg.listen_addr)
                .map_err(|e| NodeError::Config(format!("bad listen_addr: {e}")))?,
            my_peer_id,
            // Phase 9 (ADR-043): the network signs Hellos with
            // the node key, so a peer cannot claim our PeerId.
            &signing_key,
            // Phase D (G1): the chain id is stamped into every
            // Hello we send and checked against every Hello we
            // receive, so a wrong-chain peer is rejected at the
            // handshake.
            cfg.chain_id,
            advertise.as_ref(),
        )?;
        let net = Arc::new(net);
        let _ = actual_addr;

        // Phase 6: the mempool and the shared RPC snapshot.
        let mempool = Arc::new(Mutex::new(Mempool::with_defaults()));
        let shared = Arc::new(Mutex::new(SharedView::new(state.clone())));

        // Phase 6: the operator RPC (loopback only, ADR-033);
        // Phase 10 (ADR-050): or a Unix socket when configured.
        // Binding fails loudly at startup — a node that cannot
        // serve its operator interface does not start silently
        // without one.
        let rpc_socket_path = match &rpc_socket {
            Some(path) => {
                let listener = crate::rpc::bind_unix_socket(path).map_err(|e| {
                    NodeError::Config(format!("cannot bind RPC socket {}: {e}", path.display()))
                })?;
                let rpc_ctx = RpcContext {
                    info: RpcInfo {
                        chain_id: cfg.chain_id,
                        node_id: my_peer_id.to_hex(),
                        address: my_address.to_hex(),
                        listen_addr: cfg.listen_addr.clone(),
                        rpc_addr: format!("unix:{}", path.display()),
                    },
                    shared: Arc::clone(&shared),
                    mempool: Arc::clone(&mempool),
                };
                std::thread::Builder::new()
                    .name("sicash-rpc".to_string())
                    .spawn(move || crate::rpc::serve_unix(listener, rpc_ctx))
                    .map_err(|e| {
                        NodeError::Io(std::io::Error::new(std::io::ErrorKind::Other, e))
                    })?;
                println!(
                    "RPC listening on unix:{} (owner-only socket, mode 0600 — see ADR-050)",
                    path.display()
                );
                Some(path.clone())
            }
            None => {
                let rpc_listener = std::net::TcpListener::bind(&rpc_addr)
                    .map_err(|e| NodeError::Config(format!("cannot bind RPC {rpc_addr}: {e}")))?;
                let rpc_ctx = RpcContext {
                    info: RpcInfo {
                        chain_id: cfg.chain_id,
                        node_id: my_peer_id.to_hex(),
                        address: my_address.to_hex(),
                        listen_addr: cfg.listen_addr.clone(),
                        rpc_addr: rpc_addr.clone(),
                    },
                    shared: Arc::clone(&shared),
                    mempool: Arc::clone(&mempool),
                };
                std::thread::Builder::new()
                    .name("sicash-rpc".to_string())
                    .spawn(move || crate::rpc::serve(rpc_listener, rpc_ctx))
                    .map_err(|e| {
                        NodeError::Io(std::io::Error::new(std::io::ErrorKind::Other, e))
                    })?;
                println!(
                    "RPC listening on {rpc_addr} (loopback only, no authentication — see ADR-033)"
                );
                None
            }
        };

        // Phase 6: the agent runtime, when enabled. The agent
        // config must exist (written by `init`); a missing or
        // invalid config fails loudly instead of running a node
        // whose agent is silently absent.
        let agent = if agent_enabled {
            let agent_cfg = AgentConfig::load(&datadir.join("agent.toml")).map_err(|e| {
                NodeError::Config(format!(
                    "agent config: {e} (run `sicash-node init` first, or drop --agent)"
                ))
            })?;
            let rt = AgentRuntime::open(&datadir, agent_cfg)
                .map_err(|e| NodeError::Config(format!("agent runtime: {e}")))?;
            // Audit fix R7: the agent key must never be the node
            // key. One key doing both jobs collapses the identity
            // separation the agent runtime relies on (the node
            // signs consensus votes; the agent signs claims) and
            // turns any agent-side key exposure into a validator
            // compromise. Refuse to start the agent loop.
            if rt.address() == my_address {
                return Err(NodeError::Config(
                    "agent key is the node key: the agent must use its own keypair \
                     (agent_key), never the validator node_key — re-run \
                     `sicash-node init` on a fresh datadir or replace agent_key"
                        .to_string(),
                ));
            }
            println!(
                "agent enabled: id={} address={} payout={}",
                rt.id(),
                rt.address().to_hex(),
                rt.payout_address().to_hex()
            );
            Some(rt)
        } else {
            // Registration, not activation: an agent.toml in the
            // data directory is a registered agent even when the
            // loop is off (the operator starts it with --agent).
            if let Ok(agent_cfg) = AgentConfig::load(&datadir.join("agent.toml")) {
                println!(
                    "agent registered (loop off — start with --agent to run it): id={}",
                    agent_cfg.id
                );
            }
            None
        };

        let mut book = PeerBook::new(bootstrap);
        // Peers remembered from previous runs (learned by peer
        // exchange): a restarting node must find its peers even
        // when its bootstrap sources are gone (ADR-018).
        book.note_learned(&crate::store::load_peer_addrs(&datadir));

        let set = validator_set_for_height(&state, 0);
        let now = unix_now();
        let engine = Engine::new(cfg.chain_id, my_address, 0, set, Hash::zero(), None, now);

        // Phase 13: the background miner thread (RandomX light
        // mode, hashing only — no state or mempool access). It
        // is spawned only when mining is enabled; the main loop
        // hands it jobs and drains its solutions.
        let (miner_job_tx, miner_solution_rx) = if mining_enabled {
            let (job_tx, job_rx) = channel::<MinerCommand>();
            let (sol_tx, sol_rx) = channel::<MinerEvent>();
            std::thread::Builder::new()
                .name("sicash-miner".to_string())
                .spawn(move || miner_thread(job_rx, sol_tx))
                .map_err(|e| {
                    NodeError::Io(std::io::Error::new(std::io::ErrorKind::Other, e))
                })?;
            (Some(job_tx), Some(sol_rx))
        } else {
            (None, None)
        };

        let log = ChainLog::open(&datadir)?;
        let (dial_tx, dial_rx_in) = channel::<PeerAddress>();
        let (result_tx, dial_rx) = channel::<DialResult>();
        // Background dialer: blocking connects must never stall
        // the consensus loop.
        let dial_net = Arc::clone(&net);
        std::thread::Builder::new()
            .name("sicash-dialer".to_string())
            .spawn(move || {
                for addr in dial_rx_in {
                    let result = match dial_net.dial(&addr) {
                        Ok(peer) => DialResult::Ok(peer, addr),
                        Err(e) => DialResult::Failed(addr.clone(), e.to_string()),
                    };
                    if result_tx.send(result).is_err() {
                        return; // Node is gone.
                    }
                }
            })
            .map_err(|e| NodeError::Io(std::io::Error::new(std::io::ErrorKind::Other, e)))?;

        let mut node = Self {
            chain_id: cfg.chain_id,
            my_address,
            my_peer_id,
            signing_key,
            state,
            engine,
            net,
            inbox,
            book,
            gossip: Gossip::new(),
            scores: PeerScores::new(),
            finalized: Vec::new(),
            applied_evidence: BTreeSet::new(),
            prev_hash: Hash::zero(),
            prev_height: None,
            proposed_round: None,
            round_since: Instant::now(),
            // ADR-106 proposal jitter: OS entropy for the
            // per-process seed, so this node's delays are
            // independent of every peer's. Fall back to wall
            // time ^ pid when entropy is unavailable — the
            // delay only needs to differ across nodes, not be
            // secret.
            propose_seed: {
                let mut seed_bytes = [0u8; 8];
                if getrandom::fill(&mut seed_bytes).is_err() {
                    let nanos = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0x9E37_79B9_7F4A_7C15);
                    seed_bytes = (nanos
                        ^ (std::process::id() as u64)
                            .wrapping_mul(0x9E37_79B9_7F4A_7C15))
                        .to_be_bytes();
                }
                u64::from_be_bytes(seed_bytes)
            },
            propose_delay: Duration::ZERO,
            propose_delay_key: (u64::MAX, u32::MAX),
            tiebreak: TieBreak::new(),
            winner_proposal: None,
            last_valid_competitor: None,
            last_round: 0,
            last_height: 0,
            last_finalized_at: Instant::now(),
            last_maintenance: Instant::now() - MAINTENANCE_INTERVAL,
            datadir,
            _datadir_lock: datadir_lock,
            last_signed_vote,
            vote_refusal_logged: None,
            log,
            dial_tx,
            dial_rx,
            dial_outstanding: HashSet::new(),
            dial_last_attempt: HashMap::new(),
            dial_addr_by_peer: HashMap::new(),
            catchup_sent: HashSet::new(),
            rejection_log_last: HashMap::new(),
            until_height,
            deadline: run_secs.map(|s| Instant::now() + Duration::from_secs(s)),
            started_at: Instant::now(),
            mempool,
            shared,
            agent,
            rpc_socket_path,
            mining_enabled,
            mining_job: None,
            highest_round_seen: 0,
            next_job_id: 0,
            miner_job_tx,
            miner_solution_rx,
            pending_solution: None,
            miner_idle_since: None,
        };
        node.replay()?;
        // ADR-124: resume the round counter from the
        // persisted last-signed vote when it belongs to the
        // replayed height. Without this the fresh engine
        // sits at round 0 while the restart guard refuses
        // every vote behind the persisted round — a vote
        // blackout lasting until timeouts climb the counter
        // past it (Part K height 531). Recording the
        // persisted vote also restores its tally entry and
        // lock, so the node rejoins the height exactly
        // where it left it.
        if let Some(prev) = node.last_signed_vote.clone() {
            if prev.vote.height == node.engine.height() {
                node.engine.resume_at_round(prev.vote.round);
                node.engine.record_own_signed_vote(prev);
            }
        }
        // Phase 13: warm the engine's RandomX verifier for the
        // replayed height BEFORE the loop starts. The verifier's
        // cache init is slow (tens of seconds on this VM); built
        // lazily inside the first proposal validation it blocks
        // the consensus loop mid-round, our rounds desync from
        // peers', and the first proposal lands stale. Warming
        // here pays the same cost once, before any round starts.
        // Non-fatal: a node that cannot build a verifier falls
        // back to the lazy build on first validation (and a PoS
        // -mode node never needs one at all).
        if let Err(e) = node.engine.warm_pow_verifier(node.engine.height()) {
            eprintln!("warning: PoW verifier warm-up failed: {e} (first validation will build it)");
        }
        // Phase 13: the engine's expected PoW target for the
        // replayed height (the advance inside replay set it per
        // height; this covers the empty-log case at height 0
        // and keeps `open()` the documented supply point).
        node.refresh_expected_pow_target();
        node.refresh_shared_view();
        Ok(node)
    }

    /// Replay the chain log onto the genesis state, rebuilding
    /// the engine at the replayed height. See `store.rs` for the
    /// torn-tail rule.
    fn replay(&mut self) -> Result<(), NodeError> {
        let (blocks, truncated) = self.log.replay()?;
        if truncated > 0 {
            eprintln!(
                "chain log: truncated {truncated} torn tail bytes (crash mid-write); \
                 those heights will be re-synced from peers"
            );
        }
        for fin in blocks {
            if fin.block.header.height != self.engine.height() {
                return Err(NodeError::LogGap {
                    expected: self.engine.height(),
                    got: fin.block.header.height,
                });
            }
            self.apply_block_and_advance(&fin)?;
        }
        if !self.finalized.is_empty() {
            let height = self.engine.height();
            let root = self.state.state_root();
            crate::store::write_status(
                &self.datadir,
                height,
                &root,
                self.net.connected_peers().len(),
                self.started_at.elapsed().as_secs(),
            )?;
            println!(
                "replayed {} finalized blocks; height {height}, state root {root}",
                self.finalized.len()
            );
        }
        Ok(())
    }

    /// Refresh the RPC snapshot from the live state (after
    /// replay and after every finalized block). The state is
    /// cloned: the RPC thread must never touch the live state.
    fn refresh_shared_view(&self) {
        if let Ok(mut view) = self.shared.lock() {
            let height = self.engine.height();
            // Phase 9 (ADR-048): the health check's "last
            // finalized block" timestamp moves only when the
            // height moves — a replay that lands on the same
            // height does not fake liveness.
            if height != view.height {
                view.last_finalized_at_unix = unix_now();
            }
            view.state = self.state.clone();
            view.height = height;
            // ADR-120: keep the snapshot's finalized blocks in
            // step for the `get_tx` / `get_block` scans. The
            // finalized list is append-only, so only the new
            // tail is cloned; the wholesale replace is a
            // defensive fallback that should never trigger
            // (nothing ever truncates or rewrites finalized
            // blocks).
            if view.blocks.len() < self.finalized.len() {
                let tail = &self.finalized[view.blocks.len()..];
                view.blocks.extend(tail.iter().cloned());
            } else if view.blocks.len() > self.finalized.len() {
                view.blocks = self.finalized.clone();
            }
            view.peer_count = self.net.connected_peers().len();
            view.agent_status = self.agent.as_ref().map(|a| a.status_snapshot(&self.state));
        }
    }

    /// Refresh only the agent status in the RPC snapshot (after
    /// an agent tick — cheap, no state clone).
    fn refresh_agent_status(&self) {
        if let Ok(mut view) = self.shared.lock() {
            view.agent_status = self.agent.as_ref().map(|a| a.status_snapshot(&self.state));
        }
    }

    /// One agent tick (Phase 6): the agent loop runs on the main
    /// loop thread, at most one transaction per tick.
    fn agent_tick(&mut self) {
        let ran = if let Some(agent) = &mut self.agent {
            agent.tick(&self.state, &self.mempool, self.chain_id, unix_now());
            true
        } else {
            false
        };
        if ran {
            self.refresh_agent_status();
        }
    }

    /// After a block finalizes: remove its transactions from the
    /// mempool, prune transactions that can never apply against
    /// the new state, and refresh the RPC snapshot.
    fn post_finalize(&mut self, fin: &FinalizedBlock) {
        let hashes: Vec<Hash> = fin.block.transactions.iter().map(|t| t.hash()).collect();
        if let Ok(mut pool) = self.mempool.lock() {
            pool.remove_many(&hashes);
            let dropped = pool.prune(&self.state);
            if dropped > 0 {
                eprintln!("mempool: pruned {dropped} transactions that can no longer apply");
            }
        }
        self.refresh_shared_view();
    }

    /// Number of heights finalized (== the next height to
    /// finalize, since heights start at 0 and are sequential).
    pub fn finalized_count(&self) -> usize {
        self.finalized.len()
    }

    /// Apply a finalized block to the state, apply the slashes
    /// for the evidence it carries, record it, and advance the
    /// engine to the next height. Mirrors the sim's
    /// `apply_block_and_advance` exactly (same rules, same
    /// order): slashes come only from the finalized block's
    /// evidence (ADR-015), each evidence key at most once, and
    /// the slash takes effect at this height boundary.
    fn apply_block_and_advance(&mut self, fin: &FinalizedBlock) -> Result<(), NodeError> {
        let ctx = BlockContext {
            chain_id: self.chain_id,
            prev_height: self.prev_height,
            prev_hash: self.prev_hash,
        };
        let header = fin.block.header.clone();
        // Phase 12 (ADR-088): the epoch advance lives inside
        // `State::apply_block` (on its scratch, atomically with
        // the block) — NOT here. Advancing `self.state` before
        // `apply_block` would both duplicate the advance and
        // leave the state advanced if the block then failed to
        // apply. The proposer does the same advance in
        // `build_block`, so both sides compute the same root.
        self.state
            .apply_block(&fin.block, &ctx)
            .map_err(|e| NodeError::ApplyFailed(format!("height {}: {e}", header.height)))?;
        for ev in &fin.evidence {
            let key = ev.key();
            if self.applied_evidence.contains(&key) {
                continue;
            }
            self.applied_evidence.insert(key);
            // Bonded stake first; locked unbonding stake if the
            // voter has left the bonded set (Phase 5, ADR-027);
            // nothing if the stake was already returned.
            sicash_consensus::slash_for_evidence(&mut self.state, &ev.first.vote.voter);
        }
        self.finalized.push(fin.clone());
        self.prev_hash = header.hash();
        self.prev_height = Some(header.height);
        // ADR-107: the height advanced, so the tie-break for
        // the old height is cleared wholesale.
        self.tiebreak.on_height_advanced();
        // Part F fix: the retained winner / competitor blocks
        // belong to the old height — clear them with the
        // tie-break (the engine clears its own fallback and lock
        // in `advance_height` below).
        self.winner_proposal = None;
        self.last_valid_competitor = None;
        // Phase 13: the validator set for the NEXT height, from
        // the post-block state — the single funnel (replay +
        // live). At every height >= transition_height this is
        // the capped top-100 set (identical to the bonded set
        // while <= 100 validators are bonded); elsewhere the
        // bonded set. Cap persistence past 100 bonded stays
        // open (ADR-093).
        let set = validator_set_for_height(&self.state, header.height + 1);
        self.engine.advance_height(set, &header);
        // ADR-111: the height advanced, so the round knowledge
        // from the old height is stale — reset to the engine's
        // new round (0). Without this, after any desynced height
        // the value sticks at 100+ and every new height's first
        // proposal goes out at that stale round (audit B3: round
        // 64 after any desync), re-seeding the misalignment the
        // vote buffer then has to heal.
        self.highest_round_seen = self.engine.round();
        // Phase 13: the advance cleared the engine's expected
        // PoW target — supply the fresh one for the new height.
        self.refresh_expected_pow_target();
        // Phase 13: the tip advanced, so any mining job is
        // stale — drop it (and its pending solution) and tell
        // the miner thread to stop grinding it. A fresh job
        // for the new tip is prepared on the next tick.
        self.mining_job = None;
        self.pending_solution = None;
        self.miner_idle_since = None;
        if let Some(tx) = &self.miner_job_tx {
            let _ = tx.send(MinerCommand::Stop);
        }
        self.proposed_round = None;
        self.round_since = Instant::now();
        self.last_finalized_at = Instant::now();
        Ok(())
    }

    /// If the engine finalized a block, persist it, apply it, and
    /// gossip it. The log append happens *before* the engine
    /// advances past the height, so a crash cannot lose a block
    /// the node already acted on.
    fn maybe_apply_finalized(&mut self) -> Result<(), NodeError> {
        if self.engine.finalized().is_some() {
            let fin = self.engine.take_finalized().expect("finalized checked");
            let height = fin.block.header.height;
            let hash = fin.block.hash();
            self.log.append(&fin)?;
            self.apply_block_and_advance(&fin)?;
            self.post_finalize(&fin);
            let root = self.state.state_root();
            crate::store::write_status(
                &self.datadir,
                self.engine.height(),
                &root,
                self.net.connected_peers().len(),
                self.started_at.elapsed().as_secs(),
            )?;
            println!("finalized height={height} hash={hash} state_root={root}");
            self.gossip.prune_below(self.engine.height());
            // Gossip the finalized block so lagging peers can
            // adopt it without a sync round-trip.
            let msg = WireMessage::Finalized(fin);
            self.net.broadcast(&msg, None);
        }
        Ok(())
    }

    /// The main loop. Runs until `--until-height` is reached,
    /// `--run-secs` elapses, or an unrecoverable error occurs.
    /// On return (success or error) the RPC socket file is
    /// removed when this node bound one (Phase 10, ADR-050);
    /// a kill by signal cannot run this, and the next start
    /// reclaims the stale file instead.
    pub fn run(&mut self) -> Result<(), NodeError> {
        let result = self.run_loop();
        self.remove_rpc_socket();
        result
    }

    /// Apply one dial result (ADR-110). A successful dial clears
    /// the address from `dial_outstanding` — without this, a peer
    /// dialled once successfully was never re-dialled after it
    /// died (the set was only cleared on dial failure), which
    /// stalled Part H at height 2589 when the P2P tunnel died.
    /// The attempt is timestamped on success too, so a flapping
    /// peer is re-dialled at most once per 5 s (the same bound
    /// the dial-candidates loop applies to failures).
    fn handle_dial_result(&mut self, result: DialResult) {
        match result {
            DialResult::Ok(peer, addr) => {
                self.dial_outstanding.remove(&addr);
                self.dial_last_attempt.insert(addr.clone(), Instant::now());
                // ADR-114: record the address this peer was
                // dialled at, and log the connect only the FIRST
                // time — before this fix every redundant re-dial
                // of a healthy peer (every 5 s) printed
                // "connected peer=" again.
                let first = self
                    .dial_addr_by_peer
                    .insert(peer, addr)
                    .is_none();
                if first {
                    println!("connected peer={}", peer.to_hex());
                }
            }
            DialResult::Failed(addr, err) => {
                self.dial_outstanding.remove(&addr);
                self.dial_last_attempt.insert(addr.clone(), Instant::now());
                eprintln!("dial {addr} failed: {err}");
            }
        }
    }

    /// The main loop body (see `run` for the shutdown wrapper).
    fn run_loop(&mut self) -> Result<(), NodeError> {
        println!(
            "SICASH node: peer_id={} address={} listen={} chain_id={} height={}",
            self.my_peer_id.to_hex(),
            self.my_address.to_hex(),
            self.net.listen_addr(),
            self.chain_id,
            self.engine.height()
        );
        loop {
            let tick_start = Instant::now();
            self.engine.set_now(unix_now());

            // 1. Drain dial results.
            while let Ok(result) = self.dial_rx.try_recv() {
                self.handle_dial_result(result);
            }

            // 1b. ADR-128 catch-up: hand every peer that
            // connected since the last tick the current
            // height's held proposals and this node's own
            // current-round votes, so a restarted peer
            // realigns immediately instead of drifting
            // round-by-round toward a round gap no live
            // message can close.
            self.send_catch_up_to_new_peers();

            // 2. Drain the network inbox. Priority lane (Q-15):
            // evidence is handled before ordinary traffic
            // already queued in the same tick, so a conflicting
            // vote is acted on before the quorum it would
            // exclude the equivocator from can form. The sort
            // is stable, so order within each class is kept;
            // classification reads the gossip layer's
            // first-seen table as of the start of the batch (a
            // vote conflicting with another vote in the SAME
            // batch still reaches the engine right after it —
            // see the ADR for this limit).
            // Bounded per tick (audit N3): a flooding peer
            // must not starve act()/timeouts/maintenance —
            // the rest of the queue is handled next tick.
            let mut batch = Vec::new();
            while batch.len() < MAX_INBOUND_BATCH {
                match self.inbox.try_recv() {
                    Ok(inb) => batch.push(inb),
                    Err(_) => break,
                }
            }
            batch.sort_by_key(|inb| {
                self.gossip.classify(&inb.msg) != GossipClass::Evidence
            });
            for inb in batch {
                if let Err(e) = self.handle_inbound(inb) {
                    eprintln!("inbound handling error: {e}");
                }
                self.maybe_apply_finalized()?;
            }

            // 3. Mining: prepare a job for the current tip when
            // due (Phase 13). The background thread grinds it;
            // solutions arrive on the channel and are proposed
            // in `act()`.
            self.maybe_prepare_mining_job(unix_now());

            // 3b. Act: propose / prevote / precommit.
            let outgoing = self.act();
            for msg in outgoing {
                self.net.broadcast(&msg, None);
            }
            self.maybe_apply_finalized()?;

            // 3c. Agent tick: at most one transaction per tick.
            self.agent_tick();

            // Track round/height changes for the round timeout:
            // a round that just started (by proposal jump or by
            // advancing a height) gets its full timeout.
            if self.engine.round() != self.last_round || self.engine.height() != self.last_height {
                // ADR-107: drop tie-break observations for rounds
                // the engine has left behind (stale hashes are
                // not live candidates for a future freeze). The
                // height-advance clear already ran in
                // `apply_block_and_advance`; this only prunes
                // round observations.
                self.tiebreak.prune_before(self.engine.round());
                self.last_round = self.engine.round();
                self.last_height = self.engine.height();
                self.round_since = Instant::now();
            }

            // 4. Round timeout / vote-driven advance (ADR-112):
            // force a round end after the round's effective
            // timeout (2 s + ADR-111 jitter) without progress, or
            // as soon as the round's votes are all in (a silent
            // or crashed proposer must not stall the height
            // forever, and a decided round must not burn its
            // remaining timeout).
            if self.round_should_end() {
                if self.engine.round_votes_complete()
                    && self.round_since.elapsed() < self.round_timeout()
                {
                    eprintln!(
                        "round end early height={} round={} reason=all-votes-in",
                        self.engine.height(),
                        self.engine.round()
                    );
                }
                let timeouts = self.force_round_end();
                for msg in timeouts {
                    self.net.broadcast(&msg, None);
                }
            }

            // 5. Maintenance: dials, sync requests, score decay.
            if self.last_maintenance.elapsed() >= MAINTENANCE_INTERVAL {
                self.last_maintenance = Instant::now();
                self.maintenance();
            }

            // 6. Exit conditions.
            if let Some(target) = self.until_height {
                if self.engine.height() >= target {
                    println!(
                        "reached height {target} (finalized {} blocks, state root {}); exiting",
                        self.finalized_count(),
                        self.state.state_root()
                    );
                    return Ok(());
                }
            }
            if let Some(deadline) = self.deadline {
                if Instant::now() >= deadline {
                    println!(
                        "run time elapsed ({}s): height {}, finalized {} blocks; exiting",
                        self.started_at.elapsed().as_secs(),
                        self.engine.height(),
                        self.finalized_count()
                    );
                    return Ok(());
                }
            }

            // 7. Sleep the rest of the tick.
            let elapsed = tick_start.elapsed();
            if elapsed < TICK {
                std::thread::sleep(TICK - elapsed);
            }
        }
    }

    /// Act for one tick: propose if designated (PoS) or from a
    /// mined solution (PoW), prevote, precommit. Returns messages
    /// to broadcast. Mirrors the sim's `act`.
    fn act(&mut self) -> Vec<WireMessage> {
        let mut out = Vec::new();
        if self.engine.finalized().is_some() {
            return out;
        }
        let now = unix_now();
        // Phase 13: drain mining events. Keep the latest
        // solution that matches the active job and the current
        // height; drop stale ones (the tip advanced since the
        // solution was found — the job was dropped with it).
        // A solution also marks the miner idle (it blocks on
        // the job channel after sending); so does an idle
        // report for the current job. Both arm the re-job
        // timer in `maybe_prepare_mining_job`.
        while let Some(ev) = self
            .miner_solution_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            match ev {
                MinerEvent::Solved(sol) => {
                    if solution_is_current(&self.mining_job, &sol, self.engine.height()) {
                        self.pending_solution = Some(sol);
                        self.miner_idle_since = Some(Instant::now());
                    }
                }
                MinerEvent::Idle { job_id } => {
                    // Only the current job's report counts: a
                    // stale Idle (the job was already replaced)
                    // must not retire a job the miner is now
                    // grinding.
                    if self.mining_job.as_ref().map_or(false, |j| j.id == job_id) {
                        self.miner_idle_since = Some(Instant::now());
                    }
                }
            }
        }
        // Propose. One proposal per round: `proposed_round`
        // marks the round we already proposed in.
        if self.proposed_round != Some(self.engine.round()) {
            match mode_at_height(&self.state, self.engine.height()) {
                ChainMode::Pow => {
                    // PoW mode: propose only from a mined
                    // solution, at the engine's current round.
                    // The engine (W2, contract §5) skips the
                    // designated-proposer check in PoW mode —
                    // ANY proposer with a valid PoW solution may
                    // propose at any round — and verifies the
                    // solution on receipt (target + light
                    // RandomX check against the target this node
                    // supplied via `set_expected_pow_target`).
                    // Re-propose the SAME block every round
                    // until the height finalizes: the solution
                    // stays pending while its job lives (cleared
                    // with the job on tip advance / rejection).
                    //
                    // ADR-106 proposal jitter (PoW only): do not
                    // propose our own block the instant the round
                    // starts. Wait this round's drawn delay
                    // (`pow_propose_delay`, fresh every round from
                    // our per-process seed) first. Both nodes
                    // tick every 100 ms with 2 s rounds, so
                    // without the wait their tick phases stay
                    // aligned forever: each node feeds its own
                    // block to its own engine synchronously
                    // before the peer's proposal can arrive, and
                    // the peer's re-proposal — delivered every
                    // round since the gossip fix — is rejected as
                    // DuplicateProposal in every round (observed:
                    // 200+ rounds stuck at one height with
                    // rejections logged every round). With
                    // independent per-round delays, the earlier
                    // node wins the round: its proposal reaches
                    // the peer before the peer's delay expires,
                    // the peer accepts it (it holds no proposal
                    // yet) and both prevote the same block. The
                    // delay is below ROUND_TIMEOUT, so a node
                    // with no peer proposal still proposes within
                    // the round; prevote/precommit below run
                    // regardless, so a peer proposal received
                    // during the wait is voted on at once.
                    // Part F wedge fix (primary): locked-value
                    // re-proposal (Tendermint's locked-proposer
                    // rule, never implemented for PoW mode). A
                    // node locked on L re-proposes L itself every
                    // round instead of a freshly mined block, so
                    // the locked value becomes a live proposal
                    // again: the peer's candidate set becomes
                    // {own, L}, the tie-break freezes on the min,
                    // and both nodes can prevote L to a polka.
                    // The re-proposal is prompt (no jitter wait):
                    // it must reach the peer before the peer's
                    // jitter expires, so the peer adopts L
                    // first-seen instead of racing its own block.
                    // It is skipped when the engine already holds
                    // a proposal this round (a re-proposal would
                    // be rejected as a duplicate; retry next
                    // round). While locked, the mined branch below
                    // is skipped entirely even then: the node's
                    // prevote is the locked value regardless, so
                    // proposing a mined block can only lose the
                    // race and drop the job on rejection. The job
                    // and solution survive for after the height
                    // advances. When no block was retained at lock
                    // time (`locked_block` is None), this is a
                    // no-op and behaviour is unchanged.
                    //
                    // ADR-125: the re-proposal duty extends from
                    // the locked block to the engine's
                    // `repropose_block()` — the valid value's
                    // block whenever a prevotable polka'd value
                    // dominates the lock (including no lock at
                    // all), else the locked block. Live Part K
                    // height 891: the bootstrap never locked
                    // (its precommit was burned by a timeout
                    // before the polka was visible), so it had
                    // no re-proposal duty and no memory of the
                    // polka; it prevoted nil against the locked
                    // majority for 118 rounds. An unlocked node
                    // holding a polka'd block now re-proposes
                    // it promptly every round, exactly like a
                    // locked node, and the mined branch is
                    // skipped while it holds one: proposing a
                    // mined block against the valid value can
                    // only re-split the round. The re-proposal
                    // does not consult the tie-break stand-down
                    // (it never did for the locked block): when
                    // a valid value exists it dominates a
                    // min-hash winner, because the network has
                    // already polka'd it once.
                    let mut proposed_repropose = false;
                    if let Some(repropose_block) = self.engine.repropose_block().cloned() {
                        if !self.engine.has_proposal() {
                            let round = self.propose_round();
                            let height = self.engine.height();
                            if let Some(msg) =
                                self.propose_block(repropose_block.clone(), round)
                            {
                                self.tiebreak.note_candidate(
                                    height,
                                    round,
                                    repropose_block.hash(),
                                );
                                let locked_hash = self
                                    .engine
                                    .locked_block()
                                    .map(|b| b.hash());
                                if locked_hash == Some(repropose_block.hash()) {
                                    eprintln!(
                                        "locked re-propose height={height} round={round} block={}",
                                        short_hash(&repropose_block.hash())
                                    );
                                } else {
                                    let valid_round = self
                                        .engine
                                        .valid_value()
                                        .map(|(_, r)| r)
                                        .unwrap_or(0);
                                    eprintln!(
                                        "valid-value re-propose height={height} round={round} block={} valid_round={valid_round}",
                                        short_hash(&repropose_block.hash())
                                    );
                                }
                                self.proposed_round = Some(round);
                                out.push(msg);
                                proposed_repropose = true;
                            }
                        }
                    }
                    let skip_mined =
                        proposed_repropose || self.engine.repropose_block().is_some();
                    if let Some(sol) = self
                        .pending_solution
                        .filter(|_| !skip_mined)
                    {
                        let key = (self.engine.height(), self.engine.round());
                        if self.propose_delay_key != key {
                            self.propose_delay_key = key;
                            self.propose_delay =
                                pow_propose_delay(self.propose_seed, key.0, key.1);
                        }
                        if self.round_since.elapsed() >= self.propose_delay {
                            if let Some(job) = self.mining_job.clone() {
                                // Propose at the network's round, not
                                // ours (see `propose_round`): our round
                                // may lag peers' after a stall, and a
                                // proposal for a past round is rejected
                                // by every peer. Our own engine jumps
                                // to that round on the valid proposal.
                                let round = self.propose_round();
                                match self.build_block_from_job(&job, sol.nonce) {
                                    Some(block) => {
                                        let own_hash = block.hash();
                                        let height = self.engine.height();
                                        // ADR-107 tie-break: a frozen
                                        // winner that is not our block
                                        // means we lost the previous
                                        // split round — stand down this
                                        // round instead of re-splitting
                                        // it. The solution stays pending
                                        // and the job is NOT dropped
                                        // (unlike the rejection path
                                        // below); prevote/precommit
                                        // below still run, so the
                                        // winner's block gets our
                                        // prevote at once. The
                                        // stand-down is tagged with the
                                        // engine round (the round whose
                                        // end evaluates it), while our
                                        // own candidate below is tagged
                                        // with the propose round (the
                                        // round the block is in play
                                        // at — equal in the normal
                                        // aligned case).
                                        if self.tiebreak.stands_down(height, own_hash) {
                                            eprintln!(
                                                "tiebreak standdown height={height} round={round} winner={} own={}",
                                                short_hash(
                                                    &self
                                                        .tiebreak
                                                        .winner_for(height)
                                                        .expect("stands_down implies a winner")
                                                ),
                                                short_hash(&own_hash)
                                            );
                                            self.tiebreak.note_stood_down(
                                                height,
                                                self.engine.round(),
                                            );
                                        } else {
                                                // Our own attempt is a trusted
                                                // tie-break candidate (locally
                                                // built; the peer validates it
                                                // independently before trusting
                                                // it — see `handle_inbound`).
                                                self.tiebreak.note_candidate(height, round, own_hash);
                                            // §4 L5: the proposal race
                                            // for this round — delay
                                            // drawn, round time elapsed,
                                            // whether the engine already
                                            // held a peer proposal, and
                                            // the outcome. `held_peer`
                                            // is read BEFORE
                                            // `propose_block` feeds our
                                            // own block to the engine.
                                            let held_peer = self.engine.has_proposal();
                                            let delay_ms = self.propose_delay.as_millis();
                                            let round_elapsed_ms =
                                                self.round_since.elapsed().as_millis();
                                            if let Some(msg) = self.propose_block(block, round) {
                                                eprintln!(
                                                    "propose race height={height} round={round} delay_ms={delay_ms} round_elapsed_ms={round_elapsed_ms} held_peer={held_peer} outcome=accepted"
                                                );
                                                self.proposed_round = Some(round);
                                                out.push(msg);
                                            } else {
                                                eprintln!(
                                                    "propose race height={height} round={round} delay_ms={delay_ms} round_elapsed_ms={round_elapsed_ms} held_peer={held_peer} outcome=rejected"
                                                );
                                                // Our own proposal was
                                                // rejected: drop the job.
                                                self.mining_job = None;
                                                self.pending_solution = None;
                                            }
                                        }
                                    }
                                    None => {
                                        // The rebuild disagreed with
                                        // the job (state moved on):
                                        // drop the job.
                                        eprintln!(
                                            "mined block rebuild disagreed with its job; dropping job"
                                        );
                                        self.mining_job = None;
                                        self.pending_solution = None;
                                    }
                                }
                            }
                        }
                    }
                }
                ChainMode::Pos => {
                    // PoS mode: the designated proposer proposes.
                    // ADR-125: when the engine holds a
                    // re-proposable value (a prevotable valid
                    // value dominating the lock, else the
                    // locked block), the designated proposer
                    // re-proposes THAT block instead of
                    // building a fresh one — Tendermint's
                    // valid-value proposer rule. No validation
                    // change is needed: `validate_proposal_block`
                    // deliberately does not require the block
                    // header's proposer to match the proposal's
                    // proposer (the header records who built
                    // the block; the proposal records who
                    // re-proposes it this round), and the
                    // designated-proposer check in
                    // `on_proposal` is satisfied because this
                    // node IS the designated proposer. Skipped
                    // when the engine already holds a proposal
                    // this round (a re-proposal would be a
                    // duplicate); if the re-proposal is
                    // rejected for any reason, fall back to a
                    // freshly built block so the round still
                    // gets a proposal.
                    if self.engine.proposer_for(self.engine.round()) == Some(self.my_address) {
                        let round = self.engine.round();
                        let mut proposed = false;
                        if !self.engine.has_proposal() {
                            if let Some(repropose_block) =
                                self.engine.repropose_block().cloned()
                            {
                                if let Some(msg) =
                                    self.propose_block(repropose_block.clone(), round)
                                {
                                    eprintln!(
                                        "pos re-propose height={} round={round} block={}",
                                        self.engine.height(),
                                        short_hash(&repropose_block.hash())
                                    );
                                    self.proposed_round = Some(round);
                                    out.push(msg);
                                    proposed = true;
                                }
                            }
                        }
                        if !proposed {
                            let block = self.build_block(now);
                            if let Some(msg) = self.propose_block(block, round) {
                                self.proposed_round = Some(round);
                                out.push(msg);
                            }
                        }
                    }
                }
            }
        }
        // Part F wedge fix (complement): keep the engine's
        // prevote fallback in sync with the frozen winner. While
        // a winner is frozen and this node retains its block, the
        // engine prevotes the winner from memory in rounds where
        // no proposal arrived (live round 1227); otherwise the
        // fallback is cleared, so the engine waits as before.
        // The fallback never feeds the first-seen decision — only
        // `prevote_choice` consults it.
        //
        // ADR-125: the tie-break yields to a prevotable valid
        // value. The engine already prevotes the valid value
        // ahead of the fallback, so clearing the fallback here
        // changes no prevote; it keeps the node's retained
        // winner from masquerading as the value to converge
        // on when the network has already polka'd a different
        // block (the min-hash winner is a tie-break heuristic,
        // the polka is evidence). A valid value whose body is
        // NOT held does not displace the fallback: the winner
        // is still the best convergence target available.
        {
            let height = self.engine.height();
            let winner = self.tiebreak.winner_for(height);
            let retained = self.winner_proposal.as_ref().filter(|p| {
                winner.map_or(false, |w| p.block.hash() == w) && p.height == height
            });
            match retained {
                Some(prop) if self.engine.prevotable_valid_value().is_none() => {
                    self.engine.set_prevote_fallback(prop)
                }
                _ => self.engine.clear_prevote_fallback(),
            }
        }
        // Prevote. The persisted-vote guard (audit R1) is
        // checked before the engine casts, so a vote that
        // would fall behind the last-signed vote never
        // enters the tally as an unsigned placeholder.
        if !self.vote_step_blocked(VoteType::Prevote) {
            if let Some(vote) = self.engine.take_prevote() {
                if let Some(msg) = self.emit_vote(vote) {
                    out.push(msg);
                }
            }
        }
        // Precommit. Also skipped when the polka's choice
        // conflicts with the persisted precommit at this
        // (height, round): `take_precommit` can finalize
        // locally on our own vote, and finalizing on a vote
        // the guard would refuse to sign would diverge this
        // node from the network.
        if !self.vote_step_blocked(VoteType::Precommit) {
            if self.precommit_would_conflict() {
                let vote = Vote {
                    voter: self.my_address,
                    height: self.engine.height(),
                    round: self.engine.round(),
                    vote_type: VoteType::Precommit,
                    block_hash: self.engine.prevote_polka(self.engine.round()).flatten(),
                };
                self.log_vote_refusal(
                    &vote,
                    "precommit choice conflicts with the persisted last-signed vote at this height/round",
                );
            } else if let Some(vote) = self.engine.take_precommit() {
                if let Some(msg) = self.emit_vote(vote) {
                    out.push(msg);
                }
            }
        }
        out
    }

    /// Propose `block` at the engine's current round: attach
    /// actionable double-sign evidence, feed it to our own
    /// engine, and return the broadcast message when accepted.
    /// When the engine rejects our own proposal, log it (as
    /// today) and return `None` — the caller drops the job
    /// (PoW) or simply does not broadcast (PoS).
    /// Whether the current round should end now (ADR-112): the
    /// round's effective timeout elapsed (2 s + ADR-111 jitter),
    /// OR every vote for the round is already in (the outcome
    /// is fully determined — see
    /// `Engine::round_votes_complete` — so waiting out the
    /// timeout is pure dead time). A finalized height never ends
    /// its round: finality advances the height instead.
    fn round_should_end(&self) -> bool {
        self.engine.finalized().is_none()
            && (self.round_since.elapsed() >= self.round_timeout()
                || self.engine.round_votes_complete())
    }

    /// This round's effective timeout (ADR-111): the 2 s base
    /// plus the round's deterministic per-process jitter in
    /// [0, 500 ms). Two nodes with the same tick phase drift
    /// apart by up to 500 ms per round instead of staying
    /// phase-locked forever, which is what lets a proposal land
    /// while both are in the same round. The jitter is redrawn
    /// per (height, round), so a node never waits more than
    /// 2.5 s for a round end.
    fn round_timeout(&self) -> Duration {
        ROUND_TIMEOUT
            + round_timeout_jitter(
                self.propose_seed,
                self.engine.height(),
                self.engine.round(),
            )
    }

    /// Round to propose at in PoW mode: our own round, or the
    /// highest round seen from a peer's same-height vote or
    /// proposal, whichever is higher. Peers reject proposals for
    /// a round below theirs and jump to a valid higher-round
    /// proposal, so proposing at the network's round is what
    /// lets a lagging miner rejoin. The climb is capped at +64
    /// rounds: a peer's round claim is unauthenticated for this
    /// purpose, and an unbounded jump could push the u32 round
    /// counter near overflow.
    fn propose_round(&self) -> u32 {
        let own = self.engine.round();
        self.highest_round_seen
            .min(own.saturating_add(64))
            .max(own)
    }

    /// Double-sign evidence this node can still act on:
    /// observed by the engine, not yet applied as a slash,
    /// and actionable at the current height. Carried by
    /// every proposal this node originates (live proposals
    /// and ADR-128 catch-up re-proposals alike), so a
    /// receiver validates the same evidence set a live
    /// re-proposal would carry.
    fn actionable_evidence(&self) -> Vec<DoubleSignEvidence> {
        self.engine
            .evidence()
            .iter()
            .filter(|ev| {
                !self.applied_evidence.contains(&ev.key())
                    && self.engine.evidence_actionable(ev)
            })
            .cloned()
            .collect()
    }

    fn propose_block(&mut self, block: Block, round: u32) -> Option<WireMessage> {
        let evidence = self.actionable_evidence();
        let prop = Proposal {
            height: self.engine.height(),
            round,
            proposer: self.my_address,
            block,
            evidence,
        };
        match self.engine.on_proposal(prop.clone(), &self.state) {
            ProposalOutcome::Accepted => Some(WireMessage::Proposal(prop)),
            ProposalOutcome::Rejected(e) => {
                // Our own proposal is invalid: a bug, not a
                // peer attack. Log it and do not broadcast.
                eprintln!("own proposal rejected: {e}");
                None
            }
        }
    }

    /// The ADR-128 catch-up bundle for a newly connected
    /// peer: everything the peer needs to realign to this
    /// node's current height and round in seconds instead
    /// of drifting round-by-round (live Part K height 2421:
    /// a restarted trio resumed ~140 rounds behind, beyond
    /// ADR-127's evidence window, and no live proposal
    /// existed to jump on — the only body copy sat in the
    /// bootstrap's retained tie-break winner).
    ///
    /// Contents, in send order (one TCP connection preserves
    /// it, so the receiver realigns its round before the
    /// votes arrive):
    /// 1. The held proposals as originally received (slot,
    ///    locked, valid-value, and tie-break-fallback
    ///    bodies — `Engine::catch_up_proposals`). A receiver
    ///    behind by less than the ADR-127 window validates
    ///    and caches an earlier round's body through the
    ///    past-round path; in PoS mode this original form is
    ///    also the only one whose designated-proposer check
    ///    can pass.
    /// 2. For each held body proposed in an earlier round, a
    ///    re-proposal at this node's current round, built
    ///    exactly like a live re-proposal (`propose_block`:
    ///    this node as proposer, current actionable
    ///    evidence) but NOT fed to this node's own engine —
    ///    the slot may already hold a proposal, and the
    ///    bundle is for the receiver, whose ADR-124 jump
    ///    path validates it fully before jumping. Without
    ///    the re-rounded form, a peer more than 64 rounds
    ///    behind could neither jump (the original's round
    ///    is behind it) nor cache (outside its ADR-127
    ///    window).
    /// 3. This node's own current-round prevote and
    ///    precommit, byte-identical to their original
    ///    broadcasts (`Engine::catch_up_votes`). Peers'
    ///    votes are never re-sent: that would be gossip
    ///    amplification, and the receiver reconstructs the
    ///    tallies from the own-votes in every bundle it
    ///    receives.
    ///
    /// Bounded by construction: at most 4 held proposals
    /// (slot/lock/valid-value/fallback, deduplicated), at
    /// most 3 re-rounded variants (the slot's round is the
    /// current round), and at most 2 votes — 9 messages,
    /// current height only. The receiver runs every message
    /// through the ordinary inbound paths; catch-up changes
    /// delivery timing, never acceptance rules.
    fn catch_up_messages(&self) -> Vec<WireMessage> {
        let mut out = Vec::new();
        let round = self.engine.round();
        let proposals = self.engine.catch_up_proposals();
        for p in &proposals {
            out.push(WireMessage::Proposal(p.clone()));
        }
        let evidence = self.actionable_evidence();
        for p in &proposals {
            if p.round < round {
                out.push(WireMessage::Proposal(Proposal {
                    height: self.engine.height(),
                    round,
                    proposer: self.my_address,
                    block: p.block.clone(),
                    evidence: evidence.clone(),
                }));
            }
        }
        for sv in self.engine.catch_up_votes() {
            out.push(WireMessage::Vote(sv));
        }
        debug_assert!(
            out.len() <= 9,
            "catch-up bundle bound: {} messages",
            out.len()
        );
        out
    }

    /// Send the ADR-128 catch-up bundle to every peer that
    /// connected since the last tick (ADR-128). Runs on the
    /// main loop, where the engine state the bundle is built
    /// from lives; `connected_peers` only ever contains
    /// peers whose mutual-TLS + signed-Hello handshake
    /// completed and was bound to the connection (ADR-049 /
    /// audit N2), in both dial directions, so the bundle is
    /// never sent to an unauthenticated peer. A peer that
    /// disconnects leaves `catchup_sent`, so its next
    /// connection earns a fresh bundle; a send failure
    /// disconnects the peer inside `TcpNetwork::send`, so
    /// the retry happens on reconnect, never in a loop.
    fn send_catch_up_to_new_peers(&mut self) {
        let connected = self.net.connected_peers();
        self.catchup_sent.retain(|p| connected.contains(p));
        let fresh: Vec<PeerId> = connected
            .iter()
            .filter(|p| !self.catchup_sent.contains(p))
            .copied()
            .collect();
        if fresh.is_empty() {
            return;
        }
        let bundle = self.catch_up_messages();
        for peer in fresh {
            for msg in &bundle {
                let _ = self.net.send(&peer, msg);
            }
            self.catchup_sent.insert(peer);
            if !bundle.is_empty() {
                eprintln!(
                    "catch-up sent peer={} height={} round={} messages={}",
                    peer.to_hex(),
                    self.engine.height(),
                    self.engine.round(),
                    bundle.len()
                );
            }
        }
    }

    /// The step order of a vote type within one round:
    /// prevote before precommit. The persisted-vote guard
    /// compares (height, round, step) lexicographically.
    fn vote_step(vote_type: VoteType) -> u8 {
        match vote_type {
            VoteType::Prevote => 0,
            VoteType::Precommit => 1,
        }
    }

    /// True when signing ANY vote of `vote_type` at the
    /// engine's current (height, round) would fall behind
    /// the persisted last-signed vote in (height, round,
    /// step) order (audit R1). After a restart the engine
    /// resumes at round 0, but the pre-crash process may
    /// already have signed votes at higher rounds of this
    /// height — forgotten except for the last one. Signing
    /// behind that point risks conflicting with a forgotten
    /// vote, so the node waits (rounds climb again via
    /// proposals) instead of voting. Checked BEFORE the
    /// engine casts, so no unsigned placeholder enters the
    /// tally for a vote that will never be signed.
    fn vote_step_blocked(&self, vote_type: VoteType) -> bool {
        let Some(prev) = &self.last_signed_vote else {
            return false;
        };
        let p = &prev.vote;
        let height = self.engine.height();
        let round = self.engine.round();
        height < p.height
            || (height == p.height
                && (round < p.round
                    || (round == p.round
                        && Self::vote_step(vote_type) < Self::vote_step(p.vote_type))))
    }

    /// True when the precommit the engine would cast now
    /// (the prevote polka's choice) conflicts with the
    /// persisted precommit at this (height, round) (audit
    /// R1). Checked before `take_precommit`, because that
    /// call can finalize locally on the node's own vote —
    /// finalizing on a vote the guard would then refuse to
    /// sign would diverge this node from the network.
    fn precommit_would_conflict(&self) -> bool {
        let Some(prev) = &self.last_signed_vote else {
            return false;
        };
        let p = &prev.vote;
        if p.height != self.engine.height()
            || p.round != self.engine.round()
            || p.vote_type != VoteType::Precommit
        {
            return false;
        }
        match self.engine.prevote_polka(self.engine.round()) {
            Some(choice) => choice != p.block_hash,
            None => false, // No polka: take_precommit casts nothing.
        }
    }

    /// Log a vote refusal once per (height, round, type).
    fn log_vote_refusal(&mut self, vote: &Vote, reason: &str) {
        let key = (vote.height, vote.round, vote.vote_type);
        if self.vote_refusal_logged != Some(key) {
            self.vote_refusal_logged = Some(key);
            eprintln!(
                "refusing to sign vote height={} round={} type={:?}: {reason}",
                vote.height, vote.round, vote.vote_type
            );
        }
    }

    /// Sign a vote, persist it as the last-signed vote, record
    /// the signed vote in the engine (so the finality proof
    /// holds real signatures), and wrap it as an outgoing
    /// message. Mirrors the sim's `emit_vote` (without the
    /// Byzantine double-vote branch: this node is honest).
    ///
    /// Audit R1 guard: a vote that conflicts with the
    /// persisted last-signed vote (same height/round/type,
    /// different block hash) is never signed — signing it
    /// would be slashable double-sign evidence against this
    /// validator. Instead the ORIGINAL signed vote is
    /// re-recorded in the engine (repairing the tally
    /// placeholder the cast just made) and re-broadcast, so
    /// peers that missed it before a crash still see it. A
    /// vote behind the persisted (height, round, step)
    /// order is refused outright. The signed vote is
    /// persisted (atomic + synced) BEFORE it is returned
    /// for broadcast; if persistence fails, the vote is not
    /// broadcast at all.
    fn emit_vote(&mut self, vote: Vote) -> Option<WireMessage> {
        if let Some(prev) = self.last_signed_vote.clone() {
            let p = &prev.vote;
            let behind = vote.height < p.height
                || (vote.height == p.height
                    && (vote.round < p.round
                        || (vote.round == p.round
                            && Self::vote_step(vote.vote_type)
                                < Self::vote_step(p.vote_type))));
            if behind {
                self.log_vote_refusal(
                    &vote,
                    "behind the persisted last-signed vote (restart guard)",
                );
                return None;
            }
            if vote.height == p.height
                && vote.round == p.round
                && vote.vote_type == p.vote_type
                && vote.block_hash != p.block_hash
            {
                self.log_vote_refusal(
                    &vote,
                    "conflicts with the persisted last-signed vote at this height/round; re-broadcasting the original vote instead",
                );
                self.engine.record_own_signed_vote(prev.clone());
                return Some(WireMessage::Vote(prev));
            }
        }
        let signed = SignedVote::sign(self.chain_id, vote.clone(), &self.signing_key);
        if let Err(e) = save_last_vote(&self.datadir, &signed) {
            eprintln!(
                "refusing to broadcast vote height={} round={} type={:?}: could not persist last-signed vote: {e}",
                vote.height, vote.round, vote.vote_type
            );
            return None;
        }
        self.last_signed_vote = Some(signed.clone());
        self.engine.record_own_signed_vote(signed.clone());
        Some(WireMessage::Vote(signed))
    }

    /// Retain the frozen tie-break winner's block for
    /// prevote-from-memory (Part F fix, complement). Prefer the
    /// latest validated competitor — a block the engine rejected
    /// as a first-seen duplicate but validated — else the
    /// proposal the engine currently holds (our own block, or an
    /// accepted peer proposal). Either way the retained block is
    /// a validated block for this height. When neither holds the
    /// winner (e.g. the winner is our own block, rejected locally
    /// and never broadcast), nothing is retained and the node
    /// degrades to the old behaviour for that freeze.
    fn retain_frozen_winner(&mut self, winner: Hash) {
        if let Some(p) = &self.last_valid_competitor {
            if p.block.hash() == winner {
                self.winner_proposal = Some(p.clone());
                return;
            }
        }
        if let Some(p) = self.engine.proposal() {
            if p.block.hash() == winner {
                self.winner_proposal = Some(p.clone());
            }
        }
    }

    /// Force the round to end: timeout votes, then advance the
    /// round. Returns messages to broadcast.
    fn force_round_end(&mut self) -> Vec<WireMessage> {
        let mut out = Vec::new();
        // Timeout votes go through the same persisted-vote
        // guard as ordinary votes (audit R1): a nil timeout
        // vote at a (height, round, type) already signed
        // before a restart would be a double-sign. The
        // step-blocked pre-check keeps the engine from
        // casting a placeholder for a vote that cannot be
        // signed; exact conflicts are handled in
        // `emit_vote` (the original vote is re-broadcast).
        if !self.vote_step_blocked(VoteType::Prevote) {
            if let Some(vote) = self.engine.prevote_timeout() {
                if let Some(msg) = self.emit_vote(vote) {
                    out.push(msg);
                }
            }
        }
        if !self.vote_step_blocked(VoteType::Precommit) {
            if let Some(vote) = self.engine.precommit_timeout() {
                if let Some(msg) = self.emit_vote(vote) {
                    out.push(msg);
                }
            }
        }
        // §4 L7: snapshot the round just ended BEFORE
        // `advance_round` clears the proposal and vote flags.
        // The timeout votes above are part of this round's
        // tally. A split round is visible here as one line
        // instead of inferable from proposal collisions.
        let height = self.engine.height();
        let round = self.engine.round();
        let tally = self.engine.prevote_tally(round);
        let polka = self.engine.prevote_polka(round);
        eprintln!(
            "round end height={height} round={round} prevote_tally={} polka={}",
            fmt_prevote_tally(&tally),
            fmt_polka(polka)
        );
        // ADR-107 tie-break (PoW mode only): evaluate the round
        // just ended — freeze a winner on a split round, void
        // when the winner's block stopped arriving while we
        // stood down. The tallies above are the input (a polka
        // means the round was converging already). Rounds that
        // end by proposal jump are not evaluated: the jump
        // itself delivered a valid block.
        if mode_at_height(&self.state, height) == ChainMode::Pow {
            match self.tiebreak.on_round_end(height, round, polka.is_some()) {
                TieBreakEvent::Frozen {
                    winner,
                    candidates,
                } => {
                    eprintln!(
                        "tiebreak freeze height={height} round={round} winner={} candidates={candidates}",
                        short_hash(&winner)
                    );
                    // Part F fix (complement): retain the frozen
                    // winner's block for prevote-from-memory.
                    self.retain_frozen_winner(winner);
                }
                TieBreakEvent::Refrozen {
                    winner,
                    candidates,
                } => {
                    eprintln!(
                        "tiebreak refreeze height={height} round={round} winner={} candidates={candidates}",
                        short_hash(&winner)
                    );
                    self.retain_frozen_winner(winner);
                }
                TieBreakEvent::Voided { winner } => {
                    eprintln!(
                        "tiebreak void height={height} round={round} winner={} reason=empty-standdown-round",
                        short_hash(&winner)
                    );
                    // The freeze is gone: the retained winner's
                    // block must go with it, or the engine would
                    // keep prevoting a stale winner.
                    self.winner_proposal = None;
                    self.engine.clear_prevote_fallback();
                }
                TieBreakEvent::Kept | TieBreakEvent::Noop => {}
            }
        }
        self.engine.advance_round();
        self.round_since = Instant::now();
        out
    }

    /// This node's Ed25519 public key: the `proposer_pubkey`
    /// every block it builds carries (Phase 13).
    fn my_pubkey(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    /// Supply the engine with the expected DAA target for the
    /// current height (Phase 13, contract §4 — W2's setter
    /// plumbing). `Engine::advance_height` clears the target, so
    /// this runs after every advance (live + replay) and at
    /// `open()`. Height 0 uses the max target and needs no
    /// setter, but setting it is harmless and keeps one code
    /// path. Without it, PoW proposals at heights above 0 are
    /// rejected (the engine never invents a target).
    fn refresh_expected_pow_target(&mut self) {
        let target = self.pow_target();
        self.engine.set_expected_pow_target(target);
    }

    /// DAA target for the block at the current height (Phase 13,
    /// contract §4): ASERT from the height-0 header's timestamp
    /// and the tip (parent) header. Height 0 always uses the max
    /// target (no parent yet; ASERT from the height-0 block
    /// would give D = 1 → max anyway, so this is consistent, no
    /// special case inside the shared helper).
    ///
    /// HOOK (contract §4): the LWMA fallback trigger is
    /// UNDECIDED — ASERT is the primary and only target rule.
    /// Do NOT implement switching here.
    fn pow_target(&self) -> [u8; 32] {
        if self.engine.height() == 0 || self.finalized.is_empty() {
            return [0xFF; 32];
        }
        let genesis_timestamp = self.finalized[0].block.header.timestamp as i64;
        let parent = &self
            .finalized
            .last()
            .expect("height > 0 implies a finalized tip")
            .block
            .header;
        pow_target_for_height(genesis_timestamp, parent)
    }

    /// Prepare a mining job for the current tip and hand it to
    /// the background miner thread, when: mining is enabled,
    /// the mode at the current height is PoW, and no job is
    /// active for the current tip — or the active job is stale:
    /// the miner solved it (or reported idle on it) and the
    /// block has not finalized within `MINER_IDLE_REJOB_DELAY`
    /// (Phase D fix; the stale job is retired and a fresh job
    /// for the same height is prepared). Returns true when a
    /// fresh job was sent. Mempool changes do NOT invalidate a
    /// job (the job's tx list is fixed; new txs wait for the next block).
    fn maybe_prepare_mining_job(&mut self, now: u64) -> bool {
        if !self.mining_enabled || self.miner_job_tx.is_none() {
            return false;
        }
        if mode_at_height(&self.state, self.engine.height()) != ChainMode::Pow {
            return false;
        }
        let height = self.engine.height();
        if let Some(job) = &self.mining_job {
            // One job per height: the proposed VALUE stays fixed
            // across rounds (ADR-014 valid-value rule). Only the
            // consensus round on the Proposal moves (see
            // `propose_round`): a fresh block every round would
            // strand any lock formed on an earlier round's block,
            // because `finalize_by_hash` only finalizes the
            // CURRENT proposal — a locked hash that is never
            // re-proposed can never finalize, and the height
            // livelocks (observed: 29 rounds, 0 finality).
            if job.height == height && job.prev_hash == self.prev_hash {
                // Phase D fix — miner-idle deadlock: the miner
                // solved this job and now holds no job (its
                // solution is pending, or it reported idle),
                // and the solved block has not finalized. The
                // block keeps being re-proposed every round
                // while the grace runs, so ADR-014 is honoured
                // while the block can still finalize; only once
                // the miner has been idle longer than
                // `MINER_IDLE_REJOB_DELAY` — many rounds with
                // no finality — is the job retired and a fresh
                // one prepared for the same height below. That
                // is exactly what a node restart does (the
                // proven live recovery for height 179), minus
                // the restart. Without this, the height never
                // advances, no new job is ever sent, and the
                // miner idles forever.
                let idle_stale = self
                    .miner_idle_since
                    .map_or(false, |t| t.elapsed() >= MINER_IDLE_REJOB_DELAY);
                if !idle_stale {
                    return false;
                }
                eprintln!(
                    "mining job: retiring stale solved job {} at height {height} (miner idle {:?}, block never finalized)",
                    job.id,
                    self.miner_idle_since.map(|t| t.elapsed())
                );
                self.mining_job = None;
                self.pending_solution = None;
            }
        }
        // Replacing a spent job also drops its pending solution:
        // it belongs to a height already past.
        if self.mining_job.is_some() {
            self.pending_solution = None;
        }
        let candidates = self
            .mempool
            .lock()
            .map(|m| m.candidates(MAX_BLOCK_TXS))
            .unwrap_or_default();
        let parts = match build_block_parts(
            &self.state,
            self.chain_id,
            height,
            self.my_address,
            &self.my_pubkey(),
            candidates,
        ) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mining job: block parts failed at height {height}: {e}");
                return false;
            }
        };
        debug_assert!(!parts.is_pos, "job prepared only in PoW mode");
        let target = self.pow_target();
        let header = BlockHeader {
            protocol_version: sicash_core::PROTOCOL_VERSION,
            chain_id: self.chain_id,
            height,
            prev_hash: self.prev_hash,
            tx_root: parts.tx_root,
            state_root: parts.state_root,
            timestamp: now,
            proposer: self.my_address,
            proposer_pubkey: self.my_pubkey(),
            // The template's nonce is filled in from the mined
            // solution when the block is proposed.
            nonce: 0,
            target,
        };
        let job = MiningJob {
            id: self.next_job_id,
            height,
            prev_hash: self.prev_hash,
            header_bytes: header.encode_without_nonce(),
            target,
            header,
            txs: parts.included,
        };
        self.next_job_id += 1;
        self.mining_job = Some(job.clone());
        match &self.miner_job_tx {
            Some(tx) if tx.send(MinerCommand::Mine(job)).is_ok() => {
                // The miner holds a job again.
                self.miner_idle_since = None;
                true
            }
            _ => false,
        }
    }

    /// Rebuild the block for a mined solution from the job's tx
    /// list (Phase 13, contract §6): deterministic — the same
    /// roots as the job, because the tx list and the pre-block
    /// state are unchanged while the job is current. The nonce
    /// comes from the solution; everything else from the job
    /// template (including its fixed timestamp). Returns `None`
    /// when the rebuild disagrees with the job (the state moved
    /// on — the job is stale, drop it).
    fn build_block_from_job(&self, job: &MiningJob, nonce: u64) -> Option<Block> {
        let parts = build_block_parts(
            &self.state,
            self.chain_id,
            job.height,
            self.my_address,
            &self.my_pubkey(),
            job.txs.clone(),
        )
        .ok()?;
        if parts.tx_root != job.header.tx_root || parts.state_root != job.header.state_root {
            return None;
        }
        let mut header = job.header.clone();
        header.nonce = nonce;
        Some(Block {
            header,
            transactions: job.txs.clone(),
        })
    }

    /// Build the next block from the local state, draining the
    /// mempool (Phase 6, ADR-032): candidates are applied in
    /// arrival order to a scratch copy of the state, and only the
    /// ones that apply are included. A candidate that fails stays
    /// in the pool — it may become valid later — and is dropped
    /// by pruning once it can never apply. The header's state
    /// root is the scratch state after the included transactions,
    /// so peers validating the block (ADR-008) compute the same
    /// root.
    ///
    /// Phase 13: this is the PoS/BFT path — nonce 0, target max,
    /// `proposer_pubkey` always set. It is only called from
    /// `act()` in PoS mode; in PoW mode mined blocks go through
    /// `build_block_from_job` with the solution's nonce/target.
    /// The roots come from `build_block_parts`, the same
    /// computation `apply_block` runs (ADR-088 lesson).
    fn build_block(&self, now: u64) -> Block {
        debug_assert_eq!(
            mode_at_height(&self.state, self.engine.height()),
            ChainMode::Pos,
            "build_block is the PoS path; PoW blocks go through build_block_from_job"
        );
        let candidates = self
            .mempool
            .lock()
            .map(|m| m.candidates(MAX_BLOCK_TXS))
            .unwrap_or_default();
        let parts = build_block_parts(
            &self.state,
            self.chain_id,
            self.engine.height(),
            self.my_address,
            &self.my_pubkey(),
            candidates,
        )
        .expect("block parts of the live state must succeed");
        Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: self.chain_id,
                height: self.engine.height(),
                prev_hash: self.prev_hash,
                tx_root: parts.tx_root,
                state_root: parts.state_root,
                timestamp: now,
                proposer: self.my_address,
                proposer_pubkey: self.my_pubkey(),
                // BFT blocks are not mined: nonce 0, target max.
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: parts.included,
        }
    }

    /// Adopt a finalized block from a peer: verify the finality
    /// proof against the current validator set, validate the
    /// block through the engine, then apply it. Mirrors the
    /// sim's `sync_finalized`.
    fn sync_finalized(&mut self, fin: &FinalizedBlock) -> Result<(), String> {
        if self.finalized_count() > fin.block.header.height as usize {
            return Err("already finalized".to_string());
        }
        if fin.block.header.height != self.engine.height() {
            return Err(format!(
                "wrong height: block {}, node at {}",
                fin.block.header.height,
                self.engine.height()
            ));
        }
        // Phase D (G2): name a wrong-chain block directly. The
        // block's chain id is checked BEFORE the finality proof:
        // without this, a wrong-genesis peer's blocks fail here
        // with "bad precommit signature" (the vote signatures
        // are chain-bound), which reads as a signature attack
        // instead of a genesis mistake — the Phase 11 symptom.
        if fin.block.header.chain_id != self.chain_id {
            return Err(format!(
                "block chain id {} does not match this node's chain id {} (wrong genesis? \
                 the block's finality proof is chain-bound and cannot verify here)",
                fin.block.header.chain_id, self.chain_id
            ));
        }
        verify_finality_proof(
            self.chain_id,
            self.engine.validators(),
            &fin.block,
            &fin.precommits,
        )
        .map_err(|e| {
            // Same hint for the residual case: a proof that fails
            // signature verification usually means the sender is
            // on another chain (its signatures are bound to that
            // chain), not that a key is compromised.
            if matches!(e, FinalityProofError::BadSignature(_)) {
                format!(
                    "finality proof: {e} (checked against chain_id {}; \
                     a peer on another chain produces chain-bound signatures that cannot verify here)",
                    self.chain_id
                )
            } else {
                format!("finality proof: {e} (checked against chain_id {})", self.chain_id)
            }
        })?;
        self.engine
            .adopt_finalized(
                &fin.block,
                &self.state,
                fin.precommits.clone(),
                &fin.evidence,
            )
            .map_err(|e| format!("finalized block rejected: {e}"))?;
        Ok(())
    }

    /// Handle one inbound message. Returns an error only for
    /// node-internal failures; bad peer input is scored and
    /// dropped, never fatal.
    fn handle_inbound(&mut self, inb: Inbound) -> Result<(), NodeError> {
        let from = inb.from;
        match inb.msg {
            WireMessage::Hello {
                peer_id,
                listen_addr,
                public_key,
                signature,
                protocol_version,
                chain_id,
            } => {
                // Audit N2: the networking layer verifies the
                // first Hello against the TLS certificate and
                // drops any second Hello mid-connection, so a
                // Hello reaching this arm should already be
                // the verified handshake Hello. Verify again
                // here (defense in depth) and bind it to the
                // connection it arrived on: the claimed
                // `peer_id` must be the connection's peer
                // (`from`), the signature must verify, and
                // the version/chain must be ours. A Hello
                // must never write another peer's peerbook
                // entry — `note_peer` below only ever records
                // the sender's own verified address.
                let verified = peer_id == from
                    && check_protocol_version(protocol_version).is_ok()
                    && check_chain_id(chain_id, self.chain_id).is_ok()
                    && verify_hello(
                        &peer_id,
                        &listen_addr,
                        &public_key,
                        &signature,
                        protocol_version,
                        chain_id,
                    )
                    .is_ok();
                if !verified {
                    eprintln!(
                        "dropping unverified Hello from peer={} claiming peer_id={}; disconnecting",
                        from.to_hex(),
                        peer_id.to_hex()
                    );
                    self.net.disconnect(&from);
                    self.strike(from);
                    return Ok(());
                }
                // Learn the peer's listen address and share ours.
                self.book.note_peer(peer_id, listen_addr);
                self.save_peers();
                let addrs: Vec<PeerAddress> = self
                    .book
                    .dial_candidates()
                    .into_iter()
                    .filter(|a| !self.is_own_addr(a))
                    .collect();
                let _ = self.net.send(&from, &WireMessage::Peers { addrs });
            }
            WireMessage::Peers { addrs } => {
                self.book.note_learned(&addrs);
                self.save_peers();
            }
            WireMessage::Proposal(prop) => {
                if prop.height > self.engine.height() {
                    // We are behind: sync from the sender instead
                    // of gossiping a block we cannot validate yet.
                    self.request_sync(&from);
                    return Ok(());
                }
                let msg = WireMessage::Proposal(prop.clone());
                if !self.gossip.mark_seen(&msg) {
                    return Ok(()); // Duplicate: drop.
                }
                // Phase D (G2): a rejected proposal is logged
                // with its reason — height, round, proposer, and
                // the engine's verdict — rate-limited per peer.
                // In Phase 11 this arm dropped silently, so the
                // majority side recorded nothing about a
                // wrong-chain peer while the joiner spammed
                // misleading signature errors.
                let height = prop.height;
                let round = prop.round;
                let proposer = prop.proposer;
                let prop_hash = prop.block.hash();
                match self.engine.on_proposal(prop, &self.state) {
                    ProposalOutcome::Accepted => {
                        // ADR-111: only a proposal the engine
                        // ACCEPTED (signature + block validated)
                        // is round knowledge. The old code bumped
                        // `highest_round_seen` before validation,
                        // so one peer (or one spoofed message)
                        // could inflate every node's proposal
                        // round at will (audit B3).
                        self.highest_round_seen =
                            self.highest_round_seen.max(round);
                        // ADR-107: an accepted peer proposal is a
                        // trusted tie-break candidate (the engine
                        // validated it before accepting).
                        self.tiebreak.note_candidate(height, round, prop_hash);
                        // Part F fix (complement): retain the
                        // frozen winner's block when it arrives, so
                        // the node can prevote it from memory in a
                        // later round its re-proposal misses.
                        if self.tiebreak.winner_for(height) == Some(prop_hash) {
                            if let WireMessage::Proposal(p) = msg.clone() {
                                self.winner_proposal = Some(p);
                            }
                        }
                        // §4 L6: an accepted peer proposal, with
                        // the round-relative receipt time and
                        // whether we had already proposed this
                        // round — the race margin on one clock, no
                        // cross-node clock sync needed.
                        eprintln!(
                            "proposal recv height={height} round={round} proposer={} outcome=accepted round_elapsed_ms={} own_proposed={}",
                            short_address(&proposer),
                            self.round_since.elapsed().as_millis(),
                            self.proposed_round == Some(round)
                        );
                        self.net.broadcast(&msg, Some(&from));
                    }
                    ProposalOutcome::Rejected(err) => {
                        // ADR-107: a competitor that lost our
                        // engine's per-round first-seen race was
                        // rejected BEFORE validation — re-validate
                        // it before recording it as a tie-break
                        // candidate, so a peer cannot freeze the
                        // tie-break on a garbage hash (see
                        // `Engine::check_proposal_valid`).
                        if matches!(
                            err,
                            sicash_consensus::ProposalError::DuplicateProposal { .. }
                        ) {
                            if let WireMessage::Proposal(p) = &msg {
                                if self.engine.check_proposal_valid(p, &self.state).is_ok() {
                                    self.tiebreak
                                        .note_candidate(height, round, prop_hash);
                                    // Part F fix (complement): a
                                    // validated competitor is a
                                    // block the engine does not
                                    // hold — remember the latest
                                    // one for freeze time, when
                                    // the winner may be this
                                    // competitor rather than the
                                    // held proposal. Retain it as
                                    // the winner's block outright
                                    // when a winner is already
                                    // frozen on its hash.
                                    self.last_valid_competitor = Some(p.clone());
                                    if self.tiebreak.winner_for(height) == Some(prop_hash)
                                    {
                                        self.winner_proposal = Some(p.clone());
                                    }
                                }
                            }
                        }
                        if self.rejection_log_due(from) {
                            eprintln!(
                                "rejected proposal from peer={} height={height} round={round} proposer={}: {err}",
                                from.to_hex(),
                                proposer.to_hex()
                            );
                        }
                    }
                }
            }
            WireMessage::HelloReject { reason } => {
                // Defense in depth (Phase D, G3): the networking
                // layer normally intercepts a HelloReject and
                // logs it there. One that reaches the node means
                // the peer rejected our Hello — record its
                // reason so the operator sees it on this side
                // too.
                eprintln!("peer {} rejected our hello: {reason}", from.to_hex());
            }
            WireMessage::Vote(sv) => {
                if sv.vote.height > self.engine.height() {
                    self.request_sync(&from);
                    return Ok(());
                }
                let vote_round = sv.vote.round;
                let msg = WireMessage::Vote(sv.clone());
                if !self.gossip.mark_seen(&msg) {
                    return Ok(()); // Duplicate: drop.
                }
                match self.engine.on_vote(sv) {
                    VoteOutcome::Accepted | VoteOutcome::Duplicate | VoteOutcome::Buffered => {
                        // ADR-111: only a vote the engine
                        // validated (accepted, duplicate, or
                        // buffered — all three passed the
                        // signature + membership checks) is round
                        // knowledge. The old code bumped
                        // `highest_round_seen` before validation
                        // (audit B3).
                        self.highest_round_seen =
                            self.highest_round_seen.max(vote_round);
                        self.net.broadcast(&msg, Some(&from));
                    }
                    VoteOutcome::DoubleSign(ev) => {
                        self.highest_round_seen =
                            self.highest_round_seen.max(vote_round);
                        // Priority lane (Q-15): the bundled
                        // evidence goes out FIRST, ahead of the
                        // bare vote, so a peer that missed the
                        // first vote can verify and act on the
                        // pair immediately instead of waiting for
                        // it. The bare vote still propagates
                        // afterwards, exactly as before.
                        self.net
                            .broadcast(&WireMessage::Evidence(ev), Some(&from));
                        self.net.broadcast(&msg, Some(&from));
                    }
                    VoteOutcome::Rejected(reason) => {
                        // ADR-111: a higher-round vote this node
                        // will not buffer (past the +64 cap) is
                        // still signed round knowledge — relay it
                        // instead of dropping it silently, so
                        // peers ahead can use it to converge. A
                        // rejected vote is either stale (wrong
                        // round/height) or malformed. Stale votes
                        // are normal during round changes; a bad
                        // signature is misbehavior. Score only the
                        // signature case.
                        if matches!(
                            reason,
                            sicash_consensus::VoteRejectReason::WrongRound { .. }
                        ) && vote_round > self.engine.round()
                        {
                            self.net.broadcast(&msg, Some(&from));
                        }
                        if matches!(reason, sicash_consensus::VoteRejectReason::BadSignature(_)) {
                            self.strike(from);
                        }
                    }
                }
            }
            WireMessage::Evidence(ev) => {
                // Priority lane (Q-15): a bundled double-sign
                // pair. It is self-verifying — both votes are
                // signed and conflict — so a node that missed the
                // first vote can still record the double-sign
                // without trusting the reporter. Verify first: a
                // pair that does not verify is misbehavior
                // (strike, like a bad-signature vote). A pair
                // that verifies but is about a future height is
                // NOT misbehavior (the sender may simply be
                // ahead); it is still forwarded — the gossip
                // identity is the violation key, so each node
                // forwards it at most once — while the engine
                // records only what is about its own height or
                // earlier (`record_evidence`).
                if verify_double_sign_evidence(self.chain_id, &ev.first, &ev.second).is_err() {
                    self.strike(from);
                    return Ok(());
                }
                let msg = WireMessage::Evidence(ev.clone());
                if !self.gossip.mark_seen(&msg) {
                    return Ok(()); // Duplicate: drop.
                }
                self.engine.record_evidence(&ev);
                self.net.broadcast(&msg, Some(&from));
            }
            WireMessage::Finalized(fin) => {
                let height = fin.block.header.height;
                if height > self.engine.height() {
                    self.request_sync(&from);
                    return Ok(());
                }
                if height < self.engine.height() {
                    return Ok(()); // Already have it.
                }
                let msg = WireMessage::Finalized(fin.clone());
                if !self.gossip.mark_seen(&msg) {
                    return Ok(()); // Duplicate: drop.
                }
                match self.sync_finalized(&fin) {
                    Ok(()) => {
                        self.net.broadcast(&msg, Some(&from));
                    }
                    Err(e) => {
                        // Phase D (G2): name the height, the peer,
                        // and this node's chain id — a wrong-chain
                        // finalized block is recognizable here
                        // instead of surfacing as a bare
                        // signature failure.
                        eprintln!(
                            "rejected finalized block height={height} from peer={}: {e} (this node chain_id={})",
                            from.to_hex(),
                            self.chain_id
                        );
                        self.strike(from);
                    }
                }
            }
            WireMessage::SyncRequest { from_height, limit } => {
                // Audit N1: cap the responder side too.
                // `SYNC_LIMIT` was only requester politeness;
                // a peer asking for `u32::MAX` blocks made
                // this loop clone (and the send path encode)
                // the whole chain on the main loop. The
                // response is also size-capped incrementally
                // so the encoded frame stays within
                // `MAX_MESSAGE_BYTES` instead of being built
                // in full and then rejected (or disconnecting
                // an honest syncing peer whose 16 blocks
                // happen to be large).
                let limit = limit.min(SYNC_LIMIT);
                let mut blocks = Vec::new();
                let mut encoded_bytes = 5usize; // tag + block count
                let mut h = from_height;
                while (blocks.len() as u32) < limit && (h as usize) < self.finalized.len() {
                    let fin = &self.finalized[h as usize];
                    let block_bytes = fin.encode().len() + 4; // length prefix
                    if !blocks.is_empty()
                        && encoded_bytes + block_bytes > MAX_MESSAGE_BYTES
                    {
                        break;
                    }
                    encoded_bytes += block_bytes;
                    blocks.push(fin.clone());
                    h += 1;
                }
                let _ = self.net.send(&from, &WireMessage::SyncResponse { blocks });
            }
            WireMessage::SyncResponse { blocks } => {
                for fin in blocks {
                    if fin.block.header.height < self.engine.height() {
                        continue; // Already have it.
                    }
                    if fin.block.header.height > self.engine.height() {
                        // Gap: stop and ask again later.
                        break;
                    }
                    if let Err(e) = self.sync_finalized(&fin) {
                        // Phase D (G2): name the peer, the height,
                        // and this node's chain id, rate-limited
                        // per peer — in Phase 11 the joiner logged
                        // this line 468–584 times in ~30 s with no
                        // chain context at all.
                        if self.rejection_log_due(from) {
                            eprintln!(
                                "sync block rejected from peer={} height={}: {e} (this node chain_id={})",
                                from.to_hex(),
                                fin.block.header.height,
                                self.chain_id
                            );
                        }
                        break;
                    }
                    // Apply immediately so the next block in the
                    // response validates against the new height.
                    self.maybe_apply_finalized()?;
                }
            }
        }
        Ok(())
    }

    /// True when `addr` is one of this node's own addresses
    /// (ADR-113): the bound listen address OR the advertised
    /// address — a node must never dial itself, and must never
    /// offer its own addresses to a peer as dial candidates.
    fn is_own_addr(&self, addr: &PeerAddress) -> bool {
        addr == self.net.listen_addr() || addr == self.net.advertise_addr()
    }

    /// The peer id known for `addr`, if any — from the Hello
    /// book (`by_id`, inbound peers) or from the dial record
    /// (`dial_addr_by_peer`, outbound peers, ADR-114).
    fn peer_for_addr(&self, addr: &PeerAddress) -> Option<PeerId> {
        self.book
            .by_id
            .iter()
            .find(|(_, a)| *a == addr)
            .map(|(id, _)| *id)
            .or_else(|| {
                self.dial_addr_by_peer
                    .iter()
                    .find(|(_, a)| *a == addr)
                    .map(|(id, _)| *id)
            })
    }

    /// Persist the known peer addresses (best effort: a failure
    /// to write peers.txt must never stop the node — the
    /// bootstrap list still works).
    fn save_peers(&self) {
        let addrs: Vec<PeerAddress> = self
            .book
            .dial_candidates()
            .into_iter()
            .filter(|a| !self.is_own_addr(a))
            .collect();
        if let Err(e) = crate::store::save_peer_addrs(&self.datadir, &addrs) {
            eprintln!("could not save peers: {e}");
        }
    }

    /// Ask one peer for finalized blocks from our height.
    fn request_sync(&mut self, peer: &PeerId) {
        if self.net.is_connected(peer) {
            let _ = self.net.send(
                peer,
                &WireMessage::SyncRequest {
                    from_height: self.engine.height(),
                    limit: SYNC_LIMIT,
                },
            );
        }
    }

    /// Rate-limit for rejection log lines (Phase D, G2):
    /// returns true when a rejection from `peer` may be logged
    /// now (no line from this peer within
    /// `REJECTION_LOG_INTERVAL`), and records the log time.
    /// A peer whose every message is rejectable — e.g. a
    /// wrong-chain joiner retrying sync forever — is logged once
    /// per interval instead of once per message.
    fn rejection_log_due(&mut self, peer: PeerId) -> bool {
        let now = Instant::now();
        match self.rejection_log_last.get(&peer) {
            Some(last) if now.duration_since(*last) < REJECTION_LOG_INTERVAL => false,
            _ => {
                self.rejection_log_last.insert(peer, now);
                true
            }
        }
    }

    /// Record a strike; disconnect and ban the peer at the limit.
    fn strike(&mut self, peer: PeerId) {
        if self.scores.strike(peer) {
            eprintln!(
                "peer {} reached {} strikes; disconnecting",
                peer.to_hex(),
                MAX_STRIKES
            );
            self.net.disconnect(&peer);
            self.scores.ban(peer);
        }
    }

    /// Periodic maintenance: dial new peers, ask for sync when
    /// stalled, decay peer scores.
    fn maintenance(&mut self) {
        self.scores.tick();
        // Dial candidates we are not connected to, are not
        // ourselves, and have no outstanding dial or recent
        // failure. One dial request per candidate per interval.
        let connected = self.net.connected_peers();
        // Keep the RPC snapshot's peer count current.
        if let Ok(mut view) = self.shared.lock() {
            view.peer_count = connected.len();
        }
        // Listen addresses of peers we are already connected to:
        // dialing them again is pointless. The address comes from
        // EITHER map (ADR-114): `by_id` holds inbound peers
        // (recorded from their Hello), `dial_addr_by_peer` holds
        // outbound peers (recorded when the dial succeeded) —
        // before this fix only `by_id` was consulted, so every
        // healthy outbound peer was re-dialled every 5 s.
        let connected_addrs: Vec<PeerAddress> = connected
            .iter()
            .filter_map(|p| {
                self.book
                    .by_id
                    .get(p)
                    .cloned()
                    .or_else(|| self.dial_addr_by_peer.get(p).cloned())
            })
            .collect();
        for addr in self.book.dial_candidates() {
            if self.is_own_addr(&addr) || connected_addrs.contains(&addr) {
                continue;
            }
            // Never redial a banned peer's listen address (the
            // peer may be known from either map, ADR-114).
            let banned = self
                .peer_for_addr(&addr)
                .map(|id| self.scores.is_banned(&id))
                .unwrap_or(false);
            if banned {
                continue;
            }
            if self.dial_outstanding.contains(&addr) {
                continue;
            }
            if let Some(last) = self.dial_last_attempt.get(&addr) {
                if last.elapsed() < Duration::from_secs(5) {
                    continue;
                }
            }
            if self.dial_tx.send(addr.clone()).is_ok() {
                self.dial_outstanding.insert(addr);
            }
        }
        // If no finality for a while, ask a connected peer for sync.
        if self.last_finalized_at.elapsed() >= Duration::from_secs(5) && !connected.is_empty() {
            let mut peers = connected;
            peers.sort_by_key(|p| p.0);
            if let Some(peer) = peers.first() {
                let peer = *peer;
                self.request_sync(&peer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{BlockContext, Genesis, DEV_CHAIN_ID};

    /// A fixed test key: deterministic node identity for the
    /// single-node tests (seed 0x77).
    fn test_key() -> SigningKey {
        SigningKey::from_bytes(&[0x77; 32])
    }

    fn test_pubkey() -> [u8; 32] {
        test_key().verifying_key().to_bytes()
    }

    fn test_address() -> Address {
        Address::from_pubkey(&test_pubkey())
    }

    /// A state whose proposer is `test_address()`, funded and
    /// (optionally) bonded — the shared setup for the
    /// build↔apply agreement tests.
    fn funded_state(bonded: u128) -> State {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        genesis
            .initial_balances
            .insert(test_address(), Amount(1_000_000));
        let mut state = genesis.into_state();
        if bonded > 0 {
            state
                .bond(&test_address(), &test_pubkey(), Amount(bonded))
                .expect("test bond must succeed");
        }
        state
    }

    /// Build a block for `height` from `state` with the parts
    /// helper (the builder side), then apply it (the validator
    /// side) and return the post-block state. The two sides
    /// must agree — that is the ADR-088 lesson, now with the
    /// Phase 13 reward + transition wired in.
    fn build_and_apply(state: &State, height: u64, prev: &BlockContext) -> State {
        let parts = build_block_parts(
            state,
            DEV_CHAIN_ID,
            height,
            test_address(),
            &test_pubkey(),
            vec![],
        )
        .expect("test block parts must succeed");
        let block = Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height,
                prev_hash: prev.prev_hash,
                tx_root: parts.tx_root,
                state_root: parts.state_root,
                timestamp: 1_800_000_000 + height,
                proposer: test_address(),
                proposer_pubkey: test_pubkey(),
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        let mut next = state.clone();
        next.apply_block(&block, prev)
            .expect("built block must apply cleanly");
        next
    }

    #[test]
    fn build_block_applies_with_reward_in_pow_mode() {
        // No bond yet: the chain is in PoW mode, the block pays
        // 5 bonded to the proposer.
        let state = funded_state(0);
        assert_eq!(mode_at_height(&state, 0), ChainMode::Pow);
        assert_eq!(block_reward_at_height(&state, 0), 5);
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };
        let next = build_and_apply(&state, 0, &ctx);
        assert_eq!(next.transition_height, None);
        let rec = next.validators.get(&test_address()).expect("reward creates the record");
        assert_eq!(rec.bonded_stake, Amount(5));
        assert_eq!(rec.pubkey, test_pubkey());
    }

    #[test]
    fn build_block_applies_without_reward_in_pos_mode() {
        // Already transitioned at height 0: the block pays 0 and
        // creates no validator record (the zero credit is a
        // no-op, and the zero pubkey path is not needed — the
        // real pubkey is set anyway).
        let mut state = funded_state(0);
        state.transition_height = Some(0);
        assert_eq!(mode_at_height(&state, 0), ChainMode::Pos);
        assert_eq!(block_reward_at_height(&state, 0), 0);
        let ctx = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };
        let next = build_and_apply(&state, 0, &ctx);
        assert_eq!(next.transition_height, Some(0));
        assert!(!next.validators.contains_key(&test_address()));
    }

    #[test]
    fn crossing_block_is_the_last_pow_block() {
        // Contract §1 consequence, pinned: a block whose own
        // reward pushes bonded over S does NOT itself trigger
        // the transition; the NEXT height does. Custom S = 10:
        // bonded 10 after block 0 (5 pre-bonded + 5 reward) is
        // already >= S, yet block 0 is still PoW and pays.
        let mut state = funded_state(5);
        state.transition_stake_threshold = 10;
        assert_eq!(mode_at_height(&state, 0), ChainMode::Pow);
        let ctx0 = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: None,
            prev_hash: Hash::zero(),
        };
        let after0 = build_and_apply(&state, 0, &ctx0);
        assert_eq!(after0.transition_height, None);
        assert_eq!(after0.total_bonded_stake(), Amount(10));
        // Height 1, evaluated from the pre-block state (bonded
        // 10 >= S): the first PoS height, reward 0.
        assert_eq!(mode_at_height(&after0, 1), ChainMode::Pos);
        assert_eq!(block_reward_at_height(&after0, 1), 0);
        // prev_hash must be the hash of block 0: rebuild it to
        // get the hash (deterministic — same parts, same header).
        let parts = build_block_parts(
            &state,
            DEV_CHAIN_ID,
            0,
            test_address(),
            &test_pubkey(),
            vec![],
        )
        .unwrap();
        let block0 = Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 0,
                prev_hash: Hash::zero(),
                tx_root: parts.tx_root,
                state_root: parts.state_root,
                timestamp: 1_800_000_000,
                proposer: test_address(),
                proposer_pubkey: test_pubkey(),
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        let ctx1 = BlockContext {
            chain_id: DEV_CHAIN_ID,
            prev_height: Some(0),
            prev_hash: block0.hash(),
        };
        let after1 = build_and_apply(&after0, 1, &ctx1);
        assert_eq!(after1.transition_height, Some(1));
        assert_eq!(after1.total_bonded_stake(), Amount(10));
    }

    #[test]
    fn solution_currency_rule() {
        let job = MiningJob {
            id: 7,
            height: 3,
            prev_hash: Hash([0xAA; 32]),
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 3,
                prev_hash: Hash([0xAA; 32]),
                tx_root: Hash::zero(),
                state_root: Hash::zero(),
                timestamp: 1_800_000_000,
                proposer: test_address(),
                proposer_pubkey: test_pubkey(),
                nonce: 0,
                target: [0xFF; 32],
            },
            header_bytes: vec![],
            target: [0xFF; 32],
            txs: vec![],
        };
        let current = MinedSolution {
            job_id: 7,
            height: 3,
            nonce: 0,
        };
        assert!(solution_is_current(&Some(job.clone()), &current, 3));
        // Wrong job id: a solution for a superseded job.
        assert!(!solution_is_current(
            &Some(job.clone()),
            &MinedSolution {
                job_id: 6,
                height: 3,
                nonce: 0
            },
            3
        ));
        // Right job, wrong height: the tip advanced.
        assert!(!solution_is_current(&Some(job.clone()), &current, 4));
        // No job at all: nothing is current.
        assert!(!solution_is_current(&None, &current, 3));
    }

    #[test]
    fn mode_and_reward_derivation() {
        let state = State::default();
        assert_eq!(mode_at_height(&state, 0), ChainMode::Pow);
        assert_eq!(mode_at_height(&state, 43_199), ChainMode::Pow);
        // Height arm: H = 43,200 fires at height 43,200.
        assert_eq!(mode_at_height(&state, 43_200), ChainMode::Pos);
        assert_eq!(block_reward_at_height(&state, 43_200), 0);
        // Latched: once set, every later height is PoS even if
        // bonded falls away (no bonded stake at all here).
        let mut latched = State::default();
        latched.transition_height = Some(5);
        assert_eq!(mode_at_height(&latched, 4), ChainMode::Pow);
        assert_eq!(mode_at_height(&latched, 5), ChainMode::Pos);
        assert_eq!(mode_at_height(&latched, 100), ChainMode::Pos);
        assert_eq!(block_reward_at_height(&latched, 100), 0);
    }

    // --- Single-node end-to-end tests (real node, temp datadir)
    //
    // One validator, mining on: the node is the designated
    // proposer every round, so blocks finalize through the
    // normal BFT path after the mined proposal is accepted.
    // RandomX cache init (~1 s, once per seed epoch) and the
    // 2 s round timeout bound the runtime; the 90 s join
    // timeout is generous.

    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// A free localhost port, found by binding `:0` and letting
    /// it go. (The node's address parser rejects port 0, so the
    /// tests cannot use it directly; a just-freed localhost port
    /// is good enough for a test that binds it immediately.)
    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind ephemeral port")
            .local_addr()
            .expect("ephemeral local addr")
            .port()
    }

    /// A fresh temp datadir with a node key, a config (ephemeral
    /// ports), and a genesis funding the test key and bonding it
    /// `stake`. Returns (datadir, config, signing key). The
    /// caller removes the directory afterwards.
    fn test_node_dir(
        tag: &str,
        stake: u128,
        params: GenesisParams,
    ) -> (PathBuf, Config, SigningKey) {
        let n = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sicash-phase13-w3-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp datadir");
        let key = test_key();
        let seed = key.to_bytes();
        crate::keys::write_secret_key(&dir.join("node_key"), &seed).expect("write node key");
        let cfg = Config {
            chain_id: 0x5349_4341_5348_0099,
            listen_addr: format!("127.0.0.1:{}", free_port()),
            key_file: "node_key".to_string(),
            bootstrap: vec![],
            rpc_addr: format!("127.0.0.1:{}", free_port()),
            rpc_socket: None,
            advertise_addr: None,
        };
        cfg.save(&dir.join("config.toml")).expect("write config");
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[(test_address(), Amount(1_000_000))],
            &[(test_pubkey(), Amount(stake))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text).expect("write genesis");
        (dir, cfg, key)
    }

    /// Open a node on a fresh test datadir. The caller owns the
    /// directory and removes it.
    ///
    /// Each open gets FRESH ephemeral ports (cloned from `cfg`
    /// with new listen/RPC ports): a dropped node's listener
    /// threads keep its ports bound until the process exits, so
    /// reopening on the same ports fails with "address already
    /// in use". The chain id and key file come from `cfg`.
    ///
    /// `run_secs` is always `Some(60)`: the node is run on the
    /// TEST thread (see `run_node_to_height`), so the deadline
    /// is the hang guard — a node that never finalizes returns
    /// `Ok` at the deadline with a low height, and the height
    /// assertion fails, instead of hanging the suite. (The node
    /// cannot move to a spawned thread: `RealNode` is not
    /// `Send` — the engine holds a raw-pointer RandomX
    /// verifier, Phase 13/W2.)
    fn open_test_node(
        dir: &PathBuf,
        cfg: &Config,
        key: SigningKey,
        until_height: Option<u64>,
        mining_enabled: bool,
    ) -> RealNode {
        let mut fresh = cfg.clone();
        fresh.listen_addr = format!("127.0.0.1:{}", free_port());
        fresh.rpc_addr = format!("127.0.0.1:{}", free_port());
        RealNode::open(
            dir.clone(),
            &fresh,
            key,
            vec![],
            until_height,
            Some(60),
            fresh.rpc_addr.clone(),
            None,
            false,
            mining_enabled,
        )
        .expect("test node opens")
    }

    /// Run a node to its `--until-height` on the TEST thread
    /// (the node is not `Send`, so it cannot move to a spawned
    /// thread). The `run_secs` deadline passed at `open()` is
    /// the hang guard: `run()` returns `Ok` at the deadline
    /// even without finality, so callers MUST assert the height
    /// afterwards.
    fn run_node_to_height(node: &mut RealNode) {
        node.run().expect("test node run must not error");
    }

    /// Three nodes on ONE shared genesis (three validators,
    /// 100 stake each) with mining disabled, for the in-process
    /// pump harness below. Each node gets its own key, datadir,
    /// and ephemeral ports; the caller removes the directories.
    /// Returns (dirs, nodes, keys). No TCP traffic flows
    /// between them — the pump delivers messages directly — so
    /// the harness is deterministic.
    fn three_test_nodes(tag: &str) -> (Vec<PathBuf>, Vec<RealNode>, Vec<SigningKey>) {
        let chain_id = 0x5349_4341_5348_0099u64;
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let seeds = [0x77u8, 0x78, 0x79];
        let keys: Vec<SigningKey> = seeds
            .iter()
            .map(|s| SigningKey::from_bytes(&[*s; 32]))
            .collect();
        let addrs: Vec<Address> = keys
            .iter()
            .map(|k| Address::from_pubkey(&k.verifying_key().to_bytes()))
            .collect();
        let genesis_text = crate::genesis::render_genesis(
            chain_id,
            &addrs
                .iter()
                .map(|a| (*a, Amount(1_000_000)))
                .collect::<Vec<_>>(),
            &keys
                .iter()
                .map(|k| (k.verifying_key().to_bytes(), Amount(100)))
                .collect::<Vec<_>>(),
            &params,
        );
        let mut dirs = Vec::new();
        let mut nodes = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            let n = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "sicash-phase13-w3-{tag}-{i}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp datadir");
            crate::keys::write_secret_key(&dir.join("node_key"), &key.to_bytes())
                .expect("write node key");
            let cfg = Config {
                chain_id,
                listen_addr: format!("127.0.0.1:{}", free_port()),
                key_file: "node_key".to_string(),
                bootstrap: vec![],
                rpc_addr: format!("127.0.0.1:{}", free_port()),
                rpc_socket: None,
                advertise_addr: None,
            };
            cfg.save(&dir.join("config.toml")).expect("write config");
            std::fs::write(dir.join("genesis.txt"), &genesis_text)
                .expect("write shared genesis");
            let mut fresh = cfg.clone();
            fresh.listen_addr = format!("127.0.0.1:{}", free_port());
            fresh.rpc_addr = format!("127.0.0.1:{}", free_port());
            let node = RealNode::open(
                dir.clone(),
                &fresh,
                key.clone(),
                vec![],
                None,
                Some(60),
                fresh.rpc_addr.clone(),
                None,
                false,
                false,
            )
            .expect("test node opens");
            dirs.push(dir);
            nodes.push(node);
        }
        (dirs, nodes, keys)
    }

    #[test]
    fn emit_vote_refuses_conflicts_with_persisted_last_vote() {
        // Audit R1: the persisted last-signed vote is the
        // node's memory across restarts. A conflicting vote
        // at the same (height, round, type) is never signed
        // (the original is re-broadcast instead), a vote
        // behind the persisted (height, round, step) order
        // is refused, and an in-order vote signs, persists,
        // and becomes the new last-signed vote.
        let (dirs, mut nodes, keys) = three_test_nodes("r1guard");
        let node = &mut nodes[0];
        let me = node.my_address;
        let height = node.engine.height();
        let sign = |round: u32, vote_type: VoteType, hash: Option<Hash>| {
            SignedVote::sign(
                node.chain_id,
                Vote {
                    voter: me,
                    height,
                    round,
                    vote_type,
                    block_hash: hash,
                },
                &keys[0],
            )
        };
        // Pretend a pre-crash process signed prevote round 5
        // for hash A at this height.
        let original = sign(5, VoteType::Prevote, Some(Hash([0xAA; 32])));
        crate::store::save_last_vote(&node.datadir, &original).unwrap();
        node.last_signed_vote = Some(original.clone());

        // Behind: round 0 is behind the persisted round 5.
        assert!(node.vote_step_blocked(VoteType::Prevote));
        let behind = Vote {
            voter: me,
            height,
            round: 0,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0xBB; 32])),
        };
        assert!(
            node.emit_vote(behind).is_none(),
            "a vote behind the persisted order must be refused"
        );
        // Conflict: same (height, round, type), different
        // hash — never signed; the original comes back.
        let conflicting = Vote {
            voter: me,
            height,
            round: 5,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0xBB; 32])),
        };
        match node.emit_vote(conflicting) {
            Some(WireMessage::Vote(sv)) => {
                assert_eq!(sv, original, "conflict must re-broadcast the original vote");
            }
            other => panic!("expected re-broadcast of original vote, got {other:?}"),
        }
        assert_eq!(node.last_signed_vote, Some(original.clone()));
        // Identical re-sign is fine (deterministic signature:
        // the same bytes, not a double-sign).
        let identical = Vote {
            voter: me,
            height,
            round: 5,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0xAA; 32])),
        };
        match node.emit_vote(identical) {
            Some(WireMessage::Vote(sv)) => assert_eq!(sv, original),
            other => panic!("expected identical vote, got {other:?}"),
        }
        // In order: round 6 signs, persists, and advances
        // the last-signed vote.
        let next = Vote {
            voter: me,
            height,
            round: 6,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0xBB; 32])),
        };
        let signed_next = match node.emit_vote(next) {
            Some(WireMessage::Vote(sv)) => sv,
            other => panic!("expected signed vote, got {other:?}"),
        };
        assert_eq!(node.last_signed_vote, Some(signed_next.clone()));
        assert_eq!(
            crate::store::load_last_vote(&node.datadir).unwrap(),
            Some(signed_next),
            "the signed vote must be persisted before broadcast"
        );
        // Precommit at round 5 is now behind (round 6
        // prevote persisted): step order refuses it.
        assert!(node.vote_step_blocked(VoteType::Precommit));
        for d in &dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn reopen_resumes_round_from_persisted_vote() {
        // ADR-124 (Part K height 531): after a restart the
        // engine must resume at the persisted vote's round.
        // A fresh engine at round 0 combined with the R1
        // behind-refusal is a vote blackout until timeouts
        // climb past the persisted round.
        let (dirs, mut nodes, keys) = three_test_nodes("adr124resume");
        let dir = dirs[0].clone();
        let me = nodes[0].my_address;
        let height = nodes[0].engine.height();
        let persisted = SignedVote::sign(
            nodes[0].chain_id,
            Vote {
                voter: me,
                height,
                round: 394,
                vote_type: VoteType::Prevote,
                block_hash: Some(Hash([0xAA; 32])),
            },
            &keys[0],
        );
        crate::store::save_last_vote(&dir, &persisted).unwrap();
        // Restart: drop the node (releases the datadir lock)
        // and reopen the same datadir.
        let _ = nodes.remove(0);
        let cfg = Config {
            chain_id: 0x5349_4341_5348_0099u64,
            listen_addr: format!("127.0.0.1:{}", free_port()),
            key_file: "node_key".to_string(),
            bootstrap: vec![],
            rpc_addr: format!("127.0.0.1:{}", free_port()),
            rpc_socket: None,
            advertise_addr: None,
        };
        let mut reopened = RealNode::open(
            dir.clone(),
            &cfg,
            keys[0].clone(),
            vec![],
            None,
            Some(60),
            cfg.rpc_addr.clone(),
            None,
            false,
            false,
        )
        .expect("node reopens");
        assert_eq!(
            reopened.engine.round(),
            394,
            "engine must resume at the persisted round"
        );
        // The next legal vote signs immediately — no blackout.
        let next = Vote {
            voter: me,
            height,
            round: 395,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0xBB; 32])),
        };
        assert!(
            matches!(reopened.emit_vote(next), Some(WireMessage::Vote(_))),
            "vote after the resumed round must sign"
        );
        // Behind-refusal is intact.
        let behind = Vote {
            voter: me,
            height,
            round: 393,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0xBB; 32])),
        };
        assert!(reopened.emit_vote(behind).is_none());
        drop(reopened);
        drop(nodes);
        for d in &dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// One pump tick over `nodes`: run every node's act(),
    /// deliver every outgoing message to the other nodes via
    /// handle_inbound, and apply finality after each step.
    /// Round timeouts are NOT applied by the pump — the test
    /// advances rounds explicitly with `force_round_end`, so a
    /// test that asserts convergence without a timeout proves
    /// the vote jump did it, not the clock.
    fn pump_tick(nodes: &mut [RealNode]) {
        let n = nodes.len();
        let mut all_out: Vec<(PeerId, Vec<WireMessage>)> = Vec::new();
        for node in nodes.iter_mut() {
            let from = node.my_peer_id;
            let out = node.act();
            node.maybe_apply_finalized()
                .expect("apply finalized after act");
            all_out.push((from, out));
        }
        for (i, (from, out)) in all_out.into_iter().enumerate() {
            for msg in out {
                for j in 0..n {
                    if j != i {
                        nodes[j]
                            .handle_inbound(Inbound {
                                from,
                                msg: msg.clone(),
                            })
                            .expect("inbound handling must not error");
                        nodes[j]
                            .maybe_apply_finalized()
                            .expect("apply finalized after inbound");
                    }
                }
            }
        }
    }

    /// Advance `nodes[i]` one round by timeout and deliver its
    /// timeout votes to the other nodes.
    fn force_round_and_deliver(nodes: &mut [RealNode], i: usize) {
        let from = nodes[i].my_peer_id;
        let out = nodes[i].force_round_end();
        for (j, node) in nodes.iter_mut().enumerate() {
            if j == i {
                continue;
            }
            for msg in &out {
                node.handle_inbound(Inbound {
                    from,
                    msg: msg.clone(),
                })
                .expect("inbound handling must not error");
                node.maybe_apply_finalized()
                    .expect("apply finalized after inbound");
            }
        }
    }

    /// Open one mesh-test node: like `open_test_node` but with an
    /// explicit listen address, bootstrap list, and optional
    /// advertise address (the caller allocates the ports, so the
    /// bootstrap lists can name each other's addresses).
    fn open_mesh_node(
        dir: &PathBuf,
        chain_id: u64,
        key: SigningKey,
        listen_addr: &str,
        advertise_addr: Option<&str>,
        bootstrap: Vec<PeerAddress>,
    ) -> RealNode {
        let mut cfg = Config {
            chain_id,
            listen_addr: listen_addr.to_string(),
            key_file: "node_key".to_string(),
            bootstrap: vec![],
            rpc_addr: format!("127.0.0.1:{}", free_port()),
            rpc_socket: None,
            advertise_addr: advertise_addr.map(|s| s.to_string()),
        };
        cfg.save(&dir.join("config.toml")).expect("write config");
        RealNode::open(
            dir.clone(),
            &cfg,
            key,
            bootstrap,
            None,
            Some(60),
            cfg.rpc_addr.clone(),
            None,
            false,
            false,
        )
        .expect("test node opens")
    }

    /// Three nodes on ONE shared genesis (three validators, 100
    /// stake each) wired as a CHAIN, not a clique, over real TCP:
    /// A bootstraps from B, B bootstraps from C, C bootstraps
    /// from nobody — so A↔C direct peering can only happen via
    /// peer exchange (the Hello → Peers reply). B binds the
    /// wildcard (`0.0.0.0`) and advertises its loopback address,
    /// the live bootstrap shape (ADR-113). Returns
    /// (dirs, nodes, keys, [A listen, B advertise, C listen]).
    fn three_mesh_nodes(tag: &str) -> (Vec<PathBuf>, Vec<RealNode>, Vec<SigningKey>, Vec<String>) {
        let chain_id = 0x5349_4341_5348_0099u64;
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let seeds = [0x77u8, 0x78, 0x79];
        let keys: Vec<SigningKey> = seeds
            .iter()
            .map(|s| SigningKey::from_bytes(&[*s; 32]))
            .collect();
        let addrs: Vec<Address> = keys
            .iter()
            .map(|k| Address::from_pubkey(&k.verifying_key().to_bytes()))
            .collect();
        let genesis_text = crate::genesis::render_genesis(
            chain_id,
            &addrs
                .iter()
                .map(|a| (*a, Amount(1_000_000)))
                .collect::<Vec<_>>(),
            &keys
                .iter()
                .map(|k| (k.verifying_key().to_bytes(), Amount(100)))
                .collect::<Vec<_>>(),
            &params,
        );
        let port_a = free_port();
        let port_b = free_port();
        let port_c = free_port();
        let listen_a = format!("127.0.0.1:{port_a}");
        let listen_b = format!("0.0.0.0:{port_b}");
        let advertise_b = format!("127.0.0.1:{port_b}");
        let listen_c = format!("127.0.0.1:{port_c}");
        let mut dirs = Vec::new();
        let mut nodes = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            let n = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "sicash-phase13-w3-{tag}-{i}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp datadir");
            crate::keys::write_secret_key(&dir.join("node_key"), &key.to_bytes())
                .expect("write node key");
            std::fs::write(dir.join("genesis.txt"), &genesis_text)
                .expect("write shared genesis");
            dirs.push(dir);
        }
        // A bootstraps from B's ADVERTISED address; B bootstraps
        // from C; C bootstraps from nobody.
        nodes.push(open_mesh_node(
            &dirs[0],
            chain_id,
            keys[0].clone(),
            &listen_a,
            None,
            vec![PeerAddress::parse(&advertise_b).expect("advertise parses")],
        ));
        nodes.push(open_mesh_node(
            &dirs[1],
            chain_id,
            keys[1].clone(),
            &listen_b,
            Some(&advertise_b),
            vec![PeerAddress::parse(&listen_c).expect("listen parses")],
        ));
        nodes.push(open_mesh_node(
            &dirs[2],
            chain_id,
            keys[2].clone(),
            &listen_c,
            None,
            vec![],
        ));
        (dirs, nodes, keys, vec![listen_a, advertise_b, listen_c])
    }

    /// One live-network pump tick over `nodes`: the run-loop body
    /// (dial drain, inbox drain, mining prep, act + broadcast,
    /// round end + broadcast, maintenance when due) without the
    /// sleep or the exit conditions. Real TCP flows between the
    /// nodes — unlike `pump_tick`, which delivers directly.
    /// Returns the number of dial results handled across all
    /// nodes this tick (ADR-114: the re-dial regression test
    /// counts them).
    fn pump_live_tick(nodes: &mut [RealNode]) -> usize {
        let mut dial_results = 0;
        for node in nodes.iter_mut() {
            node.engine.set_now(unix_now());
            while let Ok(result) = node.dial_rx.try_recv() {
                dial_results += 1;
                node.handle_dial_result(result);
            }
            node.send_catch_up_to_new_peers();
            let mut batch = Vec::new();
            while let Ok(inb) = node.inbox.try_recv() {
                batch.push(inb);
            }
            for inb in batch {
                if let Err(e) = node.handle_inbound(inb) {
                    eprintln!("inbound handling error: {e}");
                }
                node.maybe_apply_finalized()
                    .expect("apply finalized after inbound");
            }
            node.maybe_prepare_mining_job(unix_now());
            let outgoing = node.act();
            for msg in outgoing {
                node.net.broadcast(&msg, None);
            }
            node.maybe_apply_finalized()
                .expect("apply finalized after act");
            if node.round_should_end() {
                let timeouts = node.force_round_end();
                for msg in timeouts {
                    node.net.broadcast(&msg, None);
                }
            }
            if node.last_maintenance.elapsed() >= MAINTENANCE_INTERVAL {
                node.last_maintenance = Instant::now();
                node.maintenance();
            }
        }
        dial_results
    }

    #[test]
    fn no_mine_flag_disables_miner_thread() {
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("nomine", 10, params);
        let mining = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert!(mining.mining_enabled);
        assert!(mining.miner_job_tx.is_some());
        assert!(mining.miner_solution_rx.is_some());
        drop(mining);
        let stopped = open_test_node(&dir, &cfg, key, None, false);
        assert!(!stopped.mining_enabled);
        assert!(stopped.miner_job_tx.is_none());
        assert!(stopped.miner_solution_rx.is_none());
        drop(stopped);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dial_ok_clears_outstanding_so_dead_peer_is_redialed() {
        // ADR-110 regression: before the fix, `DialResult::Ok`
        // only logged, so an address dialled once successfully
        // stayed in `dial_outstanding` forever and was never
        // re-dialled after the peer died (Part H stall at
        // height 2589, P2P tunnel 19333 dead).
        let params = GenesisParams::decided();
        let (dir, cfg, key) = test_node_dir("redial", 10, params);
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, false);
        let addr = PeerAddress::parse("127.0.0.1:29999").expect("test addr parses");
        let peer = PeerId([0x42; 32]);
        node.dial_outstanding.insert(addr.clone());
        node.handle_dial_result(DialResult::Ok(peer, addr.clone()));
        assert!(
            !node.dial_outstanding.contains(&addr),
            "successful dial must clear dial_outstanding"
        );
        assert!(
            node.dial_last_attempt.contains_key(&addr),
            "successful dial must timestamp the attempt (anti-flap bound)"
        );
        // The failure path keeps its old behaviour: clear +
        // timestamp, so the 5 s re-dial throttle applies.
        node.dial_outstanding.insert(addr.clone());
        node.dial_last_attempt.remove(&addr);
        node.handle_dial_result(DialResult::Failed(addr.clone(), "boom".to_string()));
        assert!(!node.dial_outstanding.contains(&addr));
        assert!(node.dial_last_attempt.contains_key(&addr));
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn three_node_one_round_offset_heals_without_restart() {
        // ADR-111 regression (height-1234 stall): three
        // validators at 100 stake each (total 300, quorum 201 —
        // no two validators can finalize alone, so the offset
        // node MUST rejoin for the height to finalize). Node 2
        // runs ahead by timeout; nodes 0 and 1 must jump to its
        // round on its votes alone — no timeout on their side,
        // no restart — and the height must then finalize.
        let (dirs, mut nodes, keys) = three_test_nodes("offsetheal");
        assert!(nodes
            .iter()
            .all(|n| n.engine.height() == 0 && n.engine.round() == 0));

        // Offset: node 2 advances two rounds by timeout (each
        // force_round_end casts its nil votes for the round it
        // leaves and delivers them to the others). After the
        // second, node 2 sits at round 2 having voted nil at
        // round 1 — ahead of nodes 0 and 1, still at round 0.
        force_round_and_deliver(&mut nodes, 2);
        assert_eq!(nodes[2].engine.round(), 1);
        force_round_and_deliver(&mut nodes, 2);
        assert_eq!(nodes[2].engine.round(), 2);

        // The second force_round_end delivered node 2's round-1
        // nil votes to nodes 0 and 1. Node 2 holds exactly 1/3
        // of power, so ADR-111 jumps them to round 1 on the
        // first such vote — with NO timeout on their side and NO
        // restart. On the old code these votes were rejected
        // WrongRound and dropped, and both nodes stayed at
        // round 0.
        assert_eq!(
            nodes[0].engine.round(),
            1,
            "node 0 must jump to node 2's round on its vote"
        );
        assert_eq!(
            nodes[1].engine.round(),
            1,
            "node 1 must jump to node 2's round on its vote"
        );

        // Converge all three at round 2: nodes 0 and 1 time out
        // of round 1 (their round-1 nil votes go to each other
        // and to node 2, which retains the prevotes as
        // past-round evidence, ADR-127 — nil evidence changes
        // nothing — and rejects the precommits as past-round).
        force_round_and_deliver(&mut nodes, 0);
        force_round_and_deliver(&mut nodes, 1);
        assert!(nodes.iter().all(|n| n.engine.round() == 2));

        // Finalize at the converged round: a valid proposal for
        // height 0 at round 2, built from node 0's state,
        // proposed by node 0, delivered to all three.
        let proposer = nodes[0].my_address;
        let proposer_pubkey = keys[0].verifying_key().to_bytes();
        let parts = build_block_parts(
            &nodes[0].state,
            nodes[0].chain_id,
            0,
            proposer,
            &proposer_pubkey,
            vec![],
        )
        .expect("test block parts must succeed");
        let block = Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: nodes[0].chain_id,
                height: 0,
                prev_hash: Hash::zero(),
                tx_root: parts.tx_root,
                state_root: parts.state_root,
                timestamp: unix_now(),
                proposer,
                proposer_pubkey,
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        let prop = Proposal {
            height: 0,
            round: 2,
            proposer,
            block,
            evidence: vec![],
        };
        let from = nodes[0].my_peer_id;
        for node in nodes.iter_mut() {
            node.handle_inbound(Inbound {
                from,
                msg: WireMessage::Proposal(prop.clone()),
            })
            .expect("proposal handling must not error");
        }
        // Pump until all three finalize height 0 (a few ticks:
        // prevotes, then the polka, then precommits finalize).
        let mut finalized = false;
        for _ in 0..20 {
            pump_tick(&mut nodes);
            if nodes.iter().all(|n| n.engine.height() == 1) {
                finalized = true;
                break;
            }
        }
        assert!(
            finalized,
            "all three nodes must finalize height 0 after healing"
        );
        // ADR-111 (audit B3): the height advanced, so the
        // round knowledge from height 0 is reset — the next
        // height's first proposal goes out at round 0, not at
        // the stale round 2.
        assert!(
            nodes.iter().all(|n| n.highest_round_seen == 0),
            "highest_round_seen must reset on height advance"
        );
        drop(nodes);
        for dir in dirs {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// ADR-128 regression setup (live Part K height 2421):
    /// three validators, 100 stake each (quorum 201). At
    /// round 5 the proposals X (node 2's block) and Y (node
    /// 1's block, larger hash) split node 0's round with no
    /// polka, so node 0's tie-break freezes X and retains
    /// its block as the prevote fallback — the only body
    /// copy, with no re-proposal duty (the live stall: the
    /// bootstrap prevoted the retained winner for 100+
    /// rounds while no proposal existed anywhere to gossip).
    /// The nodes then drift apart under partition: node 0
    /// and node 2 to round 240, node 1 (the restarted peer)
    /// to round 98 — a 142-round gap, beyond ADR-127's
    /// window. Node 0 prevotes X from its fallback at round
    /// 240. Returns the nodes and X's hash.
    fn catchup_2421_setup(
        tag: &str,
    ) -> (Vec<PathBuf>, Vec<RealNode>, Vec<SigningKey>, Hash) {
        let (dirs, mut nodes, keys) = three_test_nodes(tag);
        let build = |node: &RealNode, proposer: Address, pk: [u8; 32], nonce: u64| {
            let parts = build_block_parts(&node.state, node.chain_id, 0, proposer, &pk, vec![])
                .expect("test block parts must succeed");
            Block {
                header: BlockHeader {
                    protocol_version: sicash_core::PROTOCOL_VERSION,
                    chain_id: node.chain_id,
                    height: 0,
                    prev_hash: Hash::zero(),
                    tx_root: parts.tx_root,
                    state_root: parts.state_root,
                    timestamp: unix_now(),
                    proposer,
                    proposer_pubkey: pk,
                    nonce,
                    target: [0xFF; 32],
                },
                transactions: vec![],
            }
        };
        let y_block = build(&nodes[0], nodes[1].my_address, keys[1].verifying_key().to_bytes(), 0);
        let y_hash = y_block.hash();
        let mut x_block = build(&nodes[0], nodes[2].my_address, keys[2].verifying_key().to_bytes(), 0);
        while x_block.hash() >= y_hash {
            x_block.header.nonce += 1;
        }
        let x_hash = x_block.hash();
        let x_prop = Proposal {
            height: 0,
            round: 5,
            proposer: nodes[2].my_address,
            block: x_block,
            evidence: vec![],
        };
        let y_prop = Proposal {
            height: 0,
            round: 5,
            proposer: nodes[1].my_address,
            block: y_block,
            evidence: vec![],
        };

        // Partition from the start: advance every node to
        // round 5 by timeout, delivering nothing.
        for node in nodes.iter_mut() {
            for _ in 0..5 {
                node.force_round_end();
            }
            assert_eq!(node.engine.round(), 5);
        }
        // Round 5 split on node 0: X accepted into the slot,
        // Y validated as a competitor. Node 2 accepts Y.
        let (peer_a, peer_b, peer_c) = (
            nodes[0].my_peer_id,
            nodes[1].my_peer_id,
            nodes[2].my_peer_id,
        );
        nodes[0]
            .handle_inbound(Inbound {
                from: peer_c,
                msg: WireMessage::Proposal(x_prop.clone()),
            })
            .expect("X delivery to node 0");
        assert!(nodes[0].engine.has_proposal());
        nodes[0]
            .handle_inbound(Inbound {
                from: peer_b,
                msg: WireMessage::Proposal(y_prop.clone()),
            })
            .expect("Y delivery to node 0");
        nodes[2]
            .handle_inbound(Inbound {
                from: peer_b,
                msg: WireMessage::Proposal(y_prop),
            })
            .expect("Y delivery to node 2");
        assert!(nodes[2].engine.has_proposal());
        // Node 0 prevotes X (slot), node 2 prevotes Y (slot);
        // outputs are dropped (partition).
        let out_a = nodes[0].act();
        assert!(
            out_a.iter().any(|m| matches!(
                m,
                WireMessage::Vote(sv)
                    if sv.vote.vote_type == VoteType::Prevote
                        && sv.vote.block_hash == Some(x_hash)
            )),
            "node 0 prevotes X at round 5"
        );
        let _ = nodes[2].act();
        // Round 5 ends on node 0 with no polka (its tally
        // holds only its own X prevote): the tie-break
        // freezes X (min hash of {X, Y}) and retains X's
        // block as the prevote fallback.
        nodes[0].force_round_end();
        assert_eq!(nodes[0].tiebreak.winner_for(0), Some(x_hash));
        assert_eq!(
            nodes[0].winner_proposal.as_ref().map(|p| p.block.hash()),
            Some(x_hash),
            "frozen winner's block retained"
        );
        // Drift apart under partition: node 0 and node 2 to
        // round 240, node 1 to round 98. Timeout outputs are
        // dropped; the freeze on node 0 persists (it never
        // stands down and the winner never arrives, so
        // neither void streak advances).
        for _ in 0..234 {
            nodes[0].force_round_end();
        }
        for _ in 0..93 {
            nodes[1].force_round_end();
        }
        for _ in 0..235 {
            nodes[2].force_round_end();
        }
        assert_eq!(nodes[0].engine.round(), 240);
        assert_eq!(nodes[1].engine.round(), 98);
        assert_eq!(nodes[2].engine.round(), 240);
        assert_eq!(nodes[0].tiebreak.winner_for(0), Some(x_hash));
        // Node 0 prevotes X from its retained fallback at
        // round 240 — exactly the live bootstrap's position.
        let out_a = nodes[0].act();
        assert!(
            out_a.iter().any(|m| matches!(
                m,
                WireMessage::Vote(sv)
                    if sv.vote.vote_type == VoteType::Prevote
                        && sv.vote.round == 240
                        && sv.vote.block_hash == Some(x_hash)
            )),
            "node 0 prevotes the retained winner at round 240"
        );
        let _ = peer_a;
        (dirs, nodes, keys, x_hash)
    }

    #[test]
    fn catch_up_bundle_realigns_restarted_peer() {
        // ADR-128 regression (height 2421): the restarted
        // peer (node 1, round 98) reconnects to node 0
        // (round 240, holding X only as its retained
        // tie-break winner). Pre-fix, the connection carried
        // no current-height traffic — gossip is
        // fire-and-forget, X was proposed at round 5, and
        // node 0 has no re-proposal duty for a fallback-held
        // block — so node 1 drifted round-by-round for
        // minutes. With catch-up, node 1 jumps on the
        // validated re-rounded proposal and the height
        // finalizes within a few ticks.
        let (dirs, mut nodes, _keys, x_hash) = catchup_2421_setup("catchup2421");
        let peer_a = nodes[0].my_peer_id;

        // Pre-connect: node 1 holds nothing and cannot see
        // X's round-5 evidence (93 rounds behind its window
        // floor is 34; the gap to node 0 is 142).
        assert_eq!(nodes[1].engine.round(), 98);
        assert!(!nodes[1].engine.has_proposal());
        assert_eq!(nodes[1].engine.valid_value(), None);
        assert!(!nodes[2].engine.has_proposal());

        // The bundle: bounded, current height only, carrying
        // X's original proposal, its re-rounded variant at
        // node 0's round, and node 0's signed round-240
        // prevote — proposals before votes.
        let bundle = nodes[0].catch_up_messages();
        assert!(bundle.len() <= 9, "bundle bound: {} messages", bundle.len());
        assert!(
            bundle.iter().any(|m| matches!(
                m,
                WireMessage::Proposal(p)
                    if p.round == 5 && p.block.hash() == x_hash && p.height == 0
            )),
            "bundle carries X's original proposal"
        );
        assert!(
            bundle.iter().any(|m| matches!(
                m,
                WireMessage::Proposal(p)
                    if p.round == 240
                        && p.block.hash() == x_hash
                        && p.proposer == nodes[0].my_address
            )),
            "bundle carries X re-rounded to node 0's round"
        );
        assert!(
            bundle.iter().any(|m| matches!(
                m,
                WireMessage::Vote(sv)
                    if sv.vote.voter == nodes[0].my_address
                        && sv.vote.round == 240
                        && sv.vote.block_hash == Some(x_hash)
            )),
            "bundle carries node 0's own current-round prevote"
        );
        let last_proposal = bundle
            .iter()
            .rposition(|m| matches!(m, WireMessage::Proposal(_)))
            .expect("bundle has proposals");
        let first_vote = bundle
            .iter()
            .position(|m| matches!(m, WireMessage::Vote(_)))
            .expect("bundle has votes");
        assert!(last_proposal < first_vote, "proposals precede votes");

        // Node 1 reconnects: the bundle realigns it in one
        // delivery — jump to round 240 on the validated
        // re-rounded proposal (the round-5 original is
        // outside its ADR-127 window and is rejected, which
        // is precisely the pre-ADR-128 dead end).
        for msg in &bundle {
            nodes[1]
                .handle_inbound(Inbound {
                    from: peer_a,
                    msg: msg.clone(),
                })
                .expect("catch-up delivery to node 1");
        }
        assert_eq!(nodes[1].engine.round(), 240, "node 1 jumps on catch-up");
        assert!(nodes[1].engine.has_proposal(), "node 1 holds X in its slot");
        // Node 2 also reconnects to node 0 (the trio all
        // redial the bootstrap): already at round 240, it
        // takes X into its slot from the re-rounded variant.
        for msg in &bundle {
            nodes[2]
                .handle_inbound(Inbound {
                    from: peer_a,
                    msg: msg.clone(),
                })
                .expect("catch-up delivery to node 2");
        }
        assert!(nodes[2].engine.has_proposal(), "node 2 holds X in its slot");

        // A few ticks of ordinary gossip now finalize the
        // height on X — no restart, no drift convergence.
        let mut finalized = false;
        for _ in 0..20 {
            pump_tick(&mut nodes);
            if nodes.iter().all(|n| n.engine.height() == 1) {
                finalized = true;
                break;
            }
        }
        assert!(finalized, "height 0 finalizes after catch-up realignment");
        assert_eq!(nodes[0].finalized[0].block.hash(), x_hash);
        drop(nodes);
        for dir in dirs {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn catch_up_tampered_bundle_never_jumps_peer() {
        // ADR-128 safety twin: catch-up messages face the
        // ordinary validation paths. A bundle whose proposal
        // bodies are tampered (state root corrupted) must
        // not jump the restarted peer, fill its slot, or
        // draw a prevote for the block.
        let (dirs, mut nodes, _keys, x_hash) = catchup_2421_setup("catchupbad");
        let peer_a = nodes[0].my_peer_id;
        let mut bundle = nodes[0].catch_up_messages();
        for msg in bundle.iter_mut() {
            if let WireMessage::Proposal(p) = msg {
                p.block.header.state_root = Hash([0xEE; 32]);
            }
        }
        for msg in &bundle {
            nodes[1]
                .handle_inbound(Inbound {
                    from: peer_a,
                    msg: msg.clone(),
                })
                .expect("tampered catch-up delivery");
        }
        assert_eq!(
            nodes[1].engine.round(),
            98,
            "tampered catch-up proposal must not jump node 1"
        );
        assert!(!nodes[1].engine.has_proposal());
        assert_eq!(nodes[1].engine.valid_value(), None);
        // Node 1's next prevote is nil (timeout), never X.
        let out = nodes[1].force_round_end();
        assert!(
            out.iter().all(|m| !matches!(
                m,
                WireMessage::Vote(sv) if sv.vote.block_hash == Some(x_hash)
            )),
            "node 1 never prevotes the tampered block"
        );
        drop(nodes);
        for dir in dirs {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn three_node_mesh_peers_directly_and_promptly() {
        // ADR-113 regression (live Part I baseline §5: the star
        // topology resolved itself to 2/2/2 only after ~40 min,
        // and only via the bootstrap's 0.0.0.0 advertisement
        // failing over to peer exchange): with a diallable
        // advertise address, direct peering must happen
        // PROMPTLY, not eventually. Chain topology over real
        // TCP — A→B→C bootstrap only — so A↔C can only connect
        // via peer exchange, and B's advertised address is what
        // A records for it (never 0.0.0.0).
        let (dirs, mut nodes, _keys, addrs) = three_mesh_nodes("mesh");
        let (peer_a, peer_b, peer_c) = (
            nodes[0].my_peer_id,
            nodes[1].my_peer_id,
            nodes[2].my_peer_id,
        );
        let advertise_b = PeerAddress::parse(&addrs[1]).expect("advertise parses");
        let started = Instant::now();
        let deadline = Duration::from_secs(60);
        let meshed = loop {
            pump_live_tick(&mut nodes);
            let counts: Vec<usize> = nodes
                .iter()
                .map(|n| n.net.connected_peers().len())
                .collect();
            if counts == vec![2, 2, 2] {
                break true;
            }
            if started.elapsed() >= deadline {
                eprintln!("peer counts at deadline: {counts:?}");
                break false;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let elapsed = started.elapsed();
        assert!(meshed, "all three nodes must reach 2 peers each");
        assert!(
            elapsed < Duration::from_secs(30),
            "direct peering must be prompt, not eventual: took {elapsed:?} (Part I took ~40 min)"
        );
        // Direct peering, not via the bootstrap: A is connected
        // to C itself.
        assert!(
            nodes[0].net.is_connected(&peer_c),
            "A must peer directly with C (peer exchange), not only via B"
        );
        assert!(
            nodes[2].net.is_connected(&peer_a),
            "C must peer directly with A"
        );
        // The advertise pin: A holds B's ADVERTISED address as
        // a dial candidate — never the wildcard B binds. (A
        // dialled B outbound, so B's Hello is consumed by A's
        // handshake and never reaches A's inbox: `by_id` is
        // only populated by inbound Hellos today. Recording the
        // dialled address per peer is Fix 4's dial_addr_by_peer
        // map; what matters here is that no 0.0.0.0 address is
        // ever a candidate.)
        assert!(
            nodes[0]
                .book
                .dial_candidates()
                .contains(&advertise_b),
            "A must hold B's advertised address as a dial candidate"
        );
        // No node's dial candidates contain an unspecified
        // address. The check is a literal string match, NOT
        // `is_unspecified()` — the fail-on-old check neuters
        // that predicate, so an assertion built on it could
        // never fail.
        for (i, node) in nodes.iter().enumerate() {
            assert!(
                node.book.dial_candidates().iter().all(|a| {
                    !a.0.starts_with("0.0.0.0:") && !a.0.starts_with("[::]:")
                }),
                "node {i} dial candidates must not contain 0.0.0.0"
            );
        }
        eprintln!("mesh formed in {elapsed:?}");
        drop(nodes);
        for dir in dirs {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Pump until every node has 2 connected peers, or the
    /// deadline passes. Returns true when meshed.
    fn wait_for_mesh(nodes: &mut [RealNode], deadline: Duration) -> bool {
        let started = Instant::now();
        loop {
            pump_live_tick(nodes);
            if nodes.iter().all(|n| n.net.connected_peers().len() == 2) {
                return true;
            }
            if started.elapsed() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn healthy_peer_is_not_redialled() {
        // ADR-114 regression (live Part I: ~600 redundant TLS
        // handshakes/hour/node — every healthy outbound peer
        // re-dialled every 5 s because `maintenance()` built its
        // "already connected" set from `by_id` alone, which
        // never holds outbound peers). After the mesh forms,
        // steady state must produce ZERO dial results: no dial
        // requests at all, over three maintenance ticks and
        // three 5 s throttle windows.
        let (dirs, mut nodes, _keys, _addrs) = three_mesh_nodes("redial");
        let (peer_b, peer_c) = (nodes[1].my_peer_id, nodes[2].my_peer_id);
        assert!(
            wait_for_mesh(&mut nodes, Duration::from_secs(60)),
            "mesh must form"
        );
        // Settle: drain in-flight duplicate dials from the
        // formation race (both sides may dial each other before
        // either connection registers).
        let settle_until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < settle_until {
            pump_live_tick(&mut nodes);
            std::thread::sleep(Duration::from_millis(50));
        }
        let window = Duration::from_secs(15);
        let started = Instant::now();
        let mut results = 0;
        while started.elapsed() < window {
            results += pump_live_tick(&mut nodes);
            std::thread::sleep(Duration::from_millis(50));
        }
        // Drain results from dials sent on the last tick.
        let drain_until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < drain_until {
            results += pump_live_tick(&mut nodes);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            results, 0,
            "healthy peers must not be re-dialled: {results} dial results in a 15 s steady window"
        );
        // The zero must come from the map, not from dials never
        // happening: A dialled B and C outbound, B dialled C.
        assert!(
            nodes[0].dial_addr_by_peer.get(&peer_b).is_some(),
            "A must have recorded B's dialled address"
        );
        assert!(
            nodes[0].dial_addr_by_peer.get(&peer_c).is_some(),
            "A must have recorded C's dialled address"
        );
        assert!(
            nodes[1].dial_addr_by_peer.get(&peer_c).is_some(),
            "B must have recorded C's dialled address"
        );
        drop(nodes);
        for dir in dirs {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn miner_chunk_nonces_is_sixteen() {
        // ADR-116 (audit B6): the miner checks job currency
        // between chunks, so the chunk size IS the worst-case
        // staleness of a grinding job — 64 nonces x ~130 ms
        // ≈ 8.3 s of hashing on a retired job. 16 nonces
        // ≈ 2 s. This pins the value: any future change must
        // be a deliberate decision, not drift.
        assert_eq!(
            MINER_CHUNK_NONCES, 16,
            "miner chunk must be 16 nonces (~2 s responsiveness, ADR-116)"
        );
    }

    #[test]
    fn dropped_peer_is_redialled() {
        // ADR-114: the skip is conditioned on `is_connected`,
        // never on the map entry alone — a dropped peer must be
        // re-dialled even though its address stays recorded.
        let (dirs, mut nodes, _keys, addrs) = three_mesh_nodes("redial-drop");
        let peer_c = nodes[2].my_peer_id;
        assert!(
            wait_for_mesh(&mut nodes, Duration::from_secs(60)),
            "mesh must form"
        );
        let addr_c = PeerAddress::parse(&addrs[2]).expect("C listen parses");
        assert_eq!(
            nodes[0].dial_addr_by_peer.get(&peer_c),
            Some(&addr_c),
            "A must have recorded C's dialled address before the drop"
        );
        nodes[0].net.disconnect(&peer_c);
        assert!(
            !nodes[0].net.is_connected(&peer_c),
            "disconnect must drop the stream"
        );
        // The 5 s dial throttle is KEPT, so the re-dial may wait
        // up to ~5 s after the last attempt plus one 2 s
        // maintenance tick; 20 s covers it with margin.
        let started = Instant::now();
        let reconnected = loop {
            pump_live_tick(&mut nodes);
            if nodes[0].net.is_connected(&peer_c) {
                break true;
            }
            if started.elapsed() >= Duration::from_secs(20) {
                break false;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(
            reconnected,
            "a dropped peer must be re-dialled within 20 s (took {started:?})"
        );
        assert_eq!(
            nodes[0].dial_addr_by_peer.get(&peer_c),
            Some(&addr_c),
            "the dial record still names C at the same address"
        );
        drop(nodes);
        for dir in dirs {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn round_should_end_fires_early_when_votes_complete() {
        // ADR-112 wiring: the run-loop round-end predicate must
        // fire on vote completion alone, with a FRESH
        // `round_since` (no timeout elapsed) — that is the
        // whole point of the vote-driven advance. Single node
        // from the three-node harness (3 validators at 100,
        // quorum 201): the two peers' nil prevotes plus the
        // node's own nil prevote form a nil polka, the node
        // precommits nil on it, and the peers' nil precommits
        // complete the round.
        let (dirs, mut nodes, keys) = three_test_nodes("earlyend");
        let peer1 = nodes[1].my_peer_id;
        let peer2 = nodes[2].my_peer_id;
        let chain_id = nodes[0].chain_id;
        let node = &mut nodes[0];
        // `open()` warms the RandomX verifier AFTER the struct
        // literal stamps `round_since`, so a freshly opened node
        // carries a stale `round_since` (seconds old) and its
        // first live tick ends the round at once — pre-existing
        // and harmless in production, but this test needs a
        // genuinely fresh round to prove the VOTE arm fires, so
        // re-stamp it here (what the run loop's round-change
        // tracker does whenever a round starts).
        node.round_since = Instant::now();
        assert!(
            !node.round_should_end(),
            "fresh round, no votes: must wait"
        );
        let nil_vote = |key: &SigningKey, vote_type: VoteType| {
            let voter = Address::from_pubkey(&key.verifying_key().to_bytes());
            let vote = Vote {
                voter,
                height: 0,
                round: 0,
                vote_type,
                block_hash: None,
            };
            SignedVote::sign(chain_id, vote, key)
        };
        // One peer nil prevote: no polka yet.
        node.handle_inbound(Inbound {
            from: peer1,
            msg: WireMessage::Vote(nil_vote(&keys[1], VoteType::Prevote)),
        })
        .expect("inbound must not error");
        assert!(!node.round_should_end());
        // Own nil prevote (timeout path, engine-level: the
        // node has not timed out, but the vote is what matters
        // for the tally) plus the second peer's: nil polka.
        assert!(node.engine.prevote_timeout().is_some());
        node.handle_inbound(Inbound {
            from: peer2,
            msg: WireMessage::Vote(nil_vote(&keys[2], VoteType::Prevote)),
        })
        .expect("inbound must not error");
        assert_eq!(node.engine.prevote_polka(0), Some(None));
        assert!(!node.round_should_end(), "nobody precommitted yet");
        // act() precommits nil on the polka.
        let out = node.act();
        assert!(
            out.iter().any(|m| matches!(
                m,
                WireMessage::Vote(sv)
                    if sv.vote.vote_type == VoteType::Precommit
                        && sv.vote.block_hash.is_none()
            )),
            "act must precommit nil on the nil polka"
        );
        assert!(!node.round_should_end(), "peers have not precommitted yet");
        // The peers' nil precommits complete the round — with
        // `round_since` still fresh, so only the vote arm can
        // be firing.
        for (peer, key) in [(peer1, &keys[1]), (peer2, &keys[2])] {
            node.handle_inbound(Inbound {
                from: peer,
                msg: WireMessage::Vote(nil_vote(key, VoteType::Precommit)),
            })
            .expect("inbound must not error");
        }
        assert!(node.engine.round_votes_complete());
        assert!(
            node.round_should_end(),
            "all votes in with a fresh round_since: the vote arm must fire"
        );
        assert!(
            node.round_since.elapsed() < ROUND_TIMEOUT,
            "test setup bug: the timeout elapsed, so this would pass without the vote arm"
        );
        drop(nodes);
        for dir in dirs {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn round_timeout_jitter_is_bounded_deterministic_and_seed_sensitive() {
        // ADR-111: the pure jitter draw — bounded, deterministic
        // for one (seed, height, round), and different across
        // seeds/rounds (two nodes must not draw the same jitter
        // every round, or the phase-lock breaks nothing).
        for seed in 0..100u64 {
            for round in 0..10u32 {
                let d = round_timeout_jitter(seed, 3, round);
                assert!(
                    d < ROUND_TIMEOUT_JITTER_MAX,
                    "jitter {d:?} exceeds the max"
                );
                assert_eq!(
                    d,
                    round_timeout_jitter(seed, 3, round),
                    "same input, same jitter"
                );
            }
        }
        let delays: Vec<u64> = (0..100u64)
            .map(|s| round_timeout_jitter(s, 0, 1).as_millis() as u64)
            .collect();
        let min = *delays.iter().min().unwrap();
        let max = *delays.iter().max().unwrap();
        assert!(min < 100, "jitters never draw small values (min {min}ms)");
        assert!(max > 400, "jitters never draw large values (max {max}ms)");
        let distinct = delays.iter().collect::<std::collections::HashSet<_>>().len();
        assert!(
            distinct > 50,
            "jitters collapse onto few values ({distinct} distinct)"
        );
    }

    #[test]
    fn evidence_message_records_double_sign_without_first_vote() {
        // Q-15 priority lane, real gossip path (no live chain):
        // a bundled Evidence pair lets a node that never saw
        // the first vote record the double-sign immediately.
        // The same pair twice is recorded once (engine dedups
        // by key, gossip dedups by violation identity), and a
        // non-conflicting pair records nothing.
        let params = GenesisParams::decided();
        let (dir, cfg, key) = test_node_dir("evidence", 10, params);
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, false);
        assert_eq!(node.engine.height(), 0);
        let peer = PeerId([0x09; 32]);
        let mk_vote = |hash: Hash| {
            let vote = Vote {
                voter: test_address(),
                height: 0,
                round: 0,
                vote_type: VoteType::Prevote,
                block_hash: Some(hash),
            };
            SignedVote::sign(cfg.chain_id, vote, &key)
        };
        let first = mk_vote(Hash([0x11; 32]));
        let second = mk_vote(Hash([0x22; 32]));

        // Non-conflicting pair (same vote twice): invalid
        // evidence — nothing recorded, sender struck, no crash.
        let bad = DoubleSignEvidence {
            first: first.clone(),
            second: first.clone(),
        };
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Evidence(bad),
        })
        .expect("invalid evidence must not error handling");
        assert!(node.engine.evidence().is_empty());

        // The real pair, with the first vote never seen as a
        // bare vote: recorded immediately.
        let ev = DoubleSignEvidence {
            first: first.clone(),
            second: second.clone(),
        };
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Evidence(ev.clone()),
        })
        .expect("evidence handling must not error");
        assert_eq!(node.engine.evidence().len(), 1);
        assert_eq!(node.engine.evidence()[0].key(), ev.key());

        // Same pair again: duplicate — still exactly one entry.
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Evidence(ev),
        })
        .expect("duplicate evidence must not error");
        assert_eq!(node.engine.evidence().len(), 1);

        // The bare votes arriving afterwards still resolve to
        // the same single evidence entry (DoubleSign path).
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(first),
        })
        .expect("first vote handling must not error");
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(second),
        })
        .expect("conflicting vote handling must not error");
        assert_eq!(node.engine.evidence().len(), 1);
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mined_blocks_finalize_and_restart_in_pow_mode() {
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("pow", 10, params);
        // Mine 3 blocks: bonded 10 -> 25, still PoW (S is the
        // decided 100,000).
        let mut node = open_test_node(&dir, &cfg, key.clone(), Some(3), true);
        run_node_to_height(&mut node);
        assert_eq!(node.engine.height(), 3, "node must reach height 3, not the deadline");
        drop(node);
        // Reopen: replay must land on the same height, still
        // PoW, same roots — and the mined blocks must carry the
        // miner's key and the max target (height-0 rule at D=1).
        let mut node = open_test_node(&dir, &cfg, key.clone(), Some(5), true);
        assert_eq!(node.engine.height(), 3);
        assert_eq!(node.state.transition_height, None);
        assert_eq!(mode_at_height(&node.state, node.engine.height()), ChainMode::Pow);
        assert_eq!(node.state.total_bonded_stake(), Amount(25));
        assert_eq!(node.finalized.len(), 3);
        for (i, fin) in node.finalized.iter().enumerate() {
            assert_eq!(fin.block.header.proposer, test_address());
            assert_eq!(fin.block.header.proposer_pubkey, test_pubkey());
            if i == 0 {
                // Height-0 rule: D = 1, max target.
                assert_eq!(fin.block.header.target, [0xFF; 32]);
            } else {
                // ADR-115: the target is the exact-division DAA
                // target for this block's parent — NOT the max
                // target. These blocks are mined far faster than
                // the 60 s target, so D > 1, and the exact
                // division tightens the target for ANY D > 1,
                // where the old power-of-two rule still gave max
                // for all D in [1, 2). (This assertion was the
                // blanket max-target check before ADR-115; the
                // full suite caught it.)
                let genesis_timestamp =
                    node.finalized[0].block.header.timestamp as i64;
                let parent = &node.finalized[i - 1].block.header;
                assert_eq!(
                    fin.block.header.target,
                    pow_target_for_height(genesis_timestamp, parent),
                    "block {i} must carry the exact-division DAA target for its parent"
                );
            }
        }
        assert_eq!(node.finalized[0].block.header.height, 0);
        // Resume mining after restart: 2 more blocks, bonded 35.
        run_node_to_height(&mut node);
        assert_eq!(node.engine.height(), 5, "restarted node must reach height 5");
        assert_eq!(node.state.transition_height, None);
        assert_eq!(node.state.total_bonded_stake(), Amount(35));
        drop(node);
        let node = open_test_node(&dir, &cfg, key, None, true);
        assert_eq!(node.engine.height(), 5);
        assert_eq!(node.state.transition_height, None);
        assert_eq!(node.state.total_bonded_stake(), Amount(35));
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_in_pos_mode_keeps_transition_height() {
        // Custom test thresholds (W4's testnet values): S = 15,
        // H = 200, epoch 20. Genesis stake 10: block 0 is PoW
        // (bonded 10 -> 15), block 1 is the first PoS height
        // (transition_height = 1), blocks 1+ are PoS (nonce 0,
        // target FF, reward 0).
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        params.transition_stake_threshold = 15;
        params.transition_height = 200;
        let (dir, cfg, key) = test_node_dir("pos", 10, params);
        let mut node = open_test_node(&dir, &cfg, key.clone(), Some(3), true);
        run_node_to_height(&mut node);
        assert_eq!(node.engine.height(), 3, "node must reach height 3, not the deadline");
        drop(node);
        // Reopen: replay must restore PoS mode with the SAME
        // transition height — no separate persistence file.
        let mut node = open_test_node(&dir, &cfg, key.clone(), Some(5), true);
        assert_eq!(node.engine.height(), 3);
        assert_eq!(node.state.transition_height, Some(1));
        assert_eq!(mode_at_height(&node.state, node.engine.height()), ChainMode::Pos);
        assert_eq!(block_reward_at_height(&node.state, node.engine.height()), 0);
        assert_eq!(node.state.total_bonded_stake(), Amount(15));
        assert_eq!(node.finalized[0].block.header.nonce, 0);
        assert_eq!(node.finalized[1].block.header.nonce, 0);
        assert_eq!(node.finalized[1].block.header.target, [0xFF; 32]);
        assert_eq!(node.finalized[2].block.header.nonce, 0);
        assert_eq!(node.finalized[2].block.header.target, [0xFF; 32]);
        // Resume after restart: PoS blocks keep finalizing, the
        // transition height does not move, no reward is paid.
        run_node_to_height(&mut node);
        assert_eq!(node.engine.height(), 5, "restarted node must reach height 5");
        assert_eq!(node.state.transition_height, Some(1));
        assert_eq!(node.state.total_bonded_stake(), Amount(15));
        drop(node);
        let node = open_test_node(&dir, &cfg, key, None, true);
        assert_eq!(node.engine.height(), 5);
        assert_eq!(node.state.transition_height, Some(1));
        assert_eq!(node.state.total_bonded_stake(), Amount(15));
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase D, miner-idle deadlock regression (live stall at
    /// height 179, 2026-12-01): the miner solves a job, the
    /// block never finalizes, the height never advances — and
    /// the miner must NOT idle forever. The chain here has two
    /// equal validators but only this node runs, so its block
    /// can never reach a prevote quorum (10 of 20 < 14): the
    /// proposal is accepted and re-proposed, but finality
    /// never comes — the live stall's shape at the scheduler
    /// layer (the two-proposer vote split that caused it live
    /// is a consensus-layer phenomenon, not this fix's scope).
    /// Drives the real scheduler (`maybe_prepare_mining_job`
    /// + `act`) on the test thread; the idle marker is aged
    /// directly to skip a real 30 s wait. (A fresh job for the
    /// same height may legitimately rebuild an identical block
    /// when the timestamp second has not changed — the point
    /// is the miner gets a fresh job and the scheduler
    /// re-proposes, so the test tells jobs apart by id and
    /// proposals apart by round, never by nonce.)
    #[test]
    fn solved_unfinalized_job_is_reprepared_after_idle_grace() {
        // Two validators, one silent: our block never
        // finalizes. Both bonded 10 — and both FUNDED, or
        // genesis rejects the bond (see
        // `into_state_rejects_unfunded_bond`).
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("mineridle", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert_eq!(node.engine.height(), 0);

        // 1. Prepare the first job. Height 0 uses the max
        // target, so the miner solves it on the first nonce.
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let job0 = node.mining_job.clone().expect("job 0 prepared");

        // 2. Poll act() until it drains the solution: the
        // block is proposed, the miner goes idle — and the
        // block NEVER finalizes (no quorum: 10 of 20).
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let _ = node.act();
            if node.pending_solution.is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "miner must solve job 0");
            std::thread::sleep(Duration::from_millis(100));
        }
        let sol0 = node.pending_solution.expect("solution 0 drained");
        assert_eq!(sol0.job_id, job0.id);
        assert!(node.miner_idle_since.is_some(), "miner is idle after solving");
        assert_eq!(node.engine.height(), 0, "block must not finalize");
        assert!(node.engine.finalized().is_none(), "no quorum, no finality");

        // 3. Before the grace expires, no fresh job: the old
        // block keeps its re-proposal window (ADR-014).
        assert!(!node.maybe_prepare_mining_job(unix_now()));
        assert_eq!(node.mining_job.as_ref().expect("job 0 kept").id, job0.id);
        assert_eq!(node.pending_solution.map(|s| s.job_id), Some(job0.id));

        // 4. The stall, aged past the grace: the height still
        // has not advanced. A fresh job for the SAME height
        // must now be prepared, and the stale job + solution
        // retired with it.
        node.miner_idle_since =
            Some(Instant::now() - MINER_IDLE_REJOB_DELAY - Duration::from_secs(1));
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let job1 = node.mining_job.clone().expect("fresh job prepared");
        assert_ne!(job1.id, job0.id);
        assert_eq!(job1.height, job0.height, "same height, fresh job");
        assert!(node.pending_solution.is_none(), "stale solution retired");
        assert!(node.miner_idle_since.is_none(), "miner holds a job again");

        // 5. The miner must grind the fresh job: poll act()
        // until its solution is drained and pending.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let _ = node.act();
            if node.pending_solution.map_or(false, |s| s.job_id == job1.id) {
                break;
            }
            assert!(Instant::now() < deadline, "miner must solve the fresh job");
            std::thread::sleep(Duration::from_millis(100));
        }
        let sol1 = node.pending_solution.expect("fresh solution drained");
        assert_eq!(sol1.job_id, job1.id);
        assert_eq!(node.engine.height(), 0, "height still stuck");

        // 6. The fresh block — not the stale one — is what
        // gets proposed next: advance the round (one proposal
        // per round, no equivocation) and propose. ADR-106:
        // the proposal jitter may hold our own block back for
        // up to 1 s into the round, so poll act() until the
        // round-1 proposal appears (deadline-guarded, same
        // pattern as steps 2/5) instead of asserting on the
        // very first tick.
        node.force_round_end();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut out = Vec::new();
        loop {
            out = node.act();
            if out.iter().any(|m| {
                matches!(m, WireMessage::Proposal(p)
                    if p.round == 1 && p.block.header.height == 0)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "fresh block was never proposed at round 1"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            out.iter().any(|m| matches!(m, WireMessage::Proposal(p)
                if p.round == 1 && p.block.header.height == 0)),
            "fresh block must be proposed at round 1, got {} messages",
            out.len()
        );
        assert!(
            !out.iter().any(|m| matches!(m, WireMessage::Proposal(p) if p.round == 0)),
            "stale round-0 block must never be proposed again"
        );
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pow_propose_delay_is_bounded_deterministic_and_seed_sensitive() {
        // ADR-106: the pure delay draw — bounded, deterministic
        // for one (seed, height, round), and different across
        // seeds/rounds (two nodes must not draw the same delay
        // every round, or the jitter breaks nothing).
        for seed in 0..100u64 {
            for round in 0..10u32 {
                let d = pow_propose_delay(seed, 3, round);
                assert!(d < POW_PROPOSE_JITTER_MAX, "delay {d:?} exceeds the max");
                assert_eq!(d, pow_propose_delay(seed, 3, round), "same input, same delay");
            }
        }
        let delays: Vec<u64> = (0..100u64)
            .map(|s| pow_propose_delay(s, 0, 1).as_millis() as u64)
            .collect();
        let min = *delays.iter().min().unwrap();
        let max = *delays.iter().max().unwrap();
        assert!(min < 200, "delays never draw small values (min {min}ms)");
        assert!(max > 800, "delays never draw large values (max {max}ms)");
        let distinct = delays.iter().collect::<std::collections::HashSet<_>>().len();
        assert!(distinct > 50, "delays collapse onto few values ({distinct} distinct)");
    }

    #[test]
    fn pow_proposal_jitter_delays_own_proposal_within_round() {
        // ADR-106: with a solved block pending, act() must NOT
        // propose our own block until this round's drawn delay
        // has elapsed since the round started — the wait is what
        // lets a peer's in-flight proposal reach us first and
        // break the phase-locked split. After the delay, the
        // same act() proposes as before. Same two-validator /
        // one-silent setup as the miner-idle test (no quorum, so
        // nothing finalizes and the height stays put).
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("powjitter", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert_eq!(node.engine.height(), 0);

        // Solve job 0 (max target at height 0: first nonce).
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let _ = node.act();
            if node.pending_solution.is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "miner must solve job 0");
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(node.engine.height(), 0, "block must not finalize");

        // Advance to round 1 with the solution still pending,
        // then pin this round's delay to 900 ms (set directly:
        // the draw itself is covered by the pure-function test
        // above; here the gate is under test, not the draw).
        node.force_round_end();
        assert_eq!(node.engine.round(), 1);
        node.propose_delay_key = (0, 1);
        node.propose_delay = Duration::from_millis(900);
        node.round_since = Instant::now();
        // Within the delay: no proposal out (prevote/precommit
        // may still run — the assertion is only that our own
        // block is held back).
        let out = node.act();
        assert!(
            !out.iter().any(|m| matches!(m, WireMessage::Proposal(_))),
            "own block proposed inside the jitter delay, got {} messages",
            out.len()
        );
        assert_ne!(
            node.proposed_round,
            Some(1),
            "round 1 must not be marked proposed while jittering"
        );
        // Past the delay: the same act() proposes the block.
        node.round_since = Instant::now() - Duration::from_secs(2);
        let out = node.act();
        assert!(
            out.iter().any(|m| matches!(m, WireMessage::Proposal(p)
                if p.round == 1 && p.block.header.height == 0)),
            "block must be proposed at round 1 after the delay, got {} messages",
            out.len()
        );
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vote_log_format_helpers_match_section4() {
        // §4 L7 example, exactly: the tally fragment and the
        // three polka spellings.
        let mut h1 = [0u8; 32];
        h1[0] = 0x9f;
        h1[1] = 0x3c;
        h1[30] = 0x77;
        h1[31] = 0xe1;
        let mut h2 = [0u8; 32];
        h2[0] = 0x1a;
        h2[1] = 0x2b;
        h2[30] = 0x90;
        h2[31] = 0xcd;
        let tally = vec![
            (Some(Hash(h1)), 1230),
            (Some(Hash(h2)), 820),
            (None, 0),
        ];
        assert_eq!(
            fmt_prevote_tally(&tally),
            "{9f3c..77e1:1230, 1a2b..90cd:820, nil:0}"
        );
        assert_eq!(fmt_polka(None), "none");
        assert_eq!(fmt_polka(Some(None)), "nil");
        assert_eq!(fmt_polka(Some(Some(Hash(h1)))), "hash:9f3c..77e1");
    }

    #[test]
    fn vote_race_logging_held_peer_proposal_rejects_own_block() {
        // §4 L5+L6, end to end on a real node: with a peer
        // proposal already held, act() attempts our own block
        // (race line: held_peer=true, outcome=rejected) and
        // drops the job; the peer proposal arrived via
        // handle_inbound (L6 line). The lines themselves go to
        // stderr, so the assertions pin the state they describe.
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("voterace", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert_eq!(node.engine.height(), 0);

        // Pin the proposal delay high so act() drains the
        // solution without proposing while we wait for it.
        node.propose_delay_key = (0, 0);
        node.propose_delay = Duration::from_secs(60);
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let _ = node.act();
            if node.pending_solution.is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "miner must solve job 0");
            std::thread::sleep(Duration::from_millis(100));
        }
        // Rebuild the solved block and deliver it as the PEER's
        // proposal (same valid PoW, different proposer — PoW
        // mode accepts any proposer with a valid solution).
        // The nonce is bumped by one so the peer's block has a
        // DIFFERENT hash from our own: at height 0 the target
        // is the max target, so any nonce is a valid solution,
        // and re-delivering our own identical block would hit
        // the engine's idempotent-accept path instead of the
        // DuplicateProposal race we want to exercise.
        let job = node.mining_job.clone().expect("job lives until proposed");
        let sol = node.pending_solution.expect("solution pending");
        let mut block = node
            .build_block_from_job(&job, sol.nonce)
            .expect("solved block rebuilds");
        block.header.nonce = sol.nonce.wrapping_add(1);
        let peer = PeerId([0x09; 32]);
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Proposal(Proposal {
                height: 0,
                round: 0,
                proposer: silent_address,
                block,
                evidence: vec![],
            }),
        })
        .expect("peer proposal handling must not error");
        assert!(
            node.engine.has_proposal(),
            "peer's block must be held (L6 accept path)"
        );
        // Lift the delay gate: act() now proposes our own block
        // into an engine that already holds the peer's.
        node.propose_delay = Duration::ZERO;
        node.round_since = Instant::now();
        let _ = node.act();
        assert!(
            node.mining_job.is_none(),
            "own proposal rejected: job dropped (L5 outcome=rejected)"
        );
        assert!(
            node.pending_solution.is_none(),
            "own proposal rejected: solution dropped"
        );
        assert!(
            node.engine.has_proposal(),
            "peer's block still held after our rejection"
        );
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tiebreak_loser_stands_down_and_adopts_winner_block() {
        // ADR-107 regression (real node, ADR-095 discipline):
        // after a split round ends with no polka, the next round
        // has exactly one proposer — the holder of the min-hash
        // block. The loser does NOT propose its own block (its
        // job and solution survive the stand-down, unlike the
        // rejection path, which drops them), and when the
        // winner's block is re-proposed it prevotes it. With the
        // stand-down neutered this test FAILS on the round-1
        // "no proposal" assertion (verified by temporarily
        // forcing `TieBreak::stands_down` false).
        //
        // Same two-validator / one-silent setup as the jitter
        // test (no quorum alone, so nothing finalizes and the
        // height stays put). The peer's block is our own solved
        // block with a bumped nonce (different hash, still a
        // valid solution at height 0's max target), delivered
        // as the silent validator's proposal — the split-round
        // shape, with the peer's hash forced below ours so the
        // peer's block is the min-hash winner and WE stand down.
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("tiebreak", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert_eq!(node.engine.height(), 0);
        // The engine clock is set by the loop in production;
        // the test drives act() directly, so set it here — or
        // every prevote would be nil under the future-drift
        // rule and the adoption assertion below could not see
        // a prevote for the winner's block.
        node.engine.set_now(unix_now());

        // 1. Solve job 0 and propose our own block at round 0
        // (poll: the ADR-106 jitter may hold it up to 1 s).
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let deadline = Instant::now() + Duration::from_secs(60);
        let own_hash = loop {
            let out = node.act();
            if let Some(p) = out.iter().find_map(|m| match m {
                WireMessage::Proposal(p) => Some(p),
                _ => None,
            }) {
                break p.block.hash();
            }
            assert!(
                Instant::now() < deadline,
                "own block must be proposed at round 0"
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(node.engine.height(), 0, "block must not finalize");

        // 2. The peer's competing block for the same round:
        // our solved block with a nonce looped until its hash
        // is BELOW ours, so it is the min-hash winner.
        let job = node.mining_job.clone().expect("job lives: proposal accepted");
        let sol = node.pending_solution.expect("solution pending: proposal accepted");
        let mut peer_block = node
            .build_block_from_job(&job, sol.nonce)
            .expect("solved block rebuilds");
        let mut nonce = sol.nonce.wrapping_add(1);
        loop {
            peer_block.header.nonce = nonce;
            if peer_block.hash() < own_hash {
                break;
            }
            nonce = nonce.wrapping_add(1);
            assert!(nonce < sol.nonce.wrapping_add(10_000), "a smaller hash must appear");
        }
        let peer_hash = peer_block.hash();
        let peer = PeerId([0x09; 32]);
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Proposal(Proposal {
                height: 0,
                round: 0,
                proposer: silent_address,
                block: peer_block.clone(),
                evidence: vec![],
            }),
        })
        .expect("peer proposal handling must not error");
        // Our engine already held our block, so the peer's was
        // rejected as DuplicateProposal — but it validated
        // (check_proposal_valid) and is recorded as a candidate.
        assert!(node.engine.has_proposal(), "our block still held");

        // 3. Round 0 ends with no polka (10 of 20 < 14): the
        // split freezes the min-hash winner — the peer's block.
        node.force_round_end();
        assert_eq!(node.engine.round(), 1);
        assert_eq!(
            node.tiebreak.winner_for(0),
            Some(peer_hash),
            "split round must freeze the min-hash winner"
        );

        // 4. Round 1: we stand down. Poll act() for 3 s (past
        // any jitter delay): our block must NEVER be proposed —
        // and the job + solution must SURVIVE (stand-down is
        // not the rejection path, which drops them).
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let out = node.act();
            assert!(
                !out.iter().any(|m| matches!(m, WireMessage::Proposal(_))),
                "loser must not propose in the tie-break round"
            );
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_ne!(
            node.proposed_round,
            Some(1),
            "round 1 must not be marked proposed while standing down"
        );
        assert!(
            node.mining_job.is_some() && node.pending_solution.is_some(),
            "stand-down keeps the job and solution (rejection drops them)"
        );

        // 5. The winner re-proposes its block at round 1: we
        // accept it, still do not propose our own, and prevote
        // the winner's block. (Part F fix: the prevote may already
        // have been cast during step 4's polling — the loser
        // prevotes the retained winner from memory as soon as the
        // round starts, not only after the re-proposal arrives —
        // so assert on the round-1 tally, not on this call's
        // output.)
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Proposal(Proposal {
                height: 0,
                round: 1,
                proposer: silent_address,
                block: peer_block,
                evidence: vec![],
            }),
        })
        .expect("winner re-proposal handling must not error");
        assert!(node.engine.has_proposal(), "winner's block held");
        let out = node.act();
        assert!(
            !out.iter().any(|m| matches!(m, WireMessage::Proposal(_))),
            "loser must not propose even after holding the winner's block"
        );
        assert_eq!(
            node.engine
                .prevote_tally(1)
                .iter()
                .find(|(h, _)| *h == Some(peer_hash))
                .map(|(_, p)| *p),
            Some(10),
            "loser must prevote the winner's block in round 1, tally={:?}",
            node.engine.prevote_tally(1)
        );
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn locked_node_reproposes_locked_block_and_finalizes() {
        // Part F wedge fix (primary), end to end on a real node:
        // the live wedge shape, deterministically. The node locks
        // on its block A (prevote polka, precommit cast) while
        // the peer's precommit is withheld (the live round-233
        // loss: the peer's precommit-nil arrived first), so the
        // height does not finalize. Next round the locked node
        // must RE-PROPOSE A itself — not a fresh mined block —
        // and when the peer then prevotes + precommits A, the
        // height finalizes on A.
        //
        // NEUTER (repo discipline, as in the tiebreak test): with
        // the locked re-proposal forced off (temporarily making
        // `locked_block()` return `None` in `act()`), this test
        // FAILS on the "round 1 must re-propose the locked block"
        // assertion — the node proposes its mined block instead
        // and the height never finalizes. Verified by hand during
        // the fix; see docs/vote-split-investigation-part-f/
        // mechanism-verification.md.
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("lockedrepropose", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert_eq!(node.engine.height(), 0);
        node.engine.set_now(unix_now());
        let peer = PeerId([0x09; 32]);
        let peer_vote = |round: u32, vote_type: VoteType, hash: Option<Hash>| {
            let vote = Vote {
                voter: silent_address,
                height: 0,
                round,
                vote_type,
                block_hash: hash,
            };
            SignedVote::sign(cfg.chain_id, vote, &silent_key)
        };

        // 1. Solve job 0 and propose our own block A at round 0.
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let deadline = Instant::now() + Duration::from_secs(60);
        let own_hash = loop {
            let out = node.act();
            if let Some(p) = out.iter().find_map(|m| match m {
                WireMessage::Proposal(p) => Some(p),
                _ => None,
            }) {
                break p.block.hash();
            }
            assert!(
                Instant::now() < deadline,
                "own block must be proposed at round 0"
            );
            std::thread::sleep(Duration::from_millis(100));
        };

        // 2. The peer prevotes A (polka: 10 + 10 >= 14). Our next
        // act() precommits A and locks — but the peer's precommit
        // is withheld, so nothing finalizes: the wedge shape.
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(peer_vote(0, VoteType::Prevote, Some(own_hash))),
        })
        .expect("peer prevote handling must not error");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let out = node.act();
            if out.iter().any(|m| matches!(m, WireMessage::Vote(sv)
                if sv.vote.vote_type == VoteType::Precommit
                    && sv.vote.block_hash == Some(own_hash)))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "node must precommit its block on the polka"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            node.engine.locked_block().is_some(),
            "node must be locked on A"
        );
        assert_eq!(
            node.engine.locked_block().map(|b| b.hash()),
            Some(own_hash),
            "lock retains block A"
        );
        assert!(
            node.engine.finalized().is_none(),
            "no finality without the peer's precommit"
        );

        // 3. Round 1: the locked node must re-propose A itself
        // (promptly — no jitter wait), not its mined block.
        node.force_round_end();
        assert_eq!(node.engine.round(), 1);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_locked_reproposal = false;
        loop {
            let out = node.act();
            if out.iter().any(|m| matches!(m, WireMessage::Proposal(p)
                if p.block.hash() == own_hash))
            {
                saw_locked_reproposal = true;
                break;
            }
            assert!(
                !out.iter().any(|m| matches!(m, WireMessage::Proposal(_))),
                "locked node must not propose a mined block while locked"
            );
            assert!(
                Instant::now() < deadline,
                "round 1 must re-propose the locked block"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(saw_locked_reproposal, "locked block re-proposed");
        assert!(
            node.mining_job.is_some() && node.pending_solution.is_some(),
            "re-proposal keeps the job and solution (mined branch skipped)"
        );

        // 4. The peer adopts A: prevote + precommit for A at
        // round 1. Our precommit (polka formed) completes the
        // quorum and the height finalizes on A.
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(peer_vote(1, VoteType::Prevote, Some(own_hash))),
        })
        .expect("peer prevote handling must not error");
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(peer_vote(1, VoteType::Precommit, Some(own_hash))),
        })
        .expect("peer precommit handling must not error");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let out = node.act();
            if out.iter().any(|m| matches!(m, WireMessage::Vote(sv)
                if sv.vote.vote_type == VoteType::Precommit
                    && sv.vote.block_hash == Some(own_hash)))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "node must precommit A once the peer prevotes it"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        let fin = node
            .engine
            .finalized()
            .expect("height must finalize on the locked block");
        assert_eq!(
            fin.block.hash(),
            own_hash,
            "finalized block is the locked block, not a fresh mined block"
        );
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unlocked_node_reproposes_valid_value_and_finalizes() {
        // ADR-125, end to end on a real node: the height-891
        // shape. The peer's block X is polka'd at round 1,
        // but this node's precommit was burned on nil before
        // the polka was visible, so it never locks. Round 1
        // ends WITH a polka, so no tie-break freeze forms
        // (exactly the live shape — the freeze requires a
        // no-polka round). At round 2 the unlocked node must
        // re-propose X from its valid value and prevote it;
        // the peer's prevote + precommit then finalize X.
        //
        // NEUTER (repo discipline): with the valid-value
        // re-proposal forced off (reverting `act()` to the
        // locked block only), this test FAILS on the "round
        // 2 must re-propose the valid value" assertion — the
        // unlocked node proposes nothing (its mined block
        // was dropped on the round-1 duplicate rejection)
        // and prevotes nil on timeout: the 891 split.
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("validvaluerepropose", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert_eq!(node.engine.height(), 0);
        node.engine.set_now(unix_now());
        let peer = PeerId([0x09; 32]);
        let peer_vote = |round: u32, vote_type: VoteType, hash: Option<Hash>| {
            let vote = Vote {
                voter: silent_address,
                height: 0,
                round,
                vote_type,
                block_hash: hash,
            };
            SignedVote::sign(cfg.chain_id, vote, &silent_key)
        };

        // 1. Solve job 0 and propose our own block A at round
        // 0 (also gives us a valid job to build the peer's
        // competing block X from, as in the standdown test).
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let deadline = Instant::now() + Duration::from_secs(60);
        let own_hash = loop {
            let out = node.act();
            if let Some(p) = out.iter().find_map(|m| match m {
                WireMessage::Proposal(p) => Some(p),
                _ => None,
            }) {
                break p.block.hash();
            }
            assert!(
                Instant::now() < deadline,
                "own block must be proposed at round 0"
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        let job = node.mining_job.clone().expect("job lives: proposal accepted");
        let sol = node.pending_solution.expect("solution pending: proposal accepted");
        let mut peer_block = node
            .build_block_from_job(&job, sol.nonce)
            .expect("solved block rebuilds");
        peer_block.header.nonce = sol.nonce.wrapping_add(1);
        let peer_hash = peer_block.hash();
        assert_ne!(peer_hash, own_hash);

        // Round 0 ends: only our candidate was in play, so
        // no freeze forms.
        node.force_round_end();
        assert_eq!(node.engine.round(), 1);
        assert_eq!(node.tiebreak.winner_for(0), None);

        // 2. Round 1: the peer's block X wins the slot; we
        // prevote it. Then the precommit timeout burns our
        // round-1 precommit on nil BEFORE the peer's prevote
        // makes the polka visible (the live race). The
        // engine-level timeout stands in for the node's
        // round timer firing in that window; the fake peer
        // never reads our votes, so nothing is broadcast.
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Proposal(Proposal {
                height: 0,
                round: 1,
                proposer: silent_address,
                block: peer_block,
                evidence: vec![],
            }),
        })
        .expect("peer proposal handling must not error");
        let out = node.act();
        assert!(
            out.iter().any(|m| matches!(m, WireMessage::Vote(sv)
                if sv.vote.vote_type == VoteType::Prevote
                    && sv.vote.block_hash == Some(peer_hash))),
            "node prevotes the peer's block at round 1"
        );
        let burned = node
            .engine
            .precommit_timeout()
            .expect("timeout burns the precommit");
        assert_eq!(burned.block_hash, None);
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(peer_vote(1, VoteType::Prevote, Some(peer_hash))),
        })
        .expect("peer prevote handling must not error");
        assert_eq!(
            node.engine.prevote_polka(1),
            Some(Some(peer_hash)),
            "polka for X formed at round 1"
        );
        assert!(
            node.engine.locked_block().is_none(),
            "burned precommit means no lock"
        );
        assert_eq!(
            node.engine.valid_value(),
            Some((peer_hash, 1)),
            "the polka is recorded as the valid value"
        );
        // Round 1 ends WITH a polka: still no freeze.
        node.force_round_end();
        assert_eq!(node.engine.round(), 2);
        assert_eq!(node.tiebreak.winner_for(0), None);

        // 3. Round 2: the unlocked node re-proposes X from
        // its valid value (promptly, like a locked
        // re-proposal) and prevotes it.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_reproposal = false;
        let mut saw_prevote = false;
        loop {
            let out = node.act();
            if out.iter().any(|m| matches!(m, WireMessage::Proposal(p)
                if p.block.hash() == peer_hash))
            {
                saw_reproposal = true;
            }
            if out.iter().any(|m| matches!(m, WireMessage::Vote(sv)
                if sv.vote.vote_type == VoteType::Prevote
                    && sv.vote.block_hash == Some(peer_hash)))
            {
                saw_prevote = true;
            }
            if saw_reproposal && saw_prevote {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "round 2 must re-propose and prevote the valid value"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(saw_reproposal && saw_prevote);

        // 4. The peer prevotes + precommits X at round 2;
        // our precommit completes the quorum and X
        // finalizes.
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(peer_vote(2, VoteType::Prevote, Some(peer_hash))),
        })
        .expect("peer prevote handling must not error");
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(peer_vote(2, VoteType::Precommit, Some(peer_hash))),
        })
        .expect("peer precommit handling must not error");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let out = node.act();
            if out.iter().any(|m| matches!(m, WireMessage::Vote(sv)
                if sv.vote.vote_type == VoteType::Precommit
                    && sv.vote.block_hash == Some(peer_hash)))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "node must precommit X once the peer prevotes it"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        let fin = node
            .engine
            .finalized()
            .expect("height must finalize on the valid value");
        assert_eq!(
            fin.block.hash(),
            peer_hash,
            "finalized block is the polka'd valid value"
        );
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standdown_loser_prevotes_frozen_winner_from_memory() {
        // Part F wedge fix (complements), end to end on a real
        // node: after a split round freezes the peer's block as
        // the min-hash winner, the loser stands down for three
        // rounds in which the winner's block NEVER arrives — and
        // still prevotes the winner from memory each round (the
        // live round-1227 hole: no proposal in-round used to mean
        // a nil prevote). The freeze survives the first two empty
        // stand-down rounds (K=3 void threshold) and voids on the
        // third; the next round the loser proposes its own block
        // again.
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("standdownmemory", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, true);
        assert_eq!(node.engine.height(), 0);
        node.engine.set_now(unix_now());

        // 1. Solve job 0 and propose our own block at round 0.
        assert!(node.maybe_prepare_mining_job(unix_now()));
        let deadline = Instant::now() + Duration::from_secs(60);
        let own_hash = loop {
            let out = node.act();
            if let Some(p) = out.iter().find_map(|m| match m {
                WireMessage::Proposal(p) => Some(p),
                _ => None,
            }) {
                break p.block.hash();
            }
            assert!(
                Instant::now() < deadline,
                "own block must be proposed at round 0"
            );
            std::thread::sleep(Duration::from_millis(100));
        };

        // 2. The peer's competing block, hash forced below ours.
        let job = node.mining_job.clone().expect("job lives: proposal accepted");
        let sol = node.pending_solution.expect("solution pending: proposal accepted");
        let mut peer_block = node
            .build_block_from_job(&job, sol.nonce)
            .expect("solved block rebuilds");
        let mut nonce = sol.nonce.wrapping_add(1);
        loop {
            peer_block.header.nonce = nonce;
            if peer_block.hash() < own_hash {
                break;
            }
            nonce = nonce.wrapping_add(1);
            assert!(nonce < sol.nonce.wrapping_add(10_000), "a smaller hash must appear");
        }
        let peer_hash = peer_block.hash();
        let peer = PeerId([0x09; 32]);
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Proposal(Proposal {
                height: 0,
                round: 0,
                proposer: silent_address,
                block: peer_block,
                evidence: vec![],
            }),
        })
        .expect("peer proposal handling must not error");

        // 3. Round 0 ends with no polka: freeze on the peer's
        // block (the min-hash winner).
        node.force_round_end();
        assert_eq!(node.engine.round(), 1);
        assert_eq!(
            node.tiebreak.winner_for(0),
            Some(peer_hash),
            "split round must freeze the min-hash winner"
        );

        // 4. Rounds 1-3: the winner's block never arrives. Each
        // round the loser must NOT propose, must prevote the
        // winner from memory, and the freeze must survive rounds
        // 1-2 and void at the end of round 3.
        for round in 1..=3u32 {
            let round_start = Instant::now();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut saw_winner_prevote = false;
            loop {
                let out = node.act();
                assert!(
                    !out.iter().any(|m| matches!(m, WireMessage::Proposal(_))),
                    "round {round}: loser must not propose while standing down"
                );
                if out.iter().any(|m| matches!(m, WireMessage::Vote(sv)
                    if sv.vote.vote_type == VoteType::Prevote
                        && sv.vote.block_hash == Some(peer_hash)))
                {
                    saw_winner_prevote = true;
                }
                // Keep polling past the jitter delay (max 1 s):
                // the stand-down is only recorded once the delay
                // elapses, and the void counts stand-down rounds
                // — breaking out on the first tick (which already
                // prevotes from memory) would end the round before
                // any stand-down was recorded.
                if saw_winner_prevote && round_start.elapsed() >= Duration::from_millis(1500) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "round {round}: loser must prevote the frozen winner from memory"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            assert!(saw_winner_prevote, "round {round}: winner prevoted");
            node.force_round_end();
            assert_eq!(node.engine.round(), round + 1);
            if round < 3 {
                assert_eq!(
                    node.tiebreak.winner_for(0),
                    Some(peer_hash),
                    "freeze must survive empty stand-down round {round} (K=3)"
                );
            }
        }
        assert_eq!(
            node.tiebreak.winner_for(0),
            None,
            "third consecutive empty stand-down round voids the freeze"
        );

        // 5. Round 4: racing resumes — our own block is proposed
        // again (poll past the jitter delay).
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let out = node.act();
            if out.iter().any(|m| matches!(m, WireMessage::Proposal(p)
                if p.block.hash() == own_hash))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "round 4 must propose our own block again after the void"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vote_round_end_logs_the_round_just_ended() {
        // §4 L7, end to end: a peer prevote arrives via
        // handle_inbound (L4 line on the engine side), then
        // force_round_end snapshots the round before advancing
        // (L7 line). Assertions pin the tally the line reports.
        let silent_key = SigningKey::from_bytes(&[0x78; 32]);
        let silent_pubkey = silent_key.verifying_key().to_bytes();
        let silent_address = Address::from_pubkey(&silent_pubkey);
        let mut params = GenesisParams::decided();
        params.epoch_length_blocks = 20;
        let (dir, cfg, key) = test_node_dir("voteroundend", 10, params);
        let genesis_text = crate::genesis::render_genesis(
            cfg.chain_id,
            &[
                (test_address(), Amount(1_000_000)),
                (silent_address, Amount(1_000_000)),
            ],
            &[(test_pubkey(), Amount(10)), (silent_pubkey, Amount(10))],
            &params,
        );
        std::fs::write(dir.join("genesis.txt"), genesis_text)
            .expect("write two-validator genesis");
        let mut node = open_test_node(&dir, &cfg, key.clone(), None, false);
        assert_eq!(node.engine.height(), 0);
        // The silent validator prevotes a block hash at round 0.
        let hash = Hash([0xAB; 32]);
        let vote = Vote {
            voter: silent_address,
            height: 0,
            round: 0,
            vote_type: VoteType::Prevote,
            block_hash: Some(hash),
        };
        let signed = SignedVote::sign(cfg.chain_id, vote, &silent_key);
        let peer = PeerId([0x09; 32]);
        node.handle_inbound(Inbound {
            from: peer,
            msg: WireMessage::Vote(signed),
        })
        .expect("peer vote handling must not error");
        assert_eq!(
            node.engine.prevote_tally(0),
            vec![(Some(hash), 10), (None, 0)],
            "round-0 tally is the peer's 10 for the hash, nil 0"
        );
        assert_eq!(node.engine.prevote_polka(0), None);
        // Round end: the timeout path snapshots, then advances.
        let _ = node.force_round_end();
        assert_eq!(node.engine.round(), 1);
        drop(node);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
