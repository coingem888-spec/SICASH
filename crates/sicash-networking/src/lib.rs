//! SICASH P2P networking: wire protocol, TLS transport, discovery.
//!
//! Phase 3. Design decisions: ADR-016 (Q-14: peer identity and
//! addressing), ADR-017 (transport: std TCP, threads, no async
//! runtime), ADR-018 (gossip/sync/persistence rules live in the
//! node crate; this crate is the pipes). Phase 10 (ADR-049):
//! the TCP sockets now carry mutual TLS (see `tls`), with the
//! certificate bound to the signed Hello; there is no plaintext
//! fallback and old plain-TCP peers cannot connect.
//!
//! Rules recorded here (see PROTOCOL_SPEC.md §8):
//! - Bootstrap must not depend on one permanent server: the
//!   bootstrap list is a list of peer addresses, never an
//!   authority, and peers learned by exchange keep the network
//!   alive after the bootstrap sources disappear.
//! - All inbound messages are untrusted until validated: frames
//!   are length-checked before allocation, payloads are decoded
//!   with the canonical decoders (which reject trailing bytes and
//!   over-long lengths), and anything malformed is dropped — the
//!   node never crashes on peer input.
//! - Messages are authenticated at the message layer (signed
//!   votes/proposals, finality proofs), not at the transport
//!   layer. A network attacker can drop or delay traffic but
//!   cannot forge a consensus message. Since Phase 9 the Hello
//!   is also signed (ADR-043): a peer that claims a PeerId must
//!   hold the key for it. Since Phase 10 the transport is
//!   encrypted (ADR-049): every byte travels inside mutual TLS,
//!   and the TLS certificate key must match the Hello key.
//!
//! The wire protocol carries a version (`PROTOCOL_VERSION`, B3):
//! a Hello with any other version is rejected at the handshake,
//! and the version is covered by the Hello signature, so it
//! cannot be downgraded in transit. Since Phase D (G1) the Hello
//! also carries the chain id, covered by the same signature, so
//! a wrong-chain peer is rejected at the handshake; a rejected
//! Hello is answered with a `HelloReject` naming the reason (G3)
//! instead of a silent close.

mod tls;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, ServerConnection};
use sicash_consensus::vote::SignedVote;
use sicash_consensus::{DoubleSignEvidence, FinalizedBlock, Proposal};
use sicash_core::encoding::{put_bytes, put_u32, put_u64, put_u8, DecodeError, Reader};
use sicash_core::to_hex;

/// A peer's identity: 32 bytes, SHA-256 of the peer's Ed25519
/// public key (ADR-016). Deliberately the *node id*, not the
/// wallet address (ADR-006): one byte string can never be
/// mistaken for the other kind of identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PeerId(pub [u8; 32]);

impl PeerId {
    /// Derive a peer id from a public key: SHA-256 of the key.
    pub fn from_pubkey(public_key: &[u8; 32]) -> Self {
        Self(sicash_core::Hash::of(public_key).0)
    }

    /// Lowercase hex, no `0x` prefix.
    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }
}

/// A peer's network address.
///
/// Phase 3 keeps the Phase 0 format: `host:port` strings
/// (ADR-016). A multiaddr scheme was considered and rejected for
/// Phase 3: it would pull in libp2p's dependency tree for a
/// localhost testnet, and the peer id is stable, so a multiaddr
/// migration later does not change identity. NAT traversal is out
/// of scope for Phase 3 (localhost testnet; a Phase 9 concern).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PeerAddress(pub String);

/// Address parsing failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressError {
    /// No `host:port` separator found.
    MissingPort,
    /// Host or port is empty.
    EmptyPart,
    /// Port is not a number in range 1..=65535.
    InvalidPort,
}

impl std::fmt::Display for AddressError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AddressError::MissingPort => write!(f, "address must be host:port"),
            AddressError::EmptyPart => write!(f, "host or port is empty"),
            AddressError::InvalidPort => write!(f, "port is not in range 1..=65535"),
        }
    }
}

impl std::fmt::Display for PeerAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AddressError {}

impl PeerAddress {
    /// Parse and validate a `host:port` address.
    pub fn parse(s: &str) -> Result<Self, AddressError> {
        let (host, port) = s.rsplit_once(':').ok_or(AddressError::MissingPort)?;
        if host.is_empty() || port.is_empty() {
            return Err(AddressError::EmptyPart);
        }
        let n: u32 = port.parse().map_err(|_| AddressError::InvalidPort)?;
        if n == 0 || n > 65535 {
            return Err(AddressError::InvalidPort);
        }
        Ok(Self(s.to_string()))
    }

    /// True when the host part is the unspecified address
    /// (`0.0.0.0` / `::`): a wildcard listen address, not a
    /// diallable peer address (ADR-113). A node that binds the
    /// wildcard reports this as its bound address; advertising
    /// it tells peers to dial "themselves", which fails (or,
    /// on the same host, dials the wrong local listener). Such
    /// addresses must never enter the dial candidates.
    pub fn is_unspecified(&self) -> bool {
        let host = self.0.rsplit_once(':').map(|(h, _)| h).unwrap_or("");
        host == "0.0.0.0" || host == "::" || host == "[::]"
    }

    /// Resolve to socket addresses (DNS lookup for hostnames;
    /// literal IPs resolve directly).
    fn resolve(&self) -> Result<Vec<SocketAddr>, NetworkError> {
        self.0
            .to_socket_addrs()
            .map(|it| it.collect())
            .map_err(|e| NetworkError::DialFailed(format!("{}: {e}", self.0)))
    }
}

/// Domain separator for Hello signatures (ADR-043).
pub const HELLO_SIGN_DOMAIN: &[u8] = b"sicash-hello-v1";

/// The wire-protocol version spoken by this build (B3 handshake
/// half, ADR-049; Phase D, G1/G3: version 2). No protocol-version
/// constant exists in `sicash-core` (only `MODULE_INTERFACE_VERSION`,
/// which is the module framework's interface version, not the wire
/// protocol), so the networking crate owns it. A Hello with any other
/// version is rejected at the handshake, and the version is part of
/// the signed payload, so a peer cannot have its version
/// downgraded in transit. Bumping this is a deliberate wire
/// break, like the Phase 9 signed-Hello break and the Phase 10
/// TLS break.
///
/// Version 2 (Phase D) changes the Hello itself: it now carries
/// the sender's `chain_id`, covered by the Hello signature, and a
/// rejected Hello is answered with a `HelloReject` frame naming
/// the reason instead of a silent close (see
/// `docs/phase-d/w2-diagnosability/adr-g1-g3.md`). A version-1
/// node cannot decode a version-2 Hello (trailing bytes) and a
/// version-2 node rejects a version-1 Hello (no chain id, and
/// the version check) — the two builds cannot peer at all, so a
/// network upgrades in lockstep.
///
/// Version 3 (Phase D, W5) adds the `Evidence` gossip message
/// (tag 0x09): a bundled double-sign pair, the Q-15 gossip
/// priority lane (see
/// `docs/phase-d/w5-gossip-pruning/adr-gossip-priority-lane.md`).
/// A version-2 node rejects tag 0x09 as an unknown tag, so
/// version 2 and version 3 cannot peer — same lockstep rule.
pub const PROTOCOL_VERSION: u32 = 3;

/// The bytes a Hello signature covers: domain || peer id ||
/// listen address || protocol version (u32 big-endian) ||
/// chain id (u64 big-endian). The signature binds the claimed
/// PeerId to the claimed listen address, so a peer cannot present
/// another peer's id with its own address, nor its own id with a
/// spoofed address — and the version binding means a signed Hello
/// for one protocol version cannot be replayed as another. The
/// chain-id binding (Phase D, G1) means a signed Hello for one
/// chain cannot be replayed as another: a wrong-chain peer is
/// rejected at the handshake instead of peering and failing
/// later at consensus with a misleading signature error.
pub fn hello_sign_payload(
    peer_id: &PeerId,
    listen_addr: &PeerAddress,
    protocol_version: u32,
    chain_id: u64,
) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(HELLO_SIGN_DOMAIN.len() + 32 + listen_addr.0.len() + 4 + 8);
    out.extend_from_slice(HELLO_SIGN_DOMAIN);
    out.extend_from_slice(&peer_id.0);
    out.extend_from_slice(listen_addr.0.as_bytes());
    out.extend_from_slice(&protocol_version.to_be_bytes());
    out.extend_from_slice(&chain_id.to_be_bytes());
    out
}

/// Sign a Hello for this node. Returns (public key, signature).
pub fn sign_hello(
    signing_key: &SigningKey,
    peer_id: &PeerId,
    listen_addr: &PeerAddress,
    protocol_version: u32,
    chain_id: u64,
) -> ([u8; 32], [u8; 64]) {
    let payload = hello_sign_payload(peer_id, listen_addr, protocol_version, chain_id);
    let sig = signing_key.sign(&payload);
    (signing_key.verifying_key().to_bytes(), sig.to_bytes())
}

/// Verify a received Hello: the public key must derive to the
/// claimed PeerId, and the signature must verify for the
/// (peer id, listen address, protocol version, chain id) payload
/// under that key. A peer that fails either check is claiming an
/// identity it does not hold; the connection is dropped, never
/// scored as a consensus fault (the peer may simply run old code).
/// The caller checks `protocol_version == PROTOCOL_VERSION` and
/// the chain id separately (a version/chain mismatch is a
/// handshake rejection, not a signature failure — the signature
/// is valid *for the version and chain claimed*).
pub fn verify_hello(
    peer_id: &PeerId,
    listen_addr: &PeerAddress,
    public_key: &[u8; 32],
    signature: &[u8; 64],
    protocol_version: u32,
    chain_id: u64,
) -> Result<(), String> {
    if PeerId::from_pubkey(public_key) != *peer_id {
        return Err("hello public key does not derive to the claimed peer id".to_string());
    }
    let key = VerifyingKey::from_bytes(public_key)
        .map_err(|e| format!("hello public key is not a valid Ed25519 point: {e}"))?;
    let sig = Signature::from_bytes(signature);
    key.verify(
        &hello_sign_payload(peer_id, listen_addr, protocol_version, chain_id),
        &sig,
    )
    .map_err(|_| "hello signature does not verify".to_string())
}

/// Check the Hello's protocol version (B3). A peer speaking any
/// other version is rejected at the handshake — its messages may
/// decode today, but its consensus rules are not this node's.
pub fn check_protocol_version(protocol_version: u32) -> Result<(), String> {
    if protocol_version != PROTOCOL_VERSION {
        return Err(format!(
            "unsupported protocol version {protocol_version} (this node speaks {PROTOCOL_VERSION})"
        ));
    }
    Ok(())
}

/// Check the Hello's chain id (Phase D, G1). A peer on another
/// chain is rejected at the handshake — before it can peer, send
/// proposals the majority silently drops, or spam sync requests
/// that fail with a misleading "bad precommit signature" (the
/// vote signatures are chain-bound). A chain id of 0 means the
/// Hello carries no chain id at all: a version-1 build, whose
/// Hello encoding ends at the signature.
pub fn check_chain_id(chain_id: u64, expected_chain_id: u64) -> Result<(), String> {
    if chain_id == 0 {
        return Err(
            "hello carries no chain id (peer runs a pre-G1 build whose Hello has no chain id)"
                .to_string(),
        );
    }
    if chain_id != expected_chain_id {
        return Err(format!(
            "unsupported chain id {chain_id} (this node is on chain {expected_chain_id})"
        ));
    }
    Ok(())
}

/// Maximum inbound gossip message size (ADR-017: the Phase 0
/// placeholder, 4 MiB, confirmed as the Phase 3 limit). Frames
/// larger than this are rejected before allocation.
pub const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// Time allowed for the Hello exchange when a connection is
/// established. A peer that does not identify itself promptly is
/// dropped, not waited on forever.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// Time allowed to establish a TCP connection.
pub const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum time one socket write may block before the peer is
/// treated as dead (audit N4). Every peer socket carries this
/// as its write timeout: a peer that completes the handshake
/// and then stops reading fills its socket buffer, and without
/// a write timeout the node's main loop — the only writer —
/// would block inside `write_tls` forever, freezing consensus.
/// On a write timeout the send fails and the peer is
/// disconnected. 10 s is far above any healthy loopback/LAN
/// write and far below the node's watchdog horizon.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum simultaneous peer connections (audit N3). Each
/// connection costs a reader thread, TLS state, and a share of
/// every broadcast; identities are free keypairs, so without a
/// cap a sybil flood grows threads and memory without bound.
/// New connections beyond the cap are refused (inbound: with a
/// `HelloReject` naming the limit; outbound: the dial fails).
pub const MAX_PEERS: usize = 128;

/// Maximum inbound connections in the TLS/Hello handshake at
/// once (audit N3). The handshake runs on a spawned thread per
/// accepted socket; without a bound, a connection flood spawns
/// threads faster than handshakes time out. Accepted sockets
/// beyond this bound are closed immediately, before any thread
/// is spawned.
pub const MAX_PENDING_INBOUND: usize = 32;

/// Capacity of the inbound message channel to the node's main
/// loop (audit N3). Bounded so a flooding peer applies
/// backpressure through its reader thread (which blocks on a
/// full channel, closing the TCP window) instead of growing
/// an unbounded queue in memory. The node drains the channel
/// every 100 ms tick, so 4096 messages is several ticks of
/// headroom for honest bursts.
pub const INBOUND_CHANNEL_CAPACITY: usize = 4096;

/// A message that may travel between peers.
///
/// Wire encoding (PROTOCOL_SPEC.md §8): one tag byte, then the
/// payload. Nested values are u32-length-prefixed canonical
/// encodings, so every message is self-delimiting inside its
/// frame.
#[derive(Clone, Debug)]
pub enum WireMessage {
    /// First message on every connection, both directions:
    /// "I am this peer, listening here." A connection that does
    /// not start with a Hello is closed. Since Phase 9 the Hello
    /// carries the sender's public key and a signature over
    /// (peer id, listen address, protocol version) (ADR-043,
    /// ADR-049): the receiver verifies the key derives to the
    /// claimed PeerId and the signature verifies, so a peer cannot
    /// claim another peer's identity — and the version in the
    /// signature means the version cannot be downgraded in
    /// transit. The TLS certificate key must also equal the
    /// Hello's public key (ADR-049). The `protocol_version` is
    /// the B3 wire-protocol version: any other value is rejected.
    /// Since Phase D (G1) the Hello also carries the sender's
    /// `chain_id`, covered by the same signature: a peer on
    /// another chain is rejected at the handshake, and a Hello
    /// with no chain id (a version-1 build) decodes with
    /// `chain_id == 0` and is rejected with that reason named.
    Hello {
        peer_id: PeerId,
        listen_addr: PeerAddress,
        public_key: [u8; 32],
        signature: [u8; 64],
        protocol_version: u32,
        chain_id: u64,
    },
    /// Handshake rejection (Phase D, G3): "your Hello was
    /// rejected, and this is why." Sent inside the TLS session
    /// just before the rejecting side closes, so the dialer
    /// reports the reason (`unsupported protocol version …`,
    /// `unsupported chain id …`) instead of a bare TLS EOF.
    /// Never gossiped; a peer that sends one mid-connection has
    /// its connection dropped.
    HelloReject { reason: String },
    /// Peer exchange: addresses this node knows about. The
    /// receiver may dial them; none of them is an authority.
    Peers { addrs: Vec<PeerAddress> },
    /// A consensus proposal (block + evidence, ADR-015).
    Proposal(Proposal),
    /// A signed consensus vote.
    Vote(SignedVote),
    /// A finalized block with its finality proof and evidence.
    /// Gossiped so a lagging node can adopt it without a sync
    /// round-trip; also the unit of sync responses.
    Finalized(FinalizedBlock),
    /// A bundled double-sign evidence pair (both signed votes),
    /// gossiped on the Q-15 priority lane (ADR-053, Phase D W5):
    /// a node that missed the first vote can still verify the
    /// pair and record the double-sign immediately, without
    /// waiting for the first vote to arrive. Self-verifying, so
    /// no trust in the reporter. Gossiped exactly once per
    /// violation (see `gossip_id`).
    Evidence(DoubleSignEvidence),
    /// "Send me finalized blocks from this height, at most this
    /// many." Heights are requested in order; the responder sends
    /// only what it has finalized.
    SyncRequest { from_height: u64, limit: u32 },
    /// Finalized blocks in height order (possibly fewer than
    /// requested — the responder may not have them yet).
    SyncResponse { blocks: Vec<FinalizedBlock> },
}

impl WireMessage {
    /// Tag bytes. Stable on the wire: never reuse a tag.
    const TAG_HELLO: u8 = 0x01;
    const TAG_PEERS: u8 = 0x02;
    const TAG_PROPOSAL: u8 = 0x03;
    const TAG_VOTE: u8 = 0x04;
    const TAG_FINALIZED: u8 = 0x05;
    const TAG_SYNC_REQUEST: u8 = 0x06;
    const TAG_SYNC_RESPONSE: u8 = 0x07;
    const TAG_HELLO_REJECT: u8 = 0x08;
    const TAG_EVIDENCE: u8 = 0x09;

    /// Canonical encoding (without the frame length prefix).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            WireMessage::Hello {
                peer_id,
                listen_addr,
                public_key,
                signature,
                protocol_version,
                chain_id,
            } => {
                put_u8(&mut out, Self::TAG_HELLO);
                put_u32(&mut out, *protocol_version);
                out.extend_from_slice(&peer_id.0);
                put_bytes(&mut out, listen_addr.0.as_bytes());
                out.extend_from_slice(public_key);
                out.extend_from_slice(signature);
                put_u64(&mut out, *chain_id);
            }
            WireMessage::HelloReject { reason } => {
                put_u8(&mut out, Self::TAG_HELLO_REJECT);
                put_bytes(&mut out, reason.as_bytes());
            }
            WireMessage::Peers { addrs } => {
                put_u8(&mut out, Self::TAG_PEERS);
                put_u32(&mut out, addrs.len() as u32);
                for a in addrs {
                    put_bytes(&mut out, a.0.as_bytes());
                }
            }
            WireMessage::Proposal(p) => {
                put_u8(&mut out, Self::TAG_PROPOSAL);
                put_bytes(&mut out, &p.encode());
            }
            WireMessage::Vote(sv) => {
                put_u8(&mut out, Self::TAG_VOTE);
                put_bytes(&mut out, &sv.encode());
            }
            WireMessage::Finalized(fin) => {
                put_u8(&mut out, Self::TAG_FINALIZED);
                put_bytes(&mut out, &fin.encode());
            }
            WireMessage::Evidence(ev) => {
                put_u8(&mut out, Self::TAG_EVIDENCE);
                put_bytes(&mut out, &ev.encode());
            }
            WireMessage::SyncRequest { from_height, limit } => {
                put_u8(&mut out, Self::TAG_SYNC_REQUEST);
                put_u64(&mut out, *from_height);
                put_u32(&mut out, *limit);
            }
            WireMessage::SyncResponse { blocks } => {
                put_u8(&mut out, Self::TAG_SYNC_RESPONSE);
                put_u32(&mut out, blocks.len() as u32);
                for b in blocks {
                    put_bytes(&mut out, &b.encode());
                }
            }
        }
        out
    }

    /// Decode a canonical encoding. Rejects trailing bytes and
    /// unknown tags.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let tag = r.u8()?;
        let msg = match tag {
            Self::TAG_HELLO => {
                let protocol_version = r.u32()?;
                let peer_id = PeerId(r.fixed()?);
                let addr = String::from_utf8(r.bytes(1024)?)
                    .map_err(|_| DecodeError::InvalidValue("listen_addr is not UTF-8"))?;
                let listen_addr = PeerAddress::parse(&addr)
                    .map_err(|_| DecodeError::InvalidValue("bad listen_addr in Hello"))?;
                let public_key: [u8; 32] = r.fixed()?;
                let signature: [u8; 64] = r.fixed()?;
                // Phase D (G1): the chain id follows the
                // signature. A version-1 Hello ends here — it
                // decodes with chain_id 0, which
                // `check_chain_id` rejects by name instead of
                // failing the decode (a decode failure would
                // hide the reason). A truncated chain id (1–7
                // trailing bytes) or extra trailing bytes is
                // still a decode error.
                let chain_id = if r.remaining() == 0 {
                    0
                } else {
                    r.u64()?
                };
                WireMessage::Hello {
                    peer_id,
                    listen_addr,
                    public_key,
                    signature,
                    protocol_version,
                    chain_id,
                }
            }
            Self::TAG_HELLO_REJECT => {
                let reason = String::from_utf8(r.bytes(4096)?).map_err(|_| {
                    DecodeError::InvalidValue("HelloReject reason is not UTF-8")
                })?;
                WireMessage::HelloReject { reason }
            }
            Self::TAG_PEERS => {
                let count = r.u32()? as usize;
                if count > 10_000 {
                    return Err(DecodeError::InvalidValue("Peers count exceeds limit"));
                }
                let mut addrs = Vec::with_capacity(count);
                for _ in 0..count {
                    let s = String::from_utf8(r.bytes(1024)?)
                        .map_err(|_| DecodeError::InvalidValue("peer address is not UTF-8"))?;
                    addrs.push(
                        PeerAddress::parse(&s)
                            .map_err(|_| DecodeError::InvalidValue("bad peer address"))?,
                    );
                }
                WireMessage::Peers { addrs }
            }
            Self::TAG_PROPOSAL => WireMessage::Proposal(Proposal::decode(&r.bytes(usize::MAX)?)?),
            Self::TAG_VOTE => WireMessage::Vote(SignedVote::decode(&r.bytes(usize::MAX)?)?),
            Self::TAG_FINALIZED => {
                WireMessage::Finalized(FinalizedBlock::decode(&r.bytes(usize::MAX)?)?)
            }
            Self::TAG_EVIDENCE => {
                WireMessage::Evidence(DoubleSignEvidence::decode(&r.bytes(usize::MAX)?)?)
            }
            Self::TAG_SYNC_REQUEST => {
                let from_height = r.u64()?;
                let limit = r.u32()?;
                WireMessage::SyncRequest { from_height, limit }
            }
            Self::TAG_SYNC_RESPONSE => {
                let count = r.u32()? as usize;
                if count > 10_000 {
                    return Err(DecodeError::InvalidValue(
                        "SyncResponse count exceeds limit",
                    ));
                }
                let mut blocks = Vec::with_capacity(count);
                for _ in 0..count {
                    blocks.push(FinalizedBlock::decode(&r.bytes(usize::MAX)?)?);
                }
                WireMessage::SyncResponse { blocks }
            }
            _ => return Err(DecodeError::InvalidValue("unknown WireMessage tag")),
        };
        r.finish()?;
        Ok(msg)
    }

    /// Identity used for gossip deduplication (ADR-018). Two
    /// messages with the same identity are the same message, and
    /// forwarding it twice is pointless — with one deliberate
    /// exception: two *conflicting* votes from the same voter
    /// have different identities (the block hash is part of the
    /// key), so a double-sign's second vote is always forwarded
    /// and always reaches the engine, which is what makes the
    /// evidence observable.
    ///
    /// An `Evidence` message is identified by the violation it
    /// proves (voter, height, round, vote type), not by either
    /// vote's hash: two nodes that bundle the same pair produce
    /// the same identity, and the pair is forwarded at most once
    /// per node — the priority lane never duplicates evidence
    /// (Q-15).
    ///
    /// A `Proposal` is identified by (block hash, round)
    /// (ADR-106): a node re-proposes the SAME solved block every
    /// round until the height finalizes, and each round's
    /// re-proposal is a new delivery the peer engine must see —
    /// it is the round-jump / first-sight chance for that round.
    /// Keying by hash alone sealed that path after first sight
    /// and wedged the live Part D chain at height 732 (both
    /// nodes held their own block and the peer's re-proposals
    /// were dropped by gossip forever). Within one round the
    /// identity is unchanged, so a genuine duplicate in the same
    /// round is still dropped exactly once.
    pub fn gossip_id(&self) -> Option<GossipId> {
        match self {
            WireMessage::Proposal(p) => Some(GossipId::Proposal(p.block.hash(), p.round)),
            WireMessage::Vote(sv) => Some(GossipId::Vote {
                voter: sv.vote.voter,
                height: sv.vote.height,
                round: sv.vote.round,
                vote_type: sv.vote.vote_type,
                block_hash: sv.vote.block_hash,
            }),
            WireMessage::Finalized(fin) => Some(GossipId::Finalized(fin.block.hash())),
            WireMessage::Evidence(ev) => {
                let (voter, height, round, vote_type) = ev.key();
                Some(GossipId::Evidence {
                    voter,
                    height,
                    round,
                    vote_type,
                })
            }
            _ => None, // Hello/Peers/Sync are point-to-point, never gossiped.
        }
    }
}

/// A gossip message's identity (see `WireMessage::gossip_id`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GossipId {
    /// A proposal, identified by (block hash, round) (ADR-106):
    /// the same block re-proposed at a new round is a new
    /// identity — see `gossip_id` for why the round is part of
    /// the key. The round is the *proposal's* round, not the
    /// receiver's: two nodes that forward the same round's
    /// proposal agree on the identity.
    Proposal(sicash_core::Hash, u32),
    Vote {
        voter: sicash_core::Address,
        height: u64,
        round: u32,
        vote_type: sicash_consensus::VoteType,
        block_hash: Option<sicash_core::Hash>,
    },
    Finalized(sicash_core::Hash),
    /// One double-sign violation (the `Evidence` message's
    /// identity): the pair is one message no matter which of the
    /// two votes a node saw first.
    Evidence {
        voter: sicash_core::Address,
        height: u64,
        round: u32,
        vote_type: sicash_consensus::VoteType,
    },
}

/// Frame-level failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The peer closed the connection (clean EOF).
    Eof,
    /// I/O failure.
    Io(String),
    /// The frame length exceeds `MAX_MESSAGE_BYTES`.
    TooLarge { size: usize },
    /// The payload does not decode.
    BadPayload(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Eof => write!(f, "connection closed by peer"),
            FrameError::Io(e) => write!(f, "I/O error: {e}"),
            FrameError::TooLarge { size } => {
                write!(
                    f,
                    "frame of {size} bytes exceeds the {MAX_MESSAGE_BYTES} byte limit"
                )
            }
            FrameError::BadPayload(e) => write!(f, "bad payload: {e}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Networking failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkError {
    /// Could not reach the peer.
    DialFailed(String),
    /// The peer is not connected.
    NotConnected(PeerId),
    /// The peer sent data that failed validation.
    InvalidMessage(String),
    /// The message was too large.
    MessageTooLarge { size: usize },
    /// The listener could not bind.
    BindFailed(String),
    /// The peer did not complete the Hello exchange.
    BadHello(String),
}

impl std::fmt::Display for NetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetworkError::DialFailed(addr) => write!(f, "could not dial {addr}"),
            NetworkError::NotConnected(p) => write!(f, "peer {} is not connected", p.to_hex()),
            NetworkError::InvalidMessage(msg) => write!(f, "invalid message: {msg}"),
            NetworkError::MessageTooLarge { size } => {
                write!(f, "message too large: {size} bytes")
            }
            NetworkError::BindFailed(addr) => write!(f, "could not bind {addr}"),
            NetworkError::BadHello(msg) => write!(f, "bad hello: {msg}"),
        }
    }
}

impl std::error::Error for NetworkError {}

/// Write one length-prefixed frame to a stream (plain or TLS —
/// the caller passes anything implementing `Write`).
pub fn write_frame<W: Write>(stream: &mut W, msg: &WireMessage) -> Result<(), NetworkError> {
    let payload = msg.encode();
    if payload.len() > MAX_MESSAGE_BYTES {
        return Err(NetworkError::MessageTooLarge {
            size: payload.len(),
        });
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    stream
        .write_all(&frame)
        .map_err(|e| NetworkError::DialFailed(format!("write failed: {e}")))?;
    Ok(())
}

/// Read one length-prefixed frame from a stream and decode it.
/// The length is checked *before* allocating the payload buffer,
/// so a peer cannot make us allocate 4 GiB by sending a large
/// length. A clean EOF while reading the length returns `Eof`.
pub fn read_frame<R: Read>(stream: &mut R) -> Result<WireMessage, FrameError> {
    let mut len_buf = [0u8; 4];
    match stream.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Err(FrameError::Eof),
        Err(e) => return Err(FrameError::Io(e.to_string())),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_MESSAGE_BYTES {
        return Err(FrameError::TooLarge { size: len });
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            FrameError::Eof
        } else {
            FrameError::Io(e.to_string())
        }
    })?;
    WireMessage::decode(&payload).map_err(|e| FrameError::BadPayload(e.to_string()))
}

/// Try to take one complete frame from a buffer of decrypted
/// plaintext. Returns `Ok(None)` when the buffer holds only a
/// partial frame (the caller pumps more TLS data). The length is
/// checked before the payload is taken, so a peer cannot make us
/// allocate the claimed size.
fn try_take_frame(pending: &mut Vec<u8>) -> Result<Option<WireMessage>, FrameError> {
    if pending.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_be_bytes(pending[..4].try_into().unwrap()) as usize;
    if len > MAX_MESSAGE_BYTES {
        return Err(FrameError::TooLarge { size: len });
    }
    if pending.len() < 4 + len {
        return Ok(None);
    }
    let frame: Vec<u8> = pending.drain(..4 + len).collect();
    WireMessage::decode(&frame[4..])
        .map(Some)
        .map_err(|e| FrameError::BadPayload(e.to_string()))
}

/// Process any already-deframed packets and drain decrypted
/// plaintext into `pending`. Returns `Ok(true)` on clean
/// `close_notify`.
fn drain_plaintext(
    conn: &mut tls::TlsConnection,
    pending: &mut Vec<u8>,
) -> Result<bool, FrameError> {
    conn.process_new_packets()
        .map_err(|e| FrameError::Io(e.to_string()))?;
    let mut closed = false;
    loop {
        let mut buf = [0u8; 8192];
        match conn.read_plaintext(&mut buf) {
            Ok(0) => {
                closed = true; // Clean close_notify.
                break;
            }
            Ok(n) => pending.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(FrameError::Io(e.to_string())),
        }
    }
    Ok(closed)
}

/// One TLS pump step: drain any plaintext the session already
/// holds, else read encrypted bytes from `read_sock`, process
/// them, and drain decrypted plaintext into `pending`.
/// Returns `Ok(true)` when the peer has closed (TCP EOF or clean
/// `close_notify`); the caller still parses `pending` for a final
/// complete frame before dropping the connection. Returns
/// `Ok(false)` when the socket timed out with nothing new — the
/// caller loops (the socket timeout paces the loop).
///
/// The drain-first order matters: the handshake driver calls
/// `process_new_packets` itself, so when the peer's Finished
/// and its first application record (the Hello) arrive in one
/// TCP segment, the Hello plaintext is already sitting in the
/// session's received-plaintext buffer when the handshake
/// completes. Reading the socket first would block for the
/// full socket timeout waiting for bytes that already
/// arrived — and the peer, waiting for our Hello reply,
/// sends nothing more: the handshake wedges until the
/// Hello deadline kills it.
fn pump_tls(
    conn: &mut tls::TlsConnection,
    read_sock: &mut TcpStream,
    pending: &mut Vec<u8>,
) -> Result<bool, FrameError> {
    let pending_before = pending.len();
    let closed = drain_plaintext(conn, pending)?;
    if closed || pending.len() > pending_before {
        return Ok(closed);
    }
    let mut closed = false;
    match conn.read_tls(read_sock) {
        Ok(0) => closed = true, // TCP EOF.
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
        // Backpressure, not corruption: process + drain
        // below empties the plaintext buffer, and the
        // caller's next pump can read again.
        Err(e) if e.to_string().contains("received plaintext buffer full") => {}
        Err(e) => return Err(FrameError::Io(e.to_string())),
    }
    Ok(closed || drain_plaintext(conn, pending)?)
}

/// Flush every TLS record rustls currently wants to send.
/// `write_tls` writes one record chunk per call, so loop until
/// rustls reports nothing left; a write that makes no progress
/// while rustls still wants to write is an error, never a spin.
///
/// `deadline` bounds the WHOLE flush, not just one syscall
/// (audit N4): a per-syscall `SO_SNDTIMEO` alone does not
/// stop a non-reading peer — kernel send-buffer autotuning
/// keeps granting small amounts of space, each `write`
/// returns partial progress inside its timeout, and the
/// frame trickles forever. Re-arming the socket timeout to
/// the time left before `deadline` makes the send fail once
/// the budget is spent, however the bytes trickled.
fn flush_tls(
    conn: &mut tls::TlsConnection,
    write_sock: &mut TcpStream,
    deadline: Instant,
) -> Result<(), NetworkError> {
    while conn.wants_write() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(NetworkError::DialFailed(
                "TLS write timed out (peer not reading)".to_string(),
            ));
        }
        write_sock
            .set_write_timeout(Some(remaining))
            .map_err(|e| NetworkError::DialFailed(format!("TLS write failed: {e}")))?;
        let n = conn
            .write_tls(write_sock)
            .map_err(|e| NetworkError::DialFailed(format!("TLS write failed: {e}")))?;
        if n == 0 && conn.wants_write() {
            return Err(NetworkError::DialFailed(
                "TLS write made no progress".to_string(),
            ));
        }
    }
    Ok(())
}

/// Queue a whole frame for TLS encryption and flush it,
/// honouring partial `write_plaintext` counts. rustls accepts
/// at most its sendable-buffer limit (64 KiB by default) per
/// call: a single `write_plaintext` of a larger frame queues
/// only part of it, and ignoring the returned count silently
/// truncates the frame — the peer waits forever for the rest
/// (audit N4 side-finding). Loop until every byte is queued,
/// flushing between chunks so the buffer drains and the next
/// chunk fits.
fn write_all_plaintext(
    conn: &mut tls::TlsConnection,
    write_sock: &mut TcpStream,
    frame: &[u8],
) -> Result<(), NetworkError> {
    // One budget for the whole frame (audit N4): a peer that
    // stops reading must error this send within
    // `WRITE_TIMEOUT`, not trickle it indefinitely.
    let deadline = Instant::now() + WRITE_TIMEOUT;
    let mut offset = 0;
    while offset < frame.len() {
        let n = conn
            .write_plaintext(&frame[offset..])
            .map_err(|e| NetworkError::DialFailed(format!("TLS write failed: {e}")))?;
        if n == 0 {
            // Sendable buffer full: flush what is queued, then
            // retry. No progress after a flush means the
            // session is broken — error instead of spinning.
            flush_tls(conn, write_sock, deadline)?;
            let n = conn
                .write_plaintext(&frame[offset..])
                .map_err(|e| NetworkError::DialFailed(format!("TLS write failed: {e}")))?;
            if n == 0 {
                return Err(NetworkError::DialFailed(
                    "TLS send buffer made no progress".to_string(),
                ));
            }
            offset += n;
        } else {
            offset += n;
        }
        flush_tls(conn, write_sock, deadline)?;
    }
    flush_tls(conn, write_sock, deadline)
}

/// Write one length-prefixed frame over an established TLS
/// connection. Used by the handshake exchanges (the steady-state
/// send path goes through `TlsPeer::send`).
fn write_tls_frame(
    conn: &mut tls::TlsConnection,
    write_sock: &mut TcpStream,
    msg: &WireMessage,
) -> Result<(), NetworkError> {
    let payload = msg.encode();
    if payload.len() > MAX_MESSAGE_BYTES {
        return Err(NetworkError::MessageTooLarge {
            size: payload.len(),
        });
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    write_all_plaintext(conn, write_sock, &frame)
}

/// Read one length-prefixed frame over an established TLS
/// connection, pumping until a complete frame arrives or the
/// deadline passes. Used by the handshake exchanges.
fn read_tls_frame(
    conn: &mut tls::TlsConnection,
    read_sock: &mut TcpStream,
    pending: &mut Vec<u8>,
    deadline: Instant,
) -> Result<WireMessage, FrameError> {
    loop {
        if let Some(msg) = try_take_frame(pending)? {
            return Ok(msg);
        }
        if Instant::now() >= deadline {
            return Err(FrameError::Io(
                "timed out waiting for TLS frame".to_string(),
            ));
        }
        if pump_tls(conn, read_sock, pending)? {
            // Peer closed: one last chance for a complete frame.
            if let Some(msg) = try_take_frame(pending)? {
                return Ok(msg);
            }
            return Err(FrameError::Eof);
        }
    }
}

/// Send a HelloReject frame over an established TLS connection,
/// best effort: the receiver is about to be dropped, so a write
/// failure changes nothing — the connection still closes, only
/// without the reason attached (the rejecting side still logs
/// it locally).
fn send_hello_reject(
    conn: &mut tls::TlsConnection,
    write_sock: &mut TcpStream,
    reason: &str,
) {
    let _ = write_tls_frame(
        conn,
        write_sock,
        &WireMessage::HelloReject {
            reason: reason.to_string(),
        },
    );
}

/// Verify a received Hello *and* its binding to the TLS session
/// (ADR-049): the protocol version must be ours, the chain id
/// must be ours (Phase D, G1), the Hello signature must verify,
/// and the public key in the peer's TLS certificate must equal
/// the public key in the Hello. Any failure is a `BadHello` —
/// the peer never gets a connection.
///
/// A `HelloReject` in place of a Hello means the *other* side
/// rejected our Hello first (it sent the reason instead of its
/// Hello): surface that reason verbatim, so the operator sees
/// the remote side's verdict rather than a bare EOF.
fn verify_hello_and_tls_binding(
    hello: &WireMessage,
    peer_cert: Option<rustls::pki_types::CertificateDer<'static>>,
    expected_chain_id: u64,
) -> Result<PeerId, NetworkError> {
    if let WireMessage::HelloReject { reason } = hello {
        return Err(NetworkError::BadHello(format!(
            "peer rejected our hello: {reason}"
        )));
    }
    let (peer_id, listen_addr, public_key, signature, protocol_version, chain_id) = match hello {
        WireMessage::Hello {
            peer_id,
            listen_addr,
            public_key,
            signature,
            protocol_version,
            chain_id,
        } => (
            *peer_id,
            listen_addr,
            *public_key,
            *signature,
            *protocol_version,
            *chain_id,
        ),
        _ => {
            return Err(NetworkError::BadHello(
                "peer did not send Hello first".to_string(),
            ));
        }
    };
    check_protocol_version(protocol_version).map_err(NetworkError::BadHello)?;
    check_chain_id(chain_id, expected_chain_id).map_err(NetworkError::BadHello)?;
    verify_hello(
        &peer_id,
        listen_addr,
        &public_key,
        &signature,
        protocol_version,
        chain_id,
    )
    .map_err(NetworkError::BadHello)?;
    // Bind the peer id to the TLS session (audit N2): the
    // certificate the peer proved possession of during the
    // handshake must be a well-formed self-signed Ed25519
    // certificate whose key IS the Hello's public key
    // (`cert_pubkey_matches` re-verifies the self-signature
    // and compares the key). Without this binding a peer
    // could present one identity to TLS and claim another in
    // its Hello.
    match peer_cert {
        Some(cert) if tls::cert_pubkey_matches(&cert, &public_key) => Ok(peer_id),
        Some(_) => Err(NetworkError::BadHello(
            "TLS certificate key does not match Hello public key".to_string(),
        )),
        None => Err(NetworkError::BadHello(
            "peer presented no TLS certificate".to_string(),
        )),
    }
}

/// A message received from a peer.
#[derive(Clone, Debug)]
pub struct Inbound {
    pub from: PeerId,
    pub msg: WireMessage,
}

/// The set of peer addresses a node knows about: bootstrap
/// sources (from configuration) plus addresses learned by peer
/// exchange. No address here is an authority — the bootstrap
/// list is only where a node *starts* looking.
#[derive(Clone, Debug, Default)]
pub struct PeerBook {
    /// Bootstrap addresses, in the order configured.
    pub bootstrap: Vec<PeerAddress>,
    /// Addresses learned by peer exchange (peer id unknown).
    pub learned: Vec<PeerAddress>,
    /// Listen address per known peer id (learned from Hellos).
    pub by_id: HashMap<PeerId, PeerAddress>,
}

impl PeerBook {
    pub fn new(bootstrap: Vec<PeerAddress>) -> Self {
        Self {
            bootstrap,
            learned: Vec::new(),
            by_id: HashMap::new(),
        }
    }

    /// Record a peer's listen address (from its Hello).
    pub fn note_peer(&mut self, id: PeerId, addr: PeerAddress) {
        self.by_id.insert(id, addr);
    }

    /// Record addresses learned by peer exchange. Addresses we
    /// already know (bootstrap, learned, or by id) are ignored,
    /// as are unspecified addresses (ADR-113): a peer that
    /// advertises `0.0.0.0` is advertising its wildcard listen
    /// address, not a diallable address, and recording it would
    /// queue a useless dial on every maintenance tick.
    pub fn note_learned(&mut self, addrs: &[PeerAddress]) {
        for a in addrs {
            if a.is_unspecified() {
                continue;
            }
            if self.bootstrap.contains(a)
                || self.learned.contains(a)
                || self.by_id.values().any(|v| v == a)
            {
                continue;
            }
            self.learned.push(a.clone());
        }
    }

    /// All addresses worth dialing (bootstrap first, then
    /// learned, then known peers' listen addresses), deduplicated.
    /// Unspecified addresses are excluded (ADR-113): they can
    /// only come from a peer advertising its wildcard listen
    /// address (a bootstrap entry is operator-configured, so an
    /// unspecified bootstrap address is also skipped here rather
    /// than dialled forever). The caller's own listen address
    /// must be filtered out by the caller.
    pub fn dial_candidates(&self) -> Vec<PeerAddress> {
        let mut out: Vec<PeerAddress> = Vec::new();
        for a in self
            .bootstrap
            .iter()
            .chain(self.learned.iter())
            .chain(self.by_id.values())
        {
            if a.is_unspecified() {
                continue;
            }
            if !out.contains(a) {
                out.push(a.clone());
            }
        }
        out
    }
}

/// One live TLS peer connection (ADR-049).
///
/// The rustls `Connection` cannot be split into independent read
/// and write halves, so it lives behind one `Arc<Mutex<..>>`
/// shared by the reader thread and the main-loop writer. The
/// underlying TCP socket *can* be split (`try_clone`): the reader
/// thread owns the read half, the writer owns the write half.
/// The reader's `read_tls` calls are bounded by
/// `TLS_READ_TIMEOUT`, so the writer never waits long for the
/// connection lock.
struct TlsPeer {
    conn: Arc<Mutex<tls::TlsConnection>>,
    write_sock: Mutex<TcpStream>,
}

impl TlsPeer {
    /// Send one framed message over the TLS session.
    fn send(&self, msg: &WireMessage) -> Result<(), NetworkError> {
        let payload = msg.encode();
        if payload.len() > MAX_MESSAGE_BYTES {
            return Err(NetworkError::MessageTooLarge {
                size: payload.len(),
            });
        }
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&payload);
        let mut conn = self.conn.lock().unwrap();
        let mut sock = self.write_sock.lock().unwrap();
        // Queue the WHOLE frame (partial `write_plaintext`
        // counts honoured, flushed between chunks) and let the
        // socket's write timeout bound the blocking writes: a
        // peer that stops reading errors this send within
        // `WRITE_TIMEOUT`, and `TcpNetwork::send` then drops
        // the peer instead of the main loop freezing (audit
        // N4).
        write_all_plaintext(&mut conn, &mut sock, &frame)
    }

    /// Shut the socket down (both directions) so the reader
    /// thread's blocked socket read fails and the thread exits.
    fn shutdown(&self) {
        use std::net::Shutdown;
        let sock = self.write_sock.lock().unwrap();
        let _ = sock.shutdown(Shutdown::Both);
    }
}

/// A live TLS network: a listener plus a set of peer connections.
///
/// Model (ADR-017, ADR-049): one reader thread per connection;
/// inbound messages arrive on an `mpsc` channel for the node's
/// main loop; all sends happen from the node's main loop thread
/// (a single writer), so no write lock contention. Consensus runs
/// only on the main loop thread — no engine state is ever touched
/// from a network thread. Every connection is mutual TLS: the
/// handshake completes before any Hello is exchanged, and the
/// certificate key must match the Hello key.
pub struct TcpNetwork {
    local_peer_id: PeerId,
    listen_addr: PeerAddress,
    /// The address this node advertises to peers in its Hellos
    /// (ADR-113): the address peers should dial to reach it.
    /// Defaults to the actual bound address; set explicitly when
    /// the node binds a wildcard (`0.0.0.0:9333`) or a loopback
    /// address that peers cannot use — the bootstrap binds
    /// `0.0.0.0:9333` and must advertise its public address
    /// (`147.5.119.52:9333`) instead, or peers dial `0.0.0.0`
    /// (themselves) forever. The advertised address is what the
    /// Hello signature covers, like the listen address before.
    advertise_addr: PeerAddress,
    /// The node's signing key, used only to sign Hellos
    /// (ADR-043). It never signs votes or transactions here;
    /// consensus signing stays in the node crate. The same key
    /// is the TLS certificate key (ADR-049).
    signing_key: SigningKey,
    /// The chain this node is on (Phase D, G1): stamped into
    /// every Hello we send and checked against every Hello we
    /// receive, so a wrong-chain peer is rejected at the
    /// handshake.
    chain_id: u64,
    /// TLS configs built once at bind from the node key (the
    /// certificate is re-generated from the key at every start).
    tls_server: Arc<rustls::ServerConfig>,
    tls_client: Arc<rustls::ClientConfig>,
    streams: Arc<Mutex<HashMap<PeerId, Arc<TlsPeer>>>>,
    inbound_tx: SyncSender<Inbound>,
}

impl TcpNetwork {
    /// Bind the listener and spawn the accept loop. Returns the
    /// network handle, the inbound channel, and the *actual* bound
    /// address (a configured port of 0 is resolved to the real
    /// port by the OS — the caller must use this address when
    /// telling others where to dial).
    ///
    /// The listener is TLS-only (ADR-049): the node's self-signed
    /// certificate is generated from the signing key here, and a
    /// peer that does not complete a mutual-TLS handshake never
    /// reaches the Hello exchange.
    ///
    /// `chain_id` (Phase D, G1) is the chain this node is on: it
    /// is stamped into every Hello this network sends and checked
    /// against every Hello it receives.
    ///
    /// `advertise` (ADR-113) is the address this node advertises
    /// in its Hellos instead of the bound address: `None` means
    /// "advertise the bound address" (the old behaviour — right
    /// when the node binds a diallable address directly), `Some`
    /// overrides it (required when binding a wildcard or a
    /// loopback address peers cannot use).
    pub fn bind(
        listen: &PeerAddress,
        local_peer_id: PeerId,
        signing_key: &SigningKey,
        chain_id: u64,
        advertise: Option<&PeerAddress>,
    ) -> Result<(Self, Receiver<Inbound>, PeerAddress), NetworkError> {
        let listener = TcpListener::bind(&listen.0)
            .map_err(|e| NetworkError::BindFailed(format!("{}: {e}", listen.0)))?;
        let actual = listener
            .local_addr()
            .map_err(|e| NetworkError::BindFailed(e.to_string()))?;
        let actual_addr = PeerAddress(format!("{actual}"));
        let certified = tls::certified_key_for(signing_key, &local_peer_id)
            .map_err(|e| NetworkError::BindFailed(format!("TLS certificate: {e}")))?;
        let tls_server = tls::server_config(&certified)
            .map_err(|e| NetworkError::BindFailed(format!("TLS server config: {e}")))?;
        let tls_client = tls::client_config(&certified)
            .map_err(|e| NetworkError::BindFailed(format!("TLS client config: {e}")))?;
        // Bounded (audit N3): a flooding peer's reader thread
        // blocks on a full channel instead of growing memory.
        let (tx, rx) = sync_channel::<Inbound>(INBOUND_CHANNEL_CAPACITY);
        let net = Self {
            local_peer_id,
            listen_addr: actual_addr.clone(),
            advertise_addr: advertise.cloned().unwrap_or_else(|| actual_addr.clone()),
            signing_key: signing_key.clone(),
            chain_id,
            tls_server,
            tls_client,
            streams: Arc::new(Mutex::new(HashMap::new())),
            inbound_tx: tx,
        };
        let streams = Arc::clone(&net.streams);
        let inbound_tx = net.inbound_tx.clone();
        let self_id = local_peer_id;
        let self_addr = net.advertise_addr.clone();
        let self_key = signing_key.clone();
        let self_chain_id = chain_id;
        let server_config = Arc::clone(&net.tls_server);
        // In-flight inbound handshakes (audit N3): shared
        // between the accept loop and the handshake threads so
        // the accept loop can refuse sockets beyond the bound
        // instead of spawning unbounded threads.
        let inbound_pending = Arc::new(AtomicUsize::new(0));
        std::thread::Builder::new()
            .name("sicash-listener".to_string())
            .spawn(move || {
                accept_loop(
                    listener,
                    streams,
                    inbound_tx,
                    self_id,
                    self_addr,
                    self_key,
                    self_chain_id,
                    server_config,
                    inbound_pending,
                )
            })
            .map_err(|e| NetworkError::BindFailed(format!("listener thread: {e}")))?;
        Ok((net, rx, actual_addr))
    }

    /// This node's peer id.
    pub fn local_peer_id(&self) -> PeerId {
        self.local_peer_id
    }

    /// The address this node is actually listening on.
    pub fn listen_addr(&self) -> &PeerAddress {
        &self.listen_addr
    }

    /// The address this node advertises to peers in its Hellos
    /// (ADR-113): the address peers should dial to reach it.
    /// Equal to the listen address unless an explicit advertise
    /// address was given at bind.
    pub fn advertise_addr(&self) -> &PeerAddress {
        &self.advertise_addr
    }

    /// Peers currently connected.
    pub fn connected_peers(&self) -> Vec<PeerId> {
        self.streams.lock().unwrap().keys().copied().collect()
    }

    /// True when connected to this peer.
    pub fn is_connected(&self, peer: &PeerId) -> bool {
        self.streams.lock().unwrap().contains_key(peer)
    }

    /// Dial a peer: connect, complete the mutual-TLS handshake,
    /// exchange Hellos, register the connection, spawn its reader
    /// thread. Returns the remote peer id. If a connection to that
    /// peer already exists, the new stream is dropped and the
    /// existing peer id is returned (simultaneous dials must not
    /// create duplicate connections).
    pub fn dial(&self, addr: &PeerAddress) -> Result<PeerId, NetworkError> {
        let addrs = addr.resolve()?;
        let mut last_err = String::new();
        for sock in addrs {
            match TcpStream::connect_timeout(&sock, DIAL_TIMEOUT) {
                Ok(stream) => {
                    return self.handshake_outbound(stream, addr, sock);
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(NetworkError::DialFailed(format!("{addr}: {last_err}")))
    }

    /// TLS + Hello exchange on an outbound connection. The TLS
    /// handshake runs first (a peer that does not speak TLS never
    /// gets a Hello); then the Hello is verified and bound to
    /// the peer's TLS certificate (ADR-049).
    fn handshake_outbound(
        &self,
        mut stream: TcpStream,
        addr: &PeerAddress,
        sock_addr: SocketAddr,
    ) -> Result<PeerId, NetworkError> {
        stream
            .set_read_timeout(Some(HELLO_TIMEOUT))
            .map_err(|e| NetworkError::DialFailed(e.to_string()))?;
        // Bound every write on this socket from the handshake
        // on (audit N4): the timeout is a socket option, so
        // the cloned write half shares it.
        stream
            .set_write_timeout(Some(WRITE_TIMEOUT))
            .map_err(|e| NetworkError::DialFailed(e.to_string()))?;
        let mut write_sock = stream
            .try_clone()
            .map_err(|e| NetworkError::DialFailed(e.to_string()))?;
        let mut conn = tls::TlsConnection::Client(
            ClientConnection::new(
                Arc::clone(&self.tls_client),
                ServerName::IpAddress(sock_addr.ip().into()),
            )
            .map_err(|e| NetworkError::BadHello(format!("TLS client: {e}")))?,
        );
        tls::complete_handshake(
            &mut conn,
            &mut stream,
            &mut write_sock,
            Instant::now() + HELLO_TIMEOUT,
        )
        .map_err(|e| NetworkError::BadHello(format!("TLS handshake with {addr} failed: {e}")))?;
        let peer_cert = conn.peer_certificate_der();
        // ADR-113: the Hello carries (and signs) the advertised
        // address, not the bound one — a wildcard-bound node
        // must not tell peers to dial 0.0.0.0.
        let (public_key, signature) = sign_hello(
            &self.signing_key,
            &self.local_peer_id,
            &self.advertise_addr,
            PROTOCOL_VERSION,
            self.chain_id,
        );
        write_tls_frame(
            &mut conn,
            &mut write_sock,
            &WireMessage::Hello {
                peer_id: self.local_peer_id,
                listen_addr: self.advertise_addr.clone(),
                public_key,
                signature,
                protocol_version: PROTOCOL_VERSION,
                chain_id: self.chain_id,
            },
        )?;
        let mut pending = Vec::new();
        let hello = read_tls_frame(
            &mut conn,
            &mut stream,
            &mut pending,
            Instant::now() + HELLO_TIMEOUT,
        )
        .map_err(|e| match e {
            // The peer closed without sending a rejection frame:
            // most likely an older build (pre-G3) that closes
            // silently on a version/chain mismatch, or a peer
            // that never speaks our protocol at all. Say so —
            // the bare TLS EOF of Phase 11 sent operators
            // chasing certificates instead of the version.
            FrameError::Eof => NetworkError::BadHello(format!(
                "{addr} closed during hello without sending a rejection \
                 (peer may run an older build; check protocol version and chain id match)"
            )),
            other => NetworkError::BadHello(other.to_string()),
        })?;
        // A HelloReject here already carries the peer's reason
        // verbatim (see verify_hello_and_tls_binding); a failed
        // verification of the peer's Hello is answered with our
        // own rejection frame, so the peer's operator sees why
        // we dropped them instead of a bare EOF on their side.
        let remote = match verify_hello_and_tls_binding(&hello, peer_cert, self.chain_id) {
            Ok(id) => id,
            Err(e) => {
                if let NetworkError::BadHello(reason) = &e {
                    if !reason.starts_with("peer rejected our hello") {
                        send_hello_reject(&mut conn, &mut write_sock, reason);
                    }
                }
                return Err(e);
            }
        };
        if remote == self.local_peer_id {
            return Err(NetworkError::BadHello(
                "dialed ourselves (same peer id)".to_string(),
            ));
        }
        // The read side now paces on the short TLS timeout so
        // sends never wait long for the connection lock.
        let _ = stream.set_read_timeout(Some(tls::TLS_READ_TIMEOUT));
        // Register and spawn the reader thread for this connection.
        // Without the reader, messages the peer sends us would sit
        // unread in the socket buffer forever.
        if let Some(shared_conn) = self.register(conn, write_sock, remote) {
            let streams = Arc::clone(&self.streams);
            let inbound_tx = self.inbound_tx.clone();
            let _ = std::thread::Builder::new()
                .name("sicash-conn".to_string())
                .spawn(move || read_loop(shared_conn, stream, streams, inbound_tx, remote));
        } else if !self.is_connected(&remote) {
            // Not a duplicate (that keeps the existing
            // connection and reports success): the peer cap
            // refused the registration (audit N3).
            return Err(NetworkError::DialFailed(format!(
                "peer connection limit ({MAX_PEERS}) reached"
            )));
        }
        Ok(remote)
    }

    /// Register a TLS connection under a peer id. If a connection
    /// to that peer already exists, the new connection is dropped
    /// (its reader is never spawned) and `None` is returned — the
    /// first connection wins, deterministically. The same
    /// `None` is returned when the peer cap (`MAX_PEERS`, audit
    /// N3) is full and this is a new peer. Otherwise the shared
    /// connection is stored for the writer and returned for the
    /// caller's reader thread.
    fn register(
        &self,
        conn: tls::TlsConnection,
        write_sock: TcpStream,
        peer: PeerId,
    ) -> Option<Arc<Mutex<tls::TlsConnection>>> {
        let mut streams = self.streams.lock().unwrap();
        if streams.contains_key(&peer) {
            return None; // Drop `conn` and `write_sock`: duplicate.
        }
        if streams.len() >= MAX_PEERS {
            return None; // Drop `conn` and `write_sock`: at cap.
        }
        let shared = Arc::new(Mutex::new(conn));
        streams.insert(
            peer,
            Arc::new(TlsPeer {
                conn: Arc::clone(&shared),
                write_sock: Mutex::new(write_sock),
            }),
        );
        Some(shared)
    }

    /// Send one message to a connected peer. A write failure
    /// removes the peer from the connection map (the reader
    /// thread will also notice the disconnect).
    ///
    /// Locking (ADR-049 fix, Phase 10 integration): the
    /// connection-map lock is held only to clone the peer's
    /// handle, never across the send itself. Holding it across
    /// the send inverted the lock order against the reader
    /// thread (which takes the map lock on disconnect) and, with
    /// the reader holding the connection mutex across its
    /// blocking read, deadlocked the node (see `read_loop`).
    pub fn send(&self, peer: &PeerId, msg: &WireMessage) -> Result<(), NetworkError> {
        let stream = {
            let streams = self.streams.lock().unwrap();
            match streams.get(peer) {
                Some(s) => Arc::clone(s),
                None => return Err(NetworkError::NotConnected(*peer)),
            }
        };
        match stream.send(msg) {
            Ok(()) => Ok(()),
            Err(e) => {
                self.disconnect(peer);
                Err(e)
            }
        }
    }

    /// Send to all connected peers except `except` (if given).
    /// A failed peer is removed from the map; other sends still
    /// happen. Returns the peers the message was sent to.
    pub fn broadcast(&self, msg: &WireMessage, except: Option<&PeerId>) -> Vec<PeerId> {
        let peers = self.connected_peers();
        let mut sent = Vec::new();
        for peer in peers {
            if Some(&peer) == except {
                continue;
            }
            if self.send(&peer, msg).is_ok() {
                sent.push(peer);
            }
        }
        sent
    }

    /// Drop a connection (used when a peer is down-scored out).
    /// The socket is shut down so the reader thread's blocked
    /// socket read fails and the thread exits. The map lock is
    /// released before shutting the socket down, so no lock is
    /// held across the shutdown.
    pub fn disconnect(&self, peer: &PeerId) {
        let peer_conn = { self.streams.lock().unwrap().remove(peer) };
        if let Some(peer_conn) = peer_conn {
            peer_conn.shutdown();
        }
    }
}

/// Accept loop: runs on the listener thread. Each accepted stream
/// gets a reader thread; the TLS handshake and Hello exchange
/// happen on that thread (inbound), and the stream is registered
/// only after a valid, TLS-bound Hello arrives.
/// RAII counter for one in-flight inbound handshake (audit
/// N3): the accept loop increments the shared count before
/// spawning the handshake thread; the guard decrements it
/// when the handshake finishes (registration or refusal), so
/// established connections are governed by `MAX_PEERS`, not
/// by the handshake bound.
struct PendingInboundGuard(Arc<AtomicUsize>);

impl Drop for PendingInboundGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn accept_loop(
    listener: TcpListener,
    streams: Arc<Mutex<HashMap<PeerId, Arc<TlsPeer>>>>,
    inbound_tx: SyncSender<Inbound>,
    self_id: PeerId,
    self_addr: PeerAddress,
    self_key: SigningKey,
    self_chain_id: u64,
    server_config: Arc<rustls::ServerConfig>,
    inbound_pending: Arc<AtomicUsize>,
) {
    for conn in listener.incoming() {
        let stream = match conn {
            Ok(s) => s,
            Err(_) => continue, // Listener errors are transient; keep accepting.
        };
        // Bound concurrent handshakes (audit N3): beyond the
        // bound, close the socket without spawning a thread —
        // a connection flood must not become a thread flood.
        if inbound_pending.load(Ordering::SeqCst) >= MAX_PENDING_INBOUND {
            drop(stream);
            continue;
        }
        inbound_pending.fetch_add(1, Ordering::SeqCst);
        let guard = PendingInboundGuard(Arc::clone(&inbound_pending));
        let streams = Arc::clone(&streams);
        let inbound_tx = inbound_tx.clone();
        let self_addr = self_addr.clone();
        let self_key = self_key.clone();
        let server_config = Arc::clone(&server_config);
        let spawned = std::thread::Builder::new()
            .name("sicash-conn".to_string())
            .spawn(move || {
                handle_inbound(
                    stream,
                    streams,
                    inbound_tx,
                    self_id,
                    self_addr,
                    self_key,
                    self_chain_id,
                    server_config,
                    guard,
                )
            });
        if spawned.is_err() {
            // Thread spawn failed: the guard was moved into
            // the closure and dropped with it, so the count
            // is already corrected.
            continue;
        }
    }
}

/// One inbound connection: complete the mutual-TLS handshake,
/// read the Hello, verify it and bind it to the peer's TLS
/// certificate, send ours back, then register and forward frames
/// to the node's inbox until the peer disconnects or sends
/// garbage (a bad frame ends the connection, never the process).
///
/// The Hello reply is sent *before* the duplicate-connection
/// check: the dialing side must complete its handshake quickly
/// even when this side already has a connection to it (the
/// simultaneous-dial case) — otherwise the dialer waits out the
/// full Hello timeout for a connection that already exists.
///
/// A plaintext (non-TLS) peer never gets past the TLS handshake:
/// its bytes are not a ClientHello, `read_tls` fails, and the
/// connection is dropped without a reply.
fn handle_inbound(
    mut stream: TcpStream,
    streams: Arc<Mutex<HashMap<PeerId, Arc<TlsPeer>>>>,
    inbound_tx: SyncSender<Inbound>,
    self_id: PeerId,
    self_addr: PeerAddress,
    self_key: SigningKey,
    self_chain_id: u64,
    server_config: Arc<rustls::ServerConfig>,
    pending_guard: PendingInboundGuard,
) {
    let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
    // Bound every write on this socket from the handshake on
    // (audit N4): a peer that never reads must not block the
    // handshake flush or any later send indefinitely. The
    // timeout is a socket option, so the cloned write half
    // shares it.
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let mut write_sock = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut conn = match ServerConnection::new(server_config) {
        Ok(c) => tls::TlsConnection::Server(c),
        Err(_) => return,
    };
    if let Err(e) = tls::complete_handshake(
        &mut conn,
        &mut stream,
        &mut write_sock,
        Instant::now() + HELLO_TIMEOUT,
    ) {
        // Not a TLS peer, or the handshake failed: close.
        // Logged, not silent (Phase D G3 lesson).
        eprintln!("inbound TLS handshake failed: {e}");
        return;
    }
    let peer_cert = conn.peer_certificate_der();
    let mut pending = Vec::new();
    let hello = match read_tls_frame(
        &mut conn,
        &mut stream,
        &mut pending,
        Instant::now() + HELLO_TIMEOUT,
    ) {
        Ok(m) => m,
        Err(e) => {
            // No valid first frame: close, no registration.
            eprintln!("inbound hello frame failed: {e}");
            return;
        }
    };
    // Phase 9 (ADR-043) + Phase 10 (ADR-049): verify the Hello
    // before answering it, and bind it to the TLS certificate.
    // An unverifiable claim is dropped — the dialer retries, an
    // impersonator never gets a connection. Phase D (G3): the
    // drop is no longer silent — the reason is logged here AND
    // sent back to the dialer as a HelloReject frame inside the
    // TLS session, so the dialer reports the reason instead of
    // a bare TLS EOF. (In Phase 11 the server logged nothing
    // and the dialer saw only `peer closed connection without
    // sending TLS close_notify`.)
    let peer_addr = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    let remote = match verify_hello_and_tls_binding(&hello, peer_cert, self_chain_id) {
        Ok(id) => id,
        Err(NetworkError::BadHello(reason)) => {
            if reason.starts_with("peer rejected our hello") {
                // The dialer rejected OUR Hello before we even
                // sent it — nothing to answer with; log its
                // verdict and close.
                eprintln!("hello rejected by peer {peer_addr}: {reason}");
            } else {
                eprintln!("hello rejected from peer {peer_addr}: {reason}");
                send_hello_reject(&mut conn, &mut write_sock, &reason);
            }
            return;
        }
        Err(_) => return,
    };
    if remote == self_id {
        return; // Our own dial looped back; ignore.
    }
    // Peer cap (audit N3): refuse a NEW peer beyond
    // `MAX_PEERS` with a named rejection, so its operator
    // sees the limit instead of a bare EOF. A peer we are
    // already connected to (simultaneous dial) still gets
    // its Hello reply below and is dropped as a duplicate.
    {
        let map = streams.lock().unwrap();
        if !map.contains_key(&remote) && map.len() >= MAX_PEERS {
            drop(map);
            let reason = format!("peer connection limit ({MAX_PEERS}) reached");
            eprintln!("hello rejected from peer {peer_addr}: {reason}");
            send_hello_reject(&mut conn, &mut write_sock, &reason);
            return;
        }
    }
    let (public_key, signature) = sign_hello(
        &self_key,
        &self_id,
        &self_addr,
        PROTOCOL_VERSION,
        self_chain_id,
    );
    if write_tls_frame(
        &mut conn,
        &mut write_sock,
        &WireMessage::Hello {
            peer_id: self_id,
            listen_addr: self_addr,
            public_key,
            signature,
            protocol_version: PROTOCOL_VERSION,
            chain_id: self_chain_id,
        },
    )
    .is_err()
    {
        return;
    }
    let _ = stream.set_read_timeout(Some(tls::TLS_READ_TIMEOUT));
    let shared_conn = {
        let mut map = streams.lock().unwrap();
        if map.contains_key(&remote) {
            return; // Duplicate connection: first one wins.
        }
        if map.len() >= MAX_PEERS {
            return; // Cap filled during our handshake (audit N3).
        }
        let shared = Arc::new(Mutex::new(conn));
        map.insert(
            remote,
            Arc::new(TlsPeer {
                conn: Arc::clone(&shared),
                write_sock: Mutex::new(write_sock),
            }),
        );
        shared
    };
    // Handshake complete: the connection is now governed by
    // the peer cap, not the pending-handshake bound.
    drop(pending_guard);
    // Deliver the Hello itself so the node learns the peer's
    // listen address for peer exchange.
    let _ = inbound_tx.send(Inbound {
        from: remote,
        msg: hello,
    });
    read_loop(shared_conn, stream, streams, inbound_tx, remote);
}

/// Read frames from one TLS connection and forward them to the
/// node's inbox until the peer disconnects or sends garbage (a
/// bad frame ends the connection, never the process). Plaintext
/// is pumped out of the TLS session into a buffer and frames are
/// taken from the buffer, so a frame split across TLS records —
/// or several frames in one record — is handled.
///
/// Locking (ADR-049 fix, Phase 10 integration): the reader does
/// NOT hold the shared TLS-connection mutex across the blocking
/// socket read. The raw encrypted bytes are read from the socket
/// with no lock held (the socket read timeout paces the loop);
/// the mutex is taken only to feed those bytes into the TLS
/// session, process packets, and drain plaintext — all in-memory
/// work that takes microseconds. The old code held the mutex
/// across `read_tls` (up to the 100 ms socket timeout) and
/// reacquired it immediately in a hot loop; the unfair `std`
/// mutex then starved the node's main-loop sender, which waits
/// on the same mutex to send — both nodes connected, exchanged
/// Hellos, and then both main loops blocked forever in `send`
/// while no block ever finalized (found by the Phase 10
/// integration repro, 2026-11-28). The mutex is also never held
/// while taking the connection-map lock (the old error path did
/// that — a lock-order inversion against `TcpNetwork::send`,
/// which takes the map lock first).
fn read_loop(
    conn: Arc<Mutex<tls::TlsConnection>>,
    mut read_sock: TcpStream,
    streams: Arc<Mutex<HashMap<PeerId, Arc<TlsPeer>>>>,
    inbound_tx: SyncSender<Inbound>,
    remote: PeerId,
) {
    use std::io::{Cursor, Read};
    let mut pending: Vec<u8> = Vec::new();
    // Raw bytes read from the socket but not yet fed to the TLS
    // session (a single `read_tls` may not consume a full socket
    // read when the deframer buffer is near capacity).
    let mut leftover: Vec<u8> = Vec::new();
    loop {
        // 1. Feed any leftover first (no socket read needed);
        //    otherwise block on the socket read with NO lock held.
        let mut feed: Vec<u8> = std::mem::take(&mut leftover);
        let mut closed = false;
        let mut io_error = false;
        if feed.is_empty() {
            let mut raw = [0u8; 4096];
            match read_sock.read(&mut raw) {
                Ok(0) => closed = true, // TCP EOF.
                Ok(n) => feed.extend_from_slice(&raw[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    // Read timeout: no data. Loop again; the socket
                    // timeout paces the loop.
                    continue;
                }
                Err(_) => {
                    io_error = true;
                }
            }
        }
        if io_error {
            // Drop the connection. The map lock is taken without
            // holding the connection mutex.
            streams.lock().unwrap().remove(&remote);
            return;
        }
        // 2. Lock the TLS connection ONLY for in-memory work:
        //    feed the raw bytes, process packets, drain plaintext.
        //    The guard is dropped before any map lock is taken.
        //
        //    Feed/process/drain repeat until the fed bytes are
        //    consumed and no more plaintext comes out. The
        //    interleave matters: rustls caps its received-
        //    plaintext buffer at 16 KiB and `read_tls` fails
        //    with "received plaintext buffer full" while it
        //    is full — backpressure, not corruption. The old
        //    loop fed up to 8 `read_tls` calls before draining
        //    (processing packets only on no-progress, without
        //    draining), so one full 16 KiB record made the
        //    next `read_tls` error and the connection was
        //    dropped mid-frame — every frame over ~16 KiB
        //    wedged or killed the connection once the sender
        //    stopped truncating at 64 KiB (audit N4 fix
        //    exposed this). Draining between feeds keeps the
        //    buffer empty, so `read_tls` only errors on real
        //    garbage.
        let mut feed_failed = false;
        {
            let mut c = conn.lock().unwrap();
            let mut cursor = Cursor::new(&feed);
            loop {
                let pos_before = cursor.position() as usize;
                let pending_before = pending.len();
                let mut read_tls_failed = false;
                if pos_before < feed.len() {
                    match c.read_tls(&mut cursor) {
                        Ok(_) => {}
                        Err(e)
                            if e.to_string().contains("received plaintext buffer full") =>
                        {
                            // Backpressure: process + drain
                            // below, then retry feeding.
                            read_tls_failed = true;
                        }
                        Err(_) => {
                            // Bad TLS record: the peer sent
                            // garbage; end the connection.
                            feed_failed = true;
                            break;
                        }
                    }
                }
                if c.process_new_packets().is_err() {
                    feed_failed = true;
                    break;
                }
                loop {
                    let mut buf = [0u8; 8192];
                    match c.read_plaintext(&mut buf) {
                        Ok(0) => {
                            closed = true; // Clean close_notify.
                            break;
                        }
                        Ok(n) => pending.extend_from_slice(&buf[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            feed_failed = true;
                            break;
                        }
                    }
                }
                if feed_failed {
                    break;
                }
                let pos_after = cursor.position() as usize;
                let progressed =
                    pos_after > pos_before || pending.len() > pending_before;
                if pos_after >= feed.len() && pending.len() == pending_before {
                    break; // All fed; nothing left to process.
                }
                if !progressed {
                    // No forward progress possible: if
                    // `read_tls` is erroring even after a
                    // drain, the stream is broken — end the
                    // connection instead of spinning on the
                    // same leftover forever.
                    if read_tls_failed {
                        feed_failed = true;
                    }
                    break;
                }
            }
            let consumed = cursor.position() as usize;
            if consumed < feed.len() {
                leftover = feed[consumed..].to_vec();
            }
        } // Connection guard dropped here.
        if feed_failed {
            streams.lock().unwrap().remove(&remote);
            return;
        }
        // 3. Parse frames from the plaintext buffer (no lock).
        loop {
            match try_take_frame(&mut pending) {
                Ok(Some(msg)) => {
                    // A Hello is only ever the FIRST message on
                    // a connection, and the handshake already
                    // consumed and verified it (audit N2). A
                    // Hello arriving here is a second Hello
                    // mid-connection — the peerbook-poisoning
                    // vector: it could claim another peer's id
                    // and address. Drop the connection; never
                    // forward it to the node.
                    if matches!(msg, WireMessage::Hello { .. }) {
                        eprintln!(
                            "peer {} sent a second Hello mid-connection; dropping connection",
                            remote.to_hex()
                        );
                        streams.lock().unwrap().remove(&remote);
                        return;
                    }
                    // Phase D (G3): a HelloReject is the peer
                    // telling us why it dropped our Hello — log
                    // the reason and close, instead of forwarding
                    // a rejection to the node as if it were data.
                    if let WireMessage::HelloReject { reason } = &msg {
                        eprintln!("peer {} rejected our hello: {reason}", remote.to_hex());
                        streams.lock().unwrap().remove(&remote);
                        return;
                    }
                    if inbound_tx.send(Inbound { from: remote, msg }).is_err() {
                        return; // Node is gone; exit the thread.
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    // Oversize frame or undecodable payload: end
                    // this connection. The node loop scores the
                    // peer from what it already received; a single
                    // bad frame never crashes the node.
                    streams.lock().unwrap().remove(&remote);
                    return;
                }
            }
        }
        if closed {
            streams.lock().unwrap().remove(&remote);
            return;
        }
    }
}

/// Block hash helper, kept so gossip topics can be named by hash.
pub fn block_topic(hash: &sicash_core::Hash) -> String {
    format!("sicash/block/{}", hash.to_hex())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_consensus::{Vote, VoteType};
    use sicash_core::{Address, Amount, Block, BlockHeader, Genesis, Hash, State, DEV_CHAIN_ID};

    #[test]
    fn peer_address_parse_valid() {
        assert_eq!(
            PeerAddress::parse("127.0.0.1:9333").unwrap(),
            PeerAddress("127.0.0.1:9333".to_string())
        );
        assert_eq!(
            PeerAddress::parse("example.com:1").unwrap(),
            PeerAddress("example.com:1".to_string())
        );
    }

    #[test]
    fn peer_address_parse_invalid() {
        assert_eq!(
            PeerAddress::parse("127.0.0.1"),
            Err(AddressError::MissingPort)
        );
        assert_eq!(PeerAddress::parse(":9333"), Err(AddressError::EmptyPart));
        assert_eq!(
            PeerAddress::parse("127.0.0.1:"),
            Err(AddressError::EmptyPart)
        );
        assert_eq!(
            PeerAddress::parse("127.0.0.1:0"),
            Err(AddressError::InvalidPort)
        );
        assert_eq!(
            PeerAddress::parse("127.0.0.1:65536"),
            Err(AddressError::InvalidPort)
        );
        assert_eq!(
            PeerAddress::parse("127.0.0.1:abc"),
            Err(AddressError::InvalidPort)
        );
    }

    #[test]
    fn peer_id_hex_roundtrip() {
        let id = PeerId([0xABu8; 32]);
        assert_eq!(id.to_hex().len(), 64);
        assert!(id.to_hex().starts_with("abab"));
    }

    #[test]
    fn peer_id_from_pubkey_is_node_id() {
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let pk = k.verifying_key().to_bytes();
        // Peer id is SHA-256(pubkey) — the node id, not the address.
        assert_eq!(PeerId::from_pubkey(&pk).0, Hash::of(&pk).0);
        assert_ne!(PeerId::from_pubkey(&pk).0, Address::from_pubkey(&pk).0);
    }

    #[test]
    fn block_topic_is_deterministic() {
        let h = Hash([0x01; 32]);
        assert_eq!(block_topic(&h), format!("sicash/block/{}", h.to_hex()));
    }

    fn empty_block(height: u64, proposer: Address, state: &State) -> Block {
        Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
                height,
                prev_hash: Hash::zero(),
                tx_root: Block::compute_tx_root(&[]),
                state_root: state.state_root(),
                timestamp: 1_800_000_000,
                proposer,
                // Phase 13: the header carries the proposer's
                // pubkey (zero here — the helper only builds
                // blocks for topic/ser tests, never applied).
                proposer_pubkey: [0u8; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        }
    }

    fn sample_finalized() -> FinalizedBlock {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let pk = k.verifying_key().to_bytes();
        let addr = Address::from_pubkey(&pk);
        genesis.initial_balances.insert(addr, Amount(10_000));
        let state = genesis.into_state();
        let block = empty_block(0, addr, &state);
        FinalizedBlock {
            block,
            precommits: vec![],
            evidence: vec![],
        }
    }

    fn sample_vote() -> SignedVote {
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let vote = Vote {
            voter: Address::from_pubkey(&k.verifying_key().to_bytes()),
            height: 7,
            round: 1,
            vote_type: VoteType::Prevote,
            block_hash: Some(Hash([0x42; 32])),
        };
        SignedVote::sign(DEV_CHAIN_ID, vote, &k)
    }

    #[test]
    fn wire_message_roundtrips() {
        let hello_key = SigningKey::from_bytes(&[0x55; 32]);
        let hello_id = PeerId::from_pubkey(&hello_key.verifying_key().to_bytes());
        let hello_addr = PeerAddress("127.0.0.1:9333".to_string());
        let (hello_pk, hello_sig) =
            sign_hello(&hello_key, &hello_id, &hello_addr, PROTOCOL_VERSION, DEV_CHAIN_ID);
        let msgs = vec![
            WireMessage::Hello {
                peer_id: hello_id,
                listen_addr: hello_addr,
                public_key: hello_pk,
                signature: hello_sig,
                protocol_version: PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            },
            WireMessage::Peers {
                addrs: vec![
                    PeerAddress("127.0.0.1:9333".to_string()),
                    PeerAddress("10.0.0.2:9334".to_string()),
                ],
            },
            WireMessage::Proposal(Proposal {
                height: 2,
                round: 1,
                proposer: Address([0x11; 32]),
                block: empty_block(2, Address([0x11; 32]), &sample_finalized_state()),
                evidence: vec![],
            }),
            WireMessage::Vote(sample_vote()),
            WireMessage::Finalized(sample_finalized()),
            WireMessage::SyncRequest {
                from_height: 5,
                limit: 10,
            },
            WireMessage::SyncResponse {
                blocks: vec![sample_finalized()],
            },
            WireMessage::HelloReject {
                reason: "unsupported chain id 1 (this node is on chain 2)".to_string(),
            },
        ];
        for m in msgs {
            let bytes = m.encode();
            let decoded = WireMessage::decode(&bytes).unwrap();
            assert_eq!(decoded.encode(), bytes, "re-encoding must be stable");
        }
    }

    fn sample_finalized_state() -> State {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let pk = k.verifying_key().to_bytes();
        let addr = Address::from_pubkey(&pk);
        genesis.initial_balances.insert(addr, Amount(10_000));
        genesis.into_state()
    }

    #[test]
    fn wire_message_rejects_unknown_tag_and_trailing_bytes() {
        assert!(matches!(
            WireMessage::decode(&[0xFF]),
            Err(DecodeError::InvalidValue(_))
        ));
        let mut bytes = WireMessage::SyncRequest {
            from_height: 1,
            limit: 2,
        }
        .encode();
        bytes.push(0);
        assert_eq!(
            WireMessage::decode(&bytes).map(|_| ()),
            Err(DecodeError::TrailingBytes)
        );
    }

    #[test]
    fn gossip_id_proposal_includes_round() {
        // ADR-106 (vote-split fix): the SAME block re-proposed at
        // a NEW round is a NEW gossip identity — otherwise the
        // seen-set drops every re-proposal after first sight and
        // the round-jump convergence path can never fire for the
        // blocks in play (live Part D stall at height 732: both
        // nodes held their own block, prevoted it, and the peer's
        // re-proposals never reached the engine again).
        // The same block at the SAME round is still one identity.
        let state = sample_finalized_state();
        let block = empty_block(7, Address([0x11; 32]), &state);
        let prop = |round: u32| {
            WireMessage::Proposal(Proposal {
                height: 7,
                round,
                proposer: Address([0x11; 32]),
                block: block.clone(),
                evidence: vec![],
            })
        };
        let r1 = prop(1).gossip_id().unwrap();
        let r1_again = prop(1).gossip_id().unwrap();
        let r2 = prop(2).gossip_id().unwrap();
        assert_eq!(r1, r1_again, "same block, same round: one identity");
        assert_ne!(r1, r2, "same block, new round: a new identity");
    }

    #[test]
    fn gossip_id_distinguishes_conflicting_votes() {
        // Two votes from the same voter, same round, different
        // hashes are DIFFERENT gossip identities: the second one
        // must be forwarded, because it is slashable evidence.
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let voter = Address::from_pubkey(&k.verifying_key().to_bytes());
        let a = SignedVote::sign(
            DEV_CHAIN_ID,
            Vote {
                voter,
                height: 3,
                round: 0,
                vote_type: VoteType::Prevote,
                block_hash: Some(Hash([0x11; 32])),
            },
            &k,
        );
        let b = SignedVote::sign(
            DEV_CHAIN_ID,
            Vote {
                voter,
                height: 3,
                round: 0,
                vote_type: VoteType::Prevote,
                block_hash: Some(Hash([0x22; 32])),
            },
            &k,
        );
        let id_a = WireMessage::Vote(a).gossip_id().unwrap();
        let id_b = WireMessage::Vote(b).gossip_id().unwrap();
        assert_ne!(id_a, id_b);
        // The identical vote twice is the same identity.
        let a2 = SignedVote::sign(
            DEV_CHAIN_ID,
            Vote {
                voter,
                height: 3,
                round: 0,
                vote_type: VoteType::Prevote,
                block_hash: Some(Hash([0x11; 32])),
            },
            &k,
        );
        assert_eq!(WireMessage::Vote(a2).gossip_id().unwrap(), id_a);
    }

    #[test]
    fn hello_signature_verifies_and_rejects_impersonation() {
        // Phase 9 (ADR-043): a Hello proves the sender holds the
        // key for its PeerId. Phase 10 (ADR-049): the signature
        // also covers the protocol version.
        let key = SigningKey::from_bytes(&[0x55; 32]);
        let id = PeerId::from_pubkey(&key.verifying_key().to_bytes());
        let addr = PeerAddress("127.0.0.1:9333".to_string());
        let (pk, sig) = sign_hello(&key, &id, &addr, PROTOCOL_VERSION, DEV_CHAIN_ID);
        assert!(verify_hello(&id, &addr, &pk, &sig, PROTOCOL_VERSION, DEV_CHAIN_ID).is_ok());
        // A different peer id with the same key/signature fails:
        // the key does not derive to that id.
        let other_id = PeerId([0x99; 32]);
        assert!(verify_hello(&other_id, &addr, &pk, &sig, PROTOCOL_VERSION, DEV_CHAIN_ID).is_err());
        // A different listen address fails: the signature covers
        // the address too.
        let other_addr = PeerAddress("10.0.0.2:9333".to_string());
        assert!(verify_hello(&id, &other_addr, &pk, &sig, PROTOCOL_VERSION, DEV_CHAIN_ID).is_err());
        // A signature from another key fails.
        let other_key = SigningKey::from_bytes(&[0x66; 32]);
        let (pk2, sig2) = sign_hello(&other_key, &id, &addr, PROTOCOL_VERSION, DEV_CHAIN_ID);
        assert!(verify_hello(&id, &addr, &pk2, &sig2, PROTOCOL_VERSION, DEV_CHAIN_ID).is_err());
        // A tampered signature fails.
        let mut bad_sig = sig;
        bad_sig[0] ^= 0x01;
        assert!(verify_hello(&id, &addr, &pk, &bad_sig, PROTOCOL_VERSION, DEV_CHAIN_ID).is_err());
        // A signature for one protocol version does not verify
        // for another: the version cannot be downgraded in
        // transit (B3, ADR-049).
        assert!(verify_hello(&id, &addr, &pk, &sig, PROTOCOL_VERSION + 1, DEV_CHAIN_ID).is_err());
        let (_, sig_v2) = sign_hello(&key, &id, &addr, PROTOCOL_VERSION + 1, DEV_CHAIN_ID);
        assert!(verify_hello(&id, &addr, &pk, &sig_v2, PROTOCOL_VERSION, DEV_CHAIN_ID).is_err());
        assert!(verify_hello(&id, &addr, &pk, &sig_v2, PROTOCOL_VERSION + 1, DEV_CHAIN_ID).is_ok());
        // Phase D (G1): the same binding holds for the chain
        // id — a signature for one chain does not verify for
        // another, so a Hello cannot be replayed across chains.
        assert!(verify_hello(&id, &addr, &pk, &sig, PROTOCOL_VERSION, DEV_CHAIN_ID + 100).is_err());
        let (_, sig_other) =
            sign_hello(&key, &id, &addr, PROTOCOL_VERSION, DEV_CHAIN_ID + 100);
        assert!(verify_hello(&id, &addr, &pk, &sig_other, PROTOCOL_VERSION, DEV_CHAIN_ID).is_err());
        assert!(verify_hello(
            &id,
            &addr,
            &pk,
            &sig_other,
            PROTOCOL_VERSION,
            DEV_CHAIN_ID + 100
        )
        .is_ok());
        // The chain id itself is checked separately: ours
        // passes, any other (including "none", 0) is rejected
        // at the handshake with the reason named.
        assert!(check_chain_id(DEV_CHAIN_ID, DEV_CHAIN_ID).is_ok());
        assert!(check_chain_id(DEV_CHAIN_ID + 100, DEV_CHAIN_ID).is_err());
        assert!(check_chain_id(0, DEV_CHAIN_ID).is_err());
        assert!(check_chain_id(0, DEV_CHAIN_ID)
            .unwrap_err()
            .contains("no chain id"));
        // The version itself is checked separately: our version
        // passes, any other version is rejected at the handshake.
        assert!(check_protocol_version(PROTOCOL_VERSION).is_ok());
        assert!(check_protocol_version(PROTOCOL_VERSION + 1).is_err());
        assert!(check_protocol_version(0).is_err());
        // An unsigned Hello cannot be constructed through the
        // helpers at all: the wire format has no unsigned form.
        // (Decoding an old-format Hello fails: the fixed key
        // and signature fields are missing.)
        let mut old = vec![0x01u8];
        old.extend_from_slice(&id.0);
        let addr_bytes = addr.0.as_bytes();
        old.extend_from_slice(&(addr_bytes.len() as u32).to_be_bytes());
        old.extend_from_slice(addr_bytes);
        assert!(WireMessage::decode(&old).is_err());
    }

    #[test]
    fn frame_roundtrip_over_tcp_loopback() {
        // Two nodes on ephemeral localhost ports exchange a Vote
        // and a SyncRequest over real (mutual-TLS) TCP.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_a, rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        let (net_b, rx_b, addr_b) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_b, &key_b, DEV_CHAIN_ID, None).unwrap();
        let peer_b = net_a.dial(&addr_b).unwrap();
        assert_eq!(peer_b, id_b);
        // B learns A from the inbound Hello.
        let hello = rx_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(hello.from, id_a);
        assert!(matches!(hello.msg, WireMessage::Hello { .. }));
        // A sends a vote to B; B receives it.
        let vote = WireMessage::Vote(sample_vote());
        net_a.send(&id_b, &vote).unwrap();
        let got = rx_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got.from, id_a);
        assert_eq!(got.msg.encode(), vote.encode());
        // B replies with a sync request; A receives it.
        let req = WireMessage::SyncRequest {
            from_height: 9,
            limit: 4,
        };
        net_b.send(&id_a, &req).unwrap();
        let got = rx_a.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got.from, id_b);
        assert_eq!(got.msg.encode(), req.encode());
        // Both sides see exactly one connected peer.
        assert_eq!(net_a.connected_peers(), vec![id_b]);
        assert_eq!(net_b.connected_peers(), vec![id_a]);
        // A second dial to the same peer does not duplicate the
        // connection.
        assert_eq!(net_a.dial(&addr_b).unwrap(), id_b);
        assert_eq!(net_a.connected_peers(), vec![id_b]);
        let _ = addr_a;
    }

    #[test]
    fn impersonating_dialer_is_rejected_at_handshake() {
        // A node that signs its Hello with a key that does not
        // derive to its claimed PeerId never completes the
        // handshake: the listener drops it without a reply.
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (_net_b, _rx_b, addr_b) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_b, &key_b, DEV_CHAIN_ID, None).unwrap();
        let key_wrong = SigningKey::from_bytes(&[0xC3; 32]);
        let id_claimed = PeerId([0xD4; 32]); // Not derived from key_wrong.
        let (net_fake, _rx_fake, _addr_fake) = TcpNetwork::bind(
            &PeerAddress("127.0.0.1:0".to_string()),
            id_claimed,
            &key_wrong,
            DEV_CHAIN_ID,
            None,
        )
        .unwrap();
        let err = net_fake.dial(&addr_b).unwrap_err();
        assert!(matches!(err, NetworkError::BadHello(_)), "got {err:?}");
        assert!(net_fake.connected_peers().is_empty());
    }

    #[test]
    fn tls_cert_is_bound_to_node_key_and_self_signed() {
        // Phase 10 (ADR-049): the TLS certificate's key IS the
        // node key, and the certificate is self-signed.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let pk_a = key_a.verifying_key().to_bytes();
        let id_a = PeerId::from_pubkey(&pk_a);
        let cert_a = tls::certified_key_for(&key_a, &id_a).unwrap();
        assert_eq!(tls::extract_ed25519_pubkey(&cert_a.cert).unwrap(), pk_a);
        assert_eq!(tls::verify_cert_self_signed(&cert_a.cert).unwrap(), pk_a);
        assert!(tls::cert_pubkey_matches(&cert_a.cert, &pk_a));
        // Another key's cert binds to that key, not to A's.
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let pk_b = key_b.verifying_key().to_bytes();
        let id_b = PeerId::from_pubkey(&pk_b);
        let cert_b = tls::certified_key_for(&key_b, &id_b).unwrap();
        assert_eq!(tls::extract_ed25519_pubkey(&cert_b.cert).unwrap(), pk_b);
        assert!(!tls::cert_pubkey_matches(&cert_b.cert, &pk_a));
        assert!(!tls::cert_pubkey_matches(&cert_a.cert, &pk_b));
        // A forged cert — the victim's certificate with a
        // tampered signature — fails the self-signature check.
        let mut forged: Vec<u8> = cert_a.cert.as_ref().to_vec();
        let last = forged.len() - 1;
        forged[last] ^= 0x01;
        assert!(tls::verify_cert_self_signed(&forged).is_err());
        assert!(!tls::cert_pubkey_matches(&forged, &pk_a));
        // Tampering with the TBS bytes fails the same way.
        let mut tampered: Vec<u8> = cert_a.cert.as_ref().to_vec();
        tampered[20] ^= 0x01;
        assert!(tls::verify_cert_self_signed(&tampered).is_err());
        // Garbage is not a certificate at all.
        assert!(tls::extract_ed25519_pubkey(&[0x30, 0x03, 0x02, 0x01, 0x05]).is_err());
        assert!(tls::verify_cert_self_signed(&[]).is_err());
    }

    #[test]
    fn tls_two_nodes_exchange_hellos_and_gossip() {
        // Phase 10 (ADR-049): two nodes connect over mutual TLS,
        // exchange signed Hellos, and gossip a Finalized block
        // end-to-end. Every byte of this test travels inside TLS;
        // a plaintext peer could not complete any of it (see
        // plaintext_connection_to_tls_node_is_rejected).
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_a, rx_a, _addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        let (net_b, rx_b, addr_b) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_b, &key_b, DEV_CHAIN_ID, None).unwrap();
        assert_eq!(net_a.dial(&addr_b).unwrap(), id_b);
        // B learns A from the inbound Hello (over TLS).
        let hello = rx_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(hello.from, id_a);
        assert!(matches!(hello.msg, WireMessage::Hello { .. }));
        // A gossips a Finalized block; B receives it intact.
        let fin = WireMessage::Finalized(sample_finalized());
        net_a.send(&id_b, &fin).unwrap();
        let got = rx_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got.from, id_a);
        assert_eq!(got.msg.encode(), fin.encode());
        // B replies with a Peers message; A receives it.
        let peers = WireMessage::Peers {
            addrs: vec![PeerAddress("127.0.0.1:9333".to_string())],
        };
        net_b.send(&id_a, &peers).unwrap();
        let got = rx_a.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got.from, id_b);
        assert_eq!(got.msg.encode(), peers.encode());
        assert_eq!(net_a.connected_peers(), vec![id_b]);
        assert_eq!(net_b.connected_peers(), vec![id_a]);
    }

    #[test]
    fn plaintext_connection_to_tls_node_is_rejected() {
        // Phase 10 (ADR-049): no plaintext fallback. An old
        // plain-TCP node that dials a TLS node never completes
        // the TLS handshake and is dropped without a connection.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let (net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        let (pk, sig) = sign_hello(
            &key_a,
            &id_a,
            &PeerAddress("127.0.0.1:1".to_string()),
            PROTOCOL_VERSION,
            DEV_CHAIN_ID,
        );
        let hello = WireMessage::Hello {
            peer_id: id_a,
            listen_addr: PeerAddress("127.0.0.1:1".to_string()),
            public_key: pk,
            signature: sig,
            protocol_version: PROTOCOL_VERSION,
        chain_id: DEV_CHAIN_ID,
        };
        let mut stream = TcpStream::connect(&addr_a.0).unwrap();
        write_frame(&mut stream, &hello).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = [0u8; 1];
        match stream.read(&mut buf) {
            Ok(0) => {} // Clean EOF: connection dropped, as expected.
            Ok(_) => panic!("expected EOF after plaintext attempt"),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                // RST on close with unread data: also a drop.
            }
            Err(e) => panic!("unexpected read error: {e}"),
        }
        assert!(net_a.connected_peers().is_empty());
        // The listener survives the attempt: a real TLS peer can
        // still connect afterwards.
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_b, _rx_b, _addr_b) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_b, &key_b, DEV_CHAIN_ID, None).unwrap();
        assert_eq!(net_b.dial(&addr_a).unwrap(), id_a);
        // The dial returns on B's side once B's handshake
        // completes, but A's accept loop registers the peer on
        // its own thread — under load (full-suite runs on a
        // slow shared VM) it can lag behind the dial by a few
        // milliseconds, so poll for the registration instead of
        // asserting it instantly (the assertion itself is
        // unchanged: the peer must appear).
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !net_a.connected_peers().contains(&id_b) {
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(net_a.connected_peers(), vec![id_b]);
    }

    /// Raw TLS dial (bypassing `TcpNetwork::dial`) for tests that
    /// need a handshake the real dialer would never send: a Hello
    /// whose certificate key, signature key, or protocol version
    /// does not match. Completes a mutual-TLS handshake with the
    /// node's listener, sends `hello`, and returns the server's
    /// Hello reply — or an error when the server drops us.
    fn raw_tls_exchange(
        server_addr: &PeerAddress,
        client_key: &SigningKey,
        hello: &WireMessage,
    ) -> Result<WireMessage, String> {
        raw_tls_exchange_bytes(server_addr, client_key, &hello.encode())
    }

    /// Like `raw_tls_exchange`, but sends `frame_payload` as the
    /// first frame verbatim — for Hellos no honest client would
    /// send (e.g. a legacy Hello without the chain-id field).
    fn raw_tls_exchange_bytes(
        server_addr: &PeerAddress,
        client_key: &SigningKey,
        frame_payload: &[u8],
    ) -> Result<WireMessage, String> {
        let client_id = PeerId::from_pubkey(&client_key.verifying_key().to_bytes());
        let sock_addr: SocketAddr = server_addr
            .0
            .parse()
            .map_err(|e: std::net::AddrParseError| e.to_string())?;
        let mut stream =
            TcpStream::connect_timeout(&sock_addr, DIAL_TIMEOUT).map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(HELLO_TIMEOUT))
            .map_err(|e| e.to_string())?;
        let mut write_sock = stream.try_clone().map_err(|e| e.to_string())?;
        let certified = tls::certified_key_for(client_key, &client_id)?;
        let config = tls::client_config(&certified)?;
        let mut conn = tls::TlsConnection::Client(
            ClientConnection::new(config, ServerName::IpAddress(sock_addr.ip().into()))
                .map_err(|e| e.to_string())?,
        );
        tls::complete_handshake(
            &mut conn,
            &mut stream,
            &mut write_sock,
            Instant::now() + HELLO_TIMEOUT,
        )?;
        let mut frame = Vec::with_capacity(4 + frame_payload.len());
        frame.extend_from_slice(&(frame_payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(frame_payload);
        conn.write_plaintext(&frame).map_err(|e| e.to_string())?;
        conn.write_tls(&mut write_sock)
            .map_err(|e| e.to_string())?;
        let mut pending = Vec::new();
        read_tls_frame(
            &mut conn,
            &mut stream,
            &mut pending,
            Instant::now() + HELLO_TIMEOUT,
        )
        .map_err(|e| e.to_string())
    }

    fn hello_for(key: &SigningKey, claimed_id: PeerId, version: u32) -> WireMessage {
        hello_for_chain(key, claimed_id, version, DEV_CHAIN_ID)
    }

    fn hello_for_chain(
        key: &SigningKey,
        claimed_id: PeerId,
        version: u32,
        chain_id: u64,
    ) -> WireMessage {
        let addr = PeerAddress("127.0.0.1:9999".to_string());
        let (public_key, signature) = sign_hello(key, &claimed_id, &addr, version, chain_id);
        WireMessage::Hello {
            peer_id: claimed_id,
            listen_addr: addr,
            public_key,
            signature,
            protocol_version: version,
            chain_id,
        }
    }

    #[test]
    fn impersonating_peer_with_mismatched_tls_cert_is_rejected() {
        // Phase 10 (ADR-049): a valid TLS certificate is not
        // enough — its key must match the Hello's key. Here the
        // TLS certificate is B's, but the Hello is signed by A
        // claiming A's PeerId. The listener must drop the
        // connection without registering the peer.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let (net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        let hello = hello_for(&key_a, id_a, PROTOCOL_VERSION);
        // The server rejects the mismatched certificate — and
        // (Phase D, G3) answers with a HelloReject naming the
        // reason instead of closing silently.
        match raw_tls_exchange(&addr_a, &key_b, &hello).unwrap() {
            WireMessage::HelloReject { reason } => {
                assert!(
                    reason.contains("TLS certificate key does not match"),
                    "reject reason names the mismatch: {reason}"
                );
            }
            other => panic!("expected a HelloReject, got {other:?}"),
        }
        assert!(net_a.connected_peers().is_empty());
    }

    #[test]
    fn wrong_protocol_version_hello_is_rejected() {
        // B3 (ADR-049): a Hello with a wrong protocol version is
        // rejected at the handshake — even when its signature is
        // valid for that version and its TLS certificate matches.
        // The raw client is a *different* peer (key_b): using the
        // server's own key would trip the self-dial check instead.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        // Positive control: the correct version completes the
        // handshake and the server answers with its own Hello.
        let good = hello_for(&key_b, id_b, PROTOCOL_VERSION);
        let reply = raw_tls_exchange(&addr_a, &key_b, &good).unwrap();
        match reply {
            WireMessage::Hello {
                peer_id,
                protocol_version,
                ..
            } => {
                assert_eq!(peer_id, id_a);
                assert_eq!(protocol_version, PROTOCOL_VERSION);
            }
            _ => panic!("expected a Hello reply, got {reply:?}"),
        }
        // Wrong version (signed correctly for that version):
        // the server drops us — and (Phase D, G3) answers with a
        // HelloReject naming the version, instead of the bare
        // TLS EOF the Phase 11 exercise saw.
        let bad = hello_for(&key_b, id_b, PROTOCOL_VERSION + 1);
        match raw_tls_exchange(&addr_a, &key_b, &bad).unwrap() {
            WireMessage::HelloReject { reason } => {
                assert!(
                    reason.contains(&format!(
                        "unsupported protocol version {}",
                        PROTOCOL_VERSION + 1
                    )),
                    "reject reason names the version: {reason}"
                );
            }
            other => panic!("expected a HelloReject, got {other:?}"),
        }
        let ancient = hello_for(&key_b, id_b, 0);
        match raw_tls_exchange(&addr_a, &key_b, &ancient).unwrap() {
            WireMessage::HelloReject { reason } => {
                assert!(
                    reason.contains("unsupported protocol version 0"),
                    "reject reason names the version: {reason}"
                );
            }
            other => panic!("expected a HelloReject, got {other:?}"),
        }
        assert!(net_a.connected_peers().is_empty());
        // The positive control above registered the raw client as
        // a peer; it is removed when the server notices the
        // dropped socket — poll for that instead of assuming it.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !net_a.connected_peers().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        // The positive control above registered the raw client as
        // a peer; it is removed when the server notices the
        // dropped socket — poll for that instead of assuming it.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !net_a.connected_peers().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(net_a.connected_peers().is_empty());
    }

    #[test]
    fn wrong_chain_id_hello_is_rejected() {
        // Phase D (G1): a Hello with the wrong chain id — signed
        // correctly for that chain, TLS certificate matching —
        // is rejected at the handshake, and (G3) the server
        // answers with a HelloReject naming the chain id.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        let wrong_chain = DEV_CHAIN_ID + 100;
        let bad = hello_for_chain(&key_b, id_b, PROTOCOL_VERSION, wrong_chain);
        match raw_tls_exchange(&addr_a, &key_b, &bad).unwrap() {
            WireMessage::HelloReject { reason } => {
                assert!(
                    reason.contains(&format!("unsupported chain id {wrong_chain}")),
                    "reject reason names the chain id: {reason}"
                );
                assert!(
                    reason.contains(&format!("chain {DEV_CHAIN_ID}")),
                    "reject reason names this node's chain: {reason}"
                );
            }
            other => panic!("expected a HelloReject, got {other:?}"),
        }
        assert!(net_a.connected_peers().is_empty());
    }

    #[test]
    fn legacy_hello_without_chain_id_is_rejected_by_name() {
        // Phase D (G1): a version-1 Hello — the encoding ends at
        // the signature, no chain id — decodes with chain_id 0
        // and is rejected with the "no chain id" reason, not a
        // signature or decode failure.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        // A Hello signed with chain_id 0, encoded, then stripped
        // of its trailing chain-id field: the version-1 bytes.
        let legacy = hello_for_chain(&key_b, id_b, PROTOCOL_VERSION, 0);
        let mut bytes = legacy.encode();
        bytes.truncate(bytes.len() - 8);
        match WireMessage::decode(&bytes).unwrap() {
            WireMessage::Hello { chain_id, .. } => assert_eq!(chain_id, 0),
            other => panic!("expected a Hello, got {other:?}"),
        }
        match raw_tls_exchange_bytes(&addr_a, &key_b, &bytes).unwrap() {
            WireMessage::HelloReject { reason } => {
                assert!(
                    reason.contains("no chain id"),
                    "reject reason names the missing chain id: {reason}"
                );
            }
            other => panic!("expected a HelloReject, got {other:?}"),
        }
        assert!(net_a.connected_peers().is_empty());
    }

    #[test]
    fn dial_to_wrong_chain_node_reports_chain_id() {
        // Phase D (G1+G3) end to end through `TcpNetwork::dial`:
        // a node on another chain dials us; the dial fails with
        // the chain-id reason (not a TLS EOF), and neither side
        // registers the peer — the Phase 11 symptom of peering
        // first and failing at consensus is gone.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        let (net_b, _rx_b, _addr_b) = TcpNetwork::bind(
            &PeerAddress("127.0.0.1:0".to_string()),
            id_b,
            &key_b,
            DEV_CHAIN_ID + 100,
            None,
        )
        .unwrap();
        let err = net_b.dial(&addr_a).unwrap_err();
        match &err {
            NetworkError::BadHello(msg) => {
                assert!(
                    msg.contains("unsupported chain id"),
                    "dial error names the chain id: {msg}"
                );
            }
            other => panic!("expected BadHello, got {other:?}"),
        }
        assert!(net_a.connected_peers().is_empty());
        assert!(net_b.connected_peers().is_empty());
    }

    #[test]
    fn dial_to_wrong_version_node_reports_version() {
        // Phase D (G3) through `TcpNetwork::dial`: the dialer
        // cannot fake a different PROTOCOL_VERSION through the
        // public API, so this pins the other direction — a
        // server that rejects our Hello answers with the reason,
        // and the dialer's error carries it. The fake server
        // below speaks the handshake but rejects our Hello with
        // a version reason; the dial must surface that reason.
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let key_c = SigningKey::from_bytes(&[0xC3; 32]);
        let id_c = PeerId::from_pubkey(&key_c.verifying_key().to_bytes());
        let fake_addr = run_fake_tls_server_once(
            &key_b,
            WireMessage::HelloReject {
                reason: format!(
                    "unsupported protocol version 99 (this node speaks {PROTOCOL_VERSION})"
                ),
            },
        );
        let (net_c, _rx_c, _addr_c) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_c, &key_c, DEV_CHAIN_ID, None).unwrap();
        let err = net_c.dial(&fake_addr).unwrap_err();
        match &err {
            NetworkError::BadHello(msg) => {
                assert!(
                    msg.contains("unsupported protocol version 99"),
                    "dial error carries the server's reason: {msg}"
                );
            }
            other => panic!("expected BadHello, got {other:?}"),
        }
        assert!(net_c.connected_peers().is_empty());
    }

    /// A one-shot fake TLS server: accepts one connection, reads
    /// the dialer's Hello, then answers with `hello_to_send`.
    /// Used to test the *dialer* side of the TLS binding check.
    fn run_fake_tls_server_once(
        server_key: &SigningKey,
        hello_to_send: WireMessage,
    ) -> PeerAddress {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = PeerAddress(format!("{}", listener.local_addr().unwrap()));
        let server_key = server_key.clone();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
            let mut write_sock = match stream.try_clone() {
                Ok(s) => s,
                Err(_) => return,
            };
            let server_id = PeerId::from_pubkey(&server_key.verifying_key().to_bytes());
            let Ok(certified) = tls::certified_key_for(&server_key, &server_id) else {
                return;
            };
            let Ok(config) = tls::server_config(&certified) else {
                return;
            };
            let mut conn = match ServerConnection::new(config) {
                Ok(c) => tls::TlsConnection::Server(c),
                Err(_) => return,
            };
            if tls::complete_handshake(
                &mut conn,
                &mut stream,
                &mut write_sock,
                Instant::now() + HELLO_TIMEOUT,
            )
            .is_err()
            {
                return;
            }
            let mut pending = Vec::new();
            if read_tls_frame(
                &mut conn,
                &mut stream,
                &mut pending,
                Instant::now() + HELLO_TIMEOUT,
            )
            .is_err()
            {
                return;
            }
            let _ = write_tls_frame(&mut conn, &mut write_sock, &hello_to_send);
            // Wait for the dialer to close (it must reject our
            // Hello) so the thread exits on its own.
            let mut pending = Vec::new();
            let _ = read_tls_frame(
                &mut conn,
                &mut stream,
                &mut pending,
                Instant::now() + Duration::from_secs(3),
            );
        });
        addr
    }

    #[test]
    fn outbound_binding_check_rejects_mismatched_server_cert() {
        // The dialer side of ADR-049: a server whose TLS
        // certificate key (B) does not match the key in the Hello
        // it sends (signed by A, claiming A) must be rejected by
        // the dialer with BadHello — even though the Hello
        // signature itself verifies.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let fake_addr = run_fake_tls_server_once(&key_b, hello_for(&key_a, id_a, PROTOCOL_VERSION));
        let key_c = SigningKey::from_bytes(&[0xC3; 32]);
        let id_c = PeerId::from_pubkey(&key_c.verifying_key().to_bytes());
        let (net_c, _rx_c, _addr_c) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_c, &key_c, DEV_CHAIN_ID, None).unwrap();
        let err = net_c.dial(&fake_addr).unwrap_err();
        assert!(
            matches!(err, NetworkError::BadHello(_)),
            "expected BadHello, got {err:?}"
        );
        assert!(net_c.connected_peers().is_empty());
    }

    #[test]
    fn oversize_frame_is_rejected_before_allocation() {
        use std::io::Write as _;
        let id_a = PeerId([0xA1; 32]);
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let (_net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        // Raw socket: send a length prefix larger than the limit
        // as PLAINTEXT. Since Phase 10 the listener is TLS-only,
        // so this is dropped at the TLS handshake before any
        // frame is read (the oversize check itself is covered
        // over TLS by oversize_frame_over_tls_is_rejected_...).
        // The reader must reject the connection without waiting
        // for (or allocating) the claimed bytes.
        let mut stream = TcpStream::connect(&addr_a.0).unwrap();
        stream
            .write_all(&(MAX_MESSAGE_BYTES as u32 + 1).to_be_bytes())
            .unwrap();
        stream.write_all(&[0x01]).unwrap();
        // The listener's handshake fails; our side then sees EOF
        // or a reset (closing a socket with unread data in its
        // receive buffer produces a RST on Linux — both outcomes
        // mean "connection dropped").
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = [0u8; 1];
        match stream.read(&mut buf) {
            Ok(0) => {} // Clean EOF: connection dropped, as expected.
            Ok(_) => panic!("expected EOF after oversize frame"),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                panic!("oversize frame did not close the connection")
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                // RST on close with unread data: also a drop.
            }
            Err(e) => panic!("unexpected read error: {e}"),
        }
    }

    #[test]
    fn oversize_frame_over_tls_is_rejected_before_allocation() {
        // The oversize check, exercised inside a real TLS
        // session: after a valid handshake + Hello exchange, a
        // frame whose length prefix exceeds MAX_MESSAGE_BYTES
        // must end the connection without the server waiting for
        // (or allocating) the claimed payload.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        let (net_a, _rx_a, addr_a) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_a, &key_a, DEV_CHAIN_ID, None).unwrap();
        let sock_addr: SocketAddr = addr_a.0.parse().unwrap();
        let mut stream = TcpStream::connect_timeout(&sock_addr, DIAL_TIMEOUT).unwrap();
        stream.set_read_timeout(Some(HELLO_TIMEOUT)).unwrap();
        let mut write_sock = stream.try_clone().unwrap();
        let certified = tls::certified_key_for(&key_b, &id_b).unwrap();
        let config = tls::client_config(&certified).unwrap();
        let mut conn = tls::TlsConnection::Client(
            ClientConnection::new(config, ServerName::IpAddress(sock_addr.ip().into())).unwrap(),
        );
        tls::complete_handshake(
            &mut conn,
            &mut stream,
            &mut write_sock,
            Instant::now() + HELLO_TIMEOUT,
        )
        .unwrap();
        write_tls_frame(
            &mut conn,
            &mut write_sock,
            &hello_for(&key_b, id_b, PROTOCOL_VERSION),
        )
        .unwrap();
        let mut pending = Vec::new();
        let _reply = read_tls_frame(
            &mut conn,
            &mut stream,
            &mut pending,
            Instant::now() + HELLO_TIMEOUT,
        )
        .unwrap();
        // The server registers the peer on its own thread, just
        // after sending its Hello reply — poll for it instead of
        // assuming it has already happened.
        let deadline = Instant::now() + Duration::from_secs(5);
        while net_a.connected_peers() != vec![id_b] && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(net_a.connected_peers(), vec![id_b]);
        // Oversize length prefix only — no payload follows.
        let header = (MAX_MESSAGE_BYTES as u32 + 1).to_be_bytes();
        conn.write_plaintext(&header).unwrap();
        conn.write_tls(&mut write_sock).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = [0u8; 1];
        match stream.read(&mut buf) {
            Ok(0) => {} // Clean EOF: connection dropped, as expected.
            Ok(_) => panic!("expected EOF after oversize frame"),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                panic!("oversize frame did not close the connection")
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {
                // RST on close with unread data: also a drop.
            }
            Err(e) => panic!("unexpected read error: {e}"),
        }
        // Give the reader thread a moment to remove the peer.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !net_a.connected_peers().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(net_a.connected_peers().is_empty());
    }

    #[test]
    fn peer_book_dial_candidates_deduplicate() {
        let mut book = PeerBook::new(vec![PeerAddress("127.0.0.1:9333".to_string())]);
        book.note_learned(&[
            PeerAddress("127.0.0.1:9333".to_string()),
            PeerAddress("127.0.0.1:9334".to_string()),
        ]);
        book.note_peer(
            PeerId([0x01; 32]),
            PeerAddress("127.0.0.1:9335".to_string()),
        );
        let cands = book.dial_candidates();
        assert_eq!(cands.len(), 3);
        assert!(cands.contains(&PeerAddress("127.0.0.1:9333".to_string())));
        assert!(cands.contains(&PeerAddress("127.0.0.1:9334".to_string())));
        assert!(cands.contains(&PeerAddress("127.0.0.1:9335".to_string())));
    }

    #[test]
    fn peer_address_is_unspecified() {
        // ADR-113: only the wildcard is unspecified — loopback
        // stays diallable (same-host peers, e.g. VM↔demo on
        // 127.0.0.1:9335, depend on it) and hostnames are never
        // unspecified.
        assert!(PeerAddress("0.0.0.0:9333".to_string()).is_unspecified());
        assert!(PeerAddress("[::]:9333".to_string()).is_unspecified());
        assert!(!PeerAddress("127.0.0.1:9333".to_string()).is_unspecified());
        assert!(!PeerAddress("147.5.119.52:9333".to_string()).is_unspecified());
        assert!(!PeerAddress("example.com:9333".to_string()).is_unspecified());
    }

    #[test]
    fn dial_candidates_skip_unspecified_addresses() {
        // ADR-113 regression (live Part I: the bootstrap
        // advertises 0.0.0.0:9333): an unspecified address must
        // never become a dial candidate, whatever source it came
        // from — bootstrap, learned, or a peer's Hello.
        let mut book = PeerBook::new(vec![
            PeerAddress("0.0.0.0:9333".to_string()),
            PeerAddress("127.0.0.1:9334".to_string()),
        ]);
        book.note_learned(&[PeerAddress("0.0.0.0:9335".to_string())]);
        book.note_peer(
            PeerId([0x01; 32]),
            PeerAddress("0.0.0.0:9336".to_string()),
        );
        let cands = book.dial_candidates();
        assert_eq!(cands, vec![PeerAddress("127.0.0.1:9334".to_string())]);
    }

    #[test]
    fn note_learned_ignores_unspecified_addresses() {
        // ADR-113: an unspecified address learned by peer
        // exchange is dropped at the door, not recorded and
        // re-offered to every peer afterwards.
        let mut book = PeerBook::new(vec![]);
        book.note_learned(&[
            PeerAddress("0.0.0.0:9333".to_string()),
            PeerAddress("127.0.0.1:9334".to_string()),
        ]);
        assert_eq!(book.learned.len(), 1);
        assert_eq!(
            book.learned[0],
            PeerAddress("127.0.0.1:9334".to_string())
        );
    }

    #[test]
    fn hello_carries_advertise_address() {
        // ADR-113: a node bound to the wildcard (0.0.0.0:PORT)
        // with an explicit advertise address must Hello with
        // the advertise address — never 0.0.0.0 — so the peer
        // records a diallable address for it.
        let key_a = SigningKey::from_bytes(&[0xA1; 32]);
        let key_b = SigningKey::from_bytes(&[0xB2; 32]);
        let id_a = PeerId::from_pubkey(&key_a.verifying_key().to_bytes());
        let id_b = PeerId::from_pubkey(&key_b.verifying_key().to_bytes());
        // A free port, then A binds the wildcard on it and
        // advertises the loopback form of the same port (the
        // live shape: the bootstrap binds 0.0.0.0:9333 and
        // advertises its public address).
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let advertise = PeerAddress(format!("127.0.0.1:{port}"));
        let (net_a, _rx_a, addr_a) = TcpNetwork::bind(
            &PeerAddress(format!("0.0.0.0:{port}")),
            id_a,
            &key_a,
            DEV_CHAIN_ID,
            Some(&advertise),
        )
        .unwrap();
        assert!(
            net_a.listen_addr().0.starts_with("0.0.0.0:"),
            "bound address must be the wildcard, got {}",
            net_a.listen_addr()
        );
        assert_eq!(net_a.advertise_addr(), &advertise);
        let (net_b, rx_b, addr_b) =
            TcpNetwork::bind(&PeerAddress("127.0.0.1:0".to_string()), id_b, &key_b, DEV_CHAIN_ID, None).unwrap();
        // A dials B: B is the listener, so B's inbox receives
        // A's outbound Hello — the one that must carry the
        // advertise address, not 0.0.0.0.
        let peer_b = net_a.dial(&addr_b).unwrap();
        assert_eq!(peer_b, id_b);
        let hello = rx_b.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(hello.from, id_a);
        match hello.msg {
            WireMessage::Hello { listen_addr, .. } => {
                assert_eq!(listen_addr, advertise);
            }
            other => panic!("expected Hello, got {other:?}"),
        }
        assert_eq!(net_b.connected_peers(), vec![id_a]);
        let _ = addr_a;
    }
}
