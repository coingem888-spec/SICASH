//! Gossip policy and peer scoring (ADR-018).
//!
//! Gossip is flood with a seen-set: a node forwards each new
//! gossip message (proposal, vote, finalized block) to all
//! connected peers except the one it came from, and never
//! forwards the same message twice. Point-to-point messages
//! (Hello, peer exchange, sync request/response) are never
//! gossiped.
//!
//! The seen-set key is the message identity
//! (`WireMessage::gossip_id`). Two *conflicting* votes from the
//! same voter have different identities (the block hash is part
//! of the key), so a double-sign's second vote is always
//! forwarded — the engine must see it to build the evidence.
//! The seen-set is bounded: identities older than the current
//! height window are pruned when the node advances (a message
//! for a finalized height can never be new again).
//!
//! Priority lane (Q-15, ADR-053, Phase D W5): double-sign
//! evidence travels first and exactly once. The gossip layer
//! remembers the first-seen vote per (voter, height, round,
//! vote type), so it can classify an incoming vote as evidence
//! the moment it conflicts with one already seen
//! (`classify`); and a bundled `WireMessage::Evidence` pair is
//! itself evidence. The node forwards evidence before ordinary
//! traffic in the same tick (inbox drain order) and broadcasts
//! the bundled pair the moment its engine reports a
//! double-sign, so a peer that missed the first vote can still
//! verify and act on the pair immediately. The bundled pair's
//! gossip identity is the violation key, so it is forwarded at
//! most once per node — the lane never duplicates evidence.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use sicash_core::{Address, Hash};
use sicash_consensus::VoteType;
use sicash_networking::{GossipId, PeerId, WireMessage};

/// Strikes before a peer is disconnected.
pub const MAX_STRIKES: u32 = 3;
/// How long a disconnected peer stays banned from redial.
pub const BAN_DURATION: Duration = Duration::from_secs(60);

/// Gossip priority class (Q-15): evidence is forwarded before
/// ordinary traffic and never duplicated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GossipClass {
    /// Ordinary gossip (proposal, vote, finalized block).
    Ordinary,
    /// Double-sign evidence: a vote conflicting with one
    /// already seen, or a bundled `Evidence` message.
    Evidence,
}

/// Gossip state: what this node has already seen and forwarded.
#[derive(Default)]
pub struct Gossip {
    /// Identities already seen (and forwarded, if gossipable).
    seen: HashSet<GossipId>,
    /// First-seen block hash per (voter, height, round, vote
    /// type) — the table that lets `classify` recognize a
    /// conflicting vote as evidence. Mirrors the sim's
    /// `seen_votes` harness table (ADR-053), as node state.
    /// Pruned by height with `prune_below`, like the seen-set.
    seen_votes: HashMap<(Address, u64, u32, VoteType), Option<Hash>>,
}

impl Gossip {
    pub fn new() -> Self {
        Self::default()
    }

    /// Classify a message before it is marked seen: a vote that
    /// conflicts with a vote from the same voter already seen
    /// is evidence, as is any bundled `Evidence` message.
    /// Everything else is ordinary. Call this *before*
    /// `mark_seen`, which records the vote this message carries.
    pub fn classify(&self, msg: &WireMessage) -> GossipClass {
        match msg {
            WireMessage::Vote(sv) => {
                let v = &sv.vote;
                let key = (v.voter, v.height, v.round, v.vote_type);
                match self.seen_votes.get(&key) {
                    Some(first_hash) if *first_hash != v.block_hash => GossipClass::Evidence,
                    _ => GossipClass::Ordinary,
                }
            }
            WireMessage::Evidence(_) => GossipClass::Evidence,
            _ => GossipClass::Ordinary,
        }
    }

    /// Record a message as seen. Returns `true` when the message
    /// is new (the caller should process and forward it) and
    /// `false` when it was already seen (drop it).
    pub fn mark_seen(&mut self, msg: &WireMessage) -> bool {
        // Remember the first-seen vote per (voter, height,
        // round, type) before the seen-set check: even a vote
        // the engine later rejects still counts as "seen" for
        // conflict classification — a second, conflicting vote
        // from the same voter is evidence regardless.
        if let WireMessage::Vote(sv) = msg {
            let v = &sv.vote;
            self.seen_votes
                .entry((v.voter, v.height, v.round, v.vote_type))
                .or_insert(v.block_hash);
        }
        match msg.gossip_id() {
            Some(id) => {
                // Bounded-memory guard: proposals and finalized
                // blocks carry no height in their gossip identity,
                // so they cannot be pruned by height (see
                // `prune_below`). If the set ever grows past the
                // cap, clear it: re-gossiping an old message is
                // harmless (the engine dedups it), while an
                // unbounded set is a memory leak. At testnet scale
                // (tens of heights) the cap is never approached.
                if self.seen.len() >= 50_000 {
                    self.seen.clear();
                    self.seen_votes.clear();
                }
                self.seen.insert(id)
            }
            // Point-to-point messages have no gossip identity:
            // they are always "new" to this layer.
            None => true,
        }
    }

    /// Prune identities for heights strictly below `height`: a
    /// finalized height's messages can never arrive as new again
    /// (any node that far behind syncs instead of gossiping).
    pub fn prune_below(&mut self, height: u64) {
        self.seen.retain(|id| match id {
            GossipId::Proposal(..) | GossipId::Finalized(_) => true, // height unknown; keep
            GossipId::Vote { height: h, .. } => *h >= height,
            GossipId::Evidence { height: h, .. } => *h >= height,
        });
        self.seen_votes.retain(|(_, h, _, _), _| *h >= height);
    }
}

/// Per-peer misbehavior accounting.
#[derive(Default)]
pub struct PeerScores {
    strikes: HashMap<PeerId, (u32, Instant)>,
    banned_until: HashMap<PeerId, Instant>,
}

impl PeerScores {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one strike against a peer. Returns `true` when the
    /// peer has reached `MAX_STRIKES` and should be disconnected.
    pub fn strike(&mut self, peer: PeerId) -> bool {
        let now = Instant::now();
        let entry = self.strikes.entry(peer).or_insert((0, now));
        entry.0 += 1;
        entry.1 = now;
        entry.0 >= MAX_STRIKES
    }

    /// Ban a peer until `BAN_DURATION` from now (called when it
    /// is disconnected for misbehavior).
    pub fn ban(&mut self, peer: PeerId) {
        self.banned_until
            .insert(peer, Instant::now() + BAN_DURATION);
        self.strikes.remove(&peer);
    }

    /// True when the peer is currently banned from redial.
    pub fn is_banned(&self, peer: &PeerId) -> bool {
        match self.banned_until.get(peer) {
            Some(until) => *until > Instant::now(),
            None => false,
        }
    }

    /// Decay: forget strikes older than a minute, and drop
    /// expired bans. Called on the node's tick.
    pub fn tick(&mut self) {
        let now = Instant::now();
        self.strikes
            .retain(|_, (_, at)| now.duration_since(*at) < Duration::from_secs(60));
        self.banned_until.retain(|_, until| *until > now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_consensus::vote::SignedVote;
    use sicash_consensus::{Proposal, Vote, VoteType};
    use sicash_core::{Address, Amount, Block, BlockHeader, Genesis, Hash, DEV_CHAIN_ID};

    fn vote_msg(seed: u8, height: u64, hash: Hash) -> WireMessage {
        let k = SigningKey::from_bytes(&[seed; 32]);
        let vote = Vote {
            voter: Address::from_pubkey(&k.verifying_key().to_bytes()),
            height,
            round: 0,
            vote_type: VoteType::Prevote,
            block_hash: Some(hash),
        };
        WireMessage::Vote(SignedVote::sign(DEV_CHAIN_ID, vote, &k))
    }

    fn proposal_msg(round: u32) -> WireMessage {
        // One fixed block (same hash) re-proposed at `round`:
        // exactly what a node does every round while its solved
        // block has not finalized (node.rs act()).
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let pk = k.verifying_key().to_bytes();
        let addr = Address::from_pubkey(&pk);
        genesis.initial_balances.insert(addr, Amount(10_000));
        let state = genesis.into_state();
        let block = Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height: 7,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[]),
                state_root: state.state_root(),
                timestamp: 1_800_000_000,
                proposer: addr,
                proposer_pubkey: [0u8; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        };
        WireMessage::Proposal(Proposal {
            height: 7,
            round,
            proposer: addr,
            block,
            evidence: vec![],
        })
    }

    #[test]
    fn same_block_reproposed_at_new_round_is_new() {
        // ADR-106 regression test (live Part D stall, height 732):
        // a node re-proposes the SAME solved block every round
        // until the height finalizes. The first sight must dedup
        // within its round, but the re-proposal at the NEXT round
        // must reach the engine again — otherwise the peer's
        // round-jump escape is sealed after first sight and the
        // two nodes livelock, each prevoting its own block.
        let mut g = Gossip::new();
        let r1 = proposal_msg(1);
        let r2 = proposal_msg(2);
        assert!(g.mark_seen(&r1), "first sight of the block is new");
        assert!(!g.mark_seen(&r1), "same block, same round: duplicate");
        assert!(
            g.mark_seen(&r2),
            "same block, new round: new — must reach the engine again"
        );
        assert!(!g.mark_seen(&r2), "same block, same new round: duplicate");
    }

    #[test]
    fn seen_set_deduplicates_but_not_conflicts() {
        let mut g = Gossip::new();
        let a = vote_msg(0x11, 3, Hash([0x11; 32]));
        let b = vote_msg(0x11, 3, Hash([0x22; 32])); // conflicting vote
        assert!(g.mark_seen(&a));
        assert!(!g.mark_seen(&a)); // duplicate: drop
        assert!(g.mark_seen(&b)); // conflicting vote: new, forward
    }

    #[test]
    fn prune_drops_old_votes() {
        let mut g = Gossip::new();
        let old = vote_msg(0x11, 1, Hash([0x11; 32]));
        let recent = vote_msg(0x11, 5, Hash([0x11; 32]));
        assert!(g.mark_seen(&old));
        assert!(g.mark_seen(&recent));
        g.prune_below(5);
        // The height-1 vote was pruned: it looks new again.
        assert!(g.mark_seen(&old));
        // The height-5 vote survived pruning: still seen.
        assert!(!g.mark_seen(&recent));
    }

    #[test]
    fn classify_conflicting_vote_is_evidence() {
        // Q-15: a vote conflicting with one already seen is
        // evidence; the first vote and a re-send of it are not.
        let mut g = Gossip::new();
        let a = vote_msg(0x11, 3, Hash([0x11; 32]));
        let b = vote_msg(0x11, 3, Hash([0x22; 32])); // conflicting vote
        assert_eq!(g.classify(&a), GossipClass::Ordinary);
        assert!(g.mark_seen(&a));
        assert_eq!(g.classify(&a), GossipClass::Ordinary); // same vote again
        assert_eq!(g.classify(&b), GossipClass::Evidence);
        assert!(g.mark_seen(&b));
        // After both are seen, the conflicting vote stays
        // evidence (the pair is still a violation), and a third
        // vote for a different hash is evidence too.
        assert_eq!(g.classify(&b), GossipClass::Evidence);
        let c = vote_msg(0x11, 3, Hash([0x33; 32]));
        assert_eq!(g.classify(&c), GossipClass::Evidence);
        // A vote from another voter at the same height is not.
        let d = vote_msg(0x22, 3, Hash([0x22; 32]));
        assert_eq!(g.classify(&d), GossipClass::Ordinary);
    }

    #[test]
    fn bundled_evidence_is_evidence_and_deduped_by_violation() {
        // Q-15: a bundled Evidence message classifies as
        // evidence, and its gossip identity is the violation
        // key — the same pair forwarded twice is a duplicate,
        // never re-gossiped.
        use sicash_consensus::DoubleSignEvidence;
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let mk = |hash: Hash| {
            let vote = Vote {
                voter: Address::from_pubkey(&k.verifying_key().to_bytes()),
                height: 3,
                round: 0,
                vote_type: VoteType::Prevote,
                block_hash: Some(hash),
            };
            SignedVote::sign(DEV_CHAIN_ID, vote, &k)
        };
        let ev = DoubleSignEvidence {
            first: mk(Hash([0x11; 32])),
            second: mk(Hash([0x22; 32])),
        };
        let msg = WireMessage::Evidence(ev.clone());
        let mut g = Gossip::new();
        assert_eq!(g.classify(&msg), GossipClass::Evidence);
        assert!(g.mark_seen(&msg));
        // Same pair again: duplicate.
        assert!(!g.mark_seen(&msg));
        // Same violation bundled in the other order has the
        // same key (voter, height, round, type), so the gossip
        // identity is the same: still a duplicate, never
        // re-gossiped.
        let swapped = WireMessage::Evidence(DoubleSignEvidence {
            first: ev.second.clone(),
            second: ev.first.clone(),
        });
        assert!(!g.mark_seen(&swapped));
    }

    #[test]
    fn prune_drops_old_vote_records() {
        // Q-15: pruning below a height forgets the first-seen
        // vote records, so a conflicting vote for a pruned
        // height no longer classifies as evidence (it is too
        // old to matter — the height is finalized).
        let mut g = Gossip::new();
        let a = vote_msg(0x11, 1, Hash([0x11; 32]));
        let b = vote_msg(0x11, 1, Hash([0x22; 32]));
        assert!(g.mark_seen(&a));
        assert_eq!(g.classify(&b), GossipClass::Evidence);
        g.prune_below(5);
        assert_eq!(g.classify(&b), GossipClass::Ordinary);
    }

    #[test]
    fn three_strikes_bans() {
        let mut s = PeerScores::new();
        let peer = PeerId([0x01; 32]);
        assert!(!s.strike(peer));
        assert!(!s.strike(peer));
        assert!(s.strike(peer)); // third strike: disconnect
        s.ban(peer);
        assert!(s.is_banned(&peer));
    }
}
