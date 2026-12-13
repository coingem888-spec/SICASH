//! Regression tests for audit findings N4 / N2 / N3
//! (2026-12-12), converted from the original PoCs: each test
//! now asserts the bug is FIXED, and would fail on the
//! pre-fix code.
//!
//!   * N4: `TcpNetwork::send` to a peer that stops reading
//!     must fail within the write timeout and drop the peer,
//!     not block the sender (the node main loop) forever.
//!   * N4 side-finding: a frame larger than rustls's 64 KiB
//!     sendable-buffer limit must be delivered intact, not
//!     silently truncated by a partial `write_plaintext`.
//!   * N2 (transport half): a second `Hello` mid-connection
//!     drops the connection; it is never forwarded.
//!   * N3: simultaneous peer connections are capped at
//!     `MAX_PEERS`; the next dial is refused with a named
//!     reason.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ED25519};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};
use sicash_core::DEV_CHAIN_ID;
use sicash_networking::{
    sign_hello, PeerAddress, PeerId, TcpNetwork, WireMessage, MAX_PEERS, PROTOCOL_VERSION,
    WRITE_TIMEOUT,
};

/// Accept-anything verifier for the attacker's raw TLS client.
#[derive(Debug)]
struct AcceptAnyServerCert;

impl ServerCertVerifier for AcceptAnyServerCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// PKCS#8 DER for an Ed25519 seed (same fixed prefix the
/// production `tls::ed25519_pkcs8_der` builds).
fn ed25519_pkcs8_der(seed: &[u8; 32]) -> Vec<u8> {
    const PREFIX: &[u8] = &[
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let mut out = Vec::with_capacity(PREFIX.len() + 32);
    out.extend_from_slice(PREFIX);
    out.extend_from_slice(seed);
    out
}

/// A raw mutual-TLS client that handshakes and Hellos like a
/// real node, then stops reading (by simply never calling
/// read again). Returns the socket, the TLS connection (kept
/// alive so the session stays up), and our peer id.
fn raw_peer_connect(
    victim_addr: &PeerAddress,
    seed: [u8; 32],
) -> (TcpStream, ClientConnection, PeerId) {
    let key = SigningKey::from_bytes(&seed);
    let peer_id = PeerId::from_pubkey(&key.verifying_key().to_bytes());

    let pkcs8 = PrivatePkcs8KeyDer::from(ed25519_pkcs8_der(&seed));
    let key_pair = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, &PKCS_ED25519).unwrap();
    assert_eq!(
        key_pair.public_key_raw(),
        key.verifying_key().to_bytes(),
        "rcgen keypair must match the node key"
    );
    let mut params = CertificateParams::new(vec![]).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, format!("sicash-peer-{}", peer_id.to_hex()));
    let cert = params.self_signed(&key_pair).unwrap();
    let private_key =
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialized_der().to_vec()));

    let config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCert))
        .with_client_auth_cert(vec![cert.der().clone()], private_key)
        .unwrap();
    let mut conn = ClientConnection::new(
        Arc::new(config),
        ServerName::IpAddress("127.0.0.1".parse::<std::net::IpAddr>().unwrap().into()),
    )
    .unwrap();

    let mut sock = TcpStream::connect(&victim_addr.0).unwrap();
    sock.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    sock.set_nodelay(true).ok();

    let deadline = Instant::now() + Duration::from_secs(10);
    while conn.is_handshaking() {
        while conn.wants_write() {
            conn.write_tls(&mut sock).unwrap();
        }
        if !conn.is_handshaking() {
            break;
        }
        match conn.read_tls(&mut sock) {
            Ok(0) => panic!("victim closed during TLS handshake"),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "TLS handshake timed out");
                continue;
            }
            Err(e) => panic!("TLS handshake read: {e}"),
        }
        conn.process_new_packets().unwrap();
        assert!(Instant::now() < deadline, "TLS handshake timed out");
    }
    while conn.wants_write() {
        conn.write_tls(&mut sock).unwrap();
    }

    let listen_addr = PeerAddress("127.0.0.1:9".to_string());
    let (public_key, signature) =
        sign_hello(&key, &peer_id, &listen_addr, PROTOCOL_VERSION, DEV_CHAIN_ID);
    let hello = WireMessage::Hello {
        peer_id,
        listen_addr,
        public_key,
        signature,
        protocol_version: PROTOCOL_VERSION,
        chain_id: DEV_CHAIN_ID,
    };
    let payload = hello.encode();
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    conn.writer().write_all(&frame).unwrap();
    while conn.wants_write() {
        conn.write_tls(&mut sock).unwrap();
    }

    // Read the victim's Hello reply frame, proving the
    // connection is registered. After this, never read again.
    let mut pending: Vec<u8> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if pending.len() >= 4 {
            let len = u32::from_be_bytes(pending[0..4].try_into().unwrap()) as usize;
            if pending.len() >= 4 + len {
                let reply = WireMessage::decode(&pending[4..4 + len]).unwrap();
                assert!(
                    matches!(reply, WireMessage::Hello { .. }),
                    "expected victim Hello reply, got {reply:?}"
                );
                break;
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for victim Hello");
        match conn.read_tls(&mut sock) {
            Ok(0) => panic!("victim closed before Hello reply"),
            Ok(_) => {}
            // Fall through to process + drain: the reply may
            // already sit in the deframer from an earlier read.
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("read victim Hello: {e}"),
        }
        conn.process_new_packets().unwrap();
        let mut buf = [0u8; 8192];
        loop {
            match conn.reader().read(&mut buf) {
                Ok(0) => panic!("victim sent close_notify before Hello reply"),
                Ok(n) => pending.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("decrypt victim Hello: {e}"),
            }
        }
    }

    (sock, conn, peer_id)
}

fn bind_net(seed: u8) -> (TcpNetwork, std::sync::mpsc::Receiver<sicash_networking::Inbound>, PeerAddress, PeerId) {
    let key = SigningKey::from_bytes(&[seed; 32]);
    let id = PeerId::from_pubkey(&key.verifying_key().to_bytes());
    let (net, rx, addr) = TcpNetwork::bind(
        &PeerAddress("127.0.0.1:0".to_string()),
        id,
        &key,
        DEV_CHAIN_ID,
        None,
    )
    .unwrap();
    (net, rx, addr, id)
}

#[test]
fn regression_n4_send_times_out_and_drops_non_reading_peer() {
    let (victim, victim_rx, victim_addr, _victim_id) = bind_net(0xA1);
    let victim = Arc::new(victim);

    let (_attacker_sock, _attacker_conn, attacker_id) =
        raw_peer_connect(&victim_addr, [0xB2; 32]);
    let inbound = victim_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("victim never delivered attacker Hello");
    assert_eq!(inbound.from, attacker_id);
    assert!(victim.is_connected(&attacker_id));

    // One ~64 KiB message per send; 4096 sends ≈ 256 MiB —
    // far more than socket buffers absorb for a peer that
    // never reads.
    let big_peers = WireMessage::Peers {
        addrs: (0..64)
            .map(|_| PeerAddress(format!("{}.invalid:9333", "a".repeat(980))))
            .collect(),
    };
    let encoded_len = big_peers.encode().len();
    assert!(
        encoded_len > 60_000 && encoded_len < 65_536,
        "test message must be ~64 KiB, got {encoded_len}"
    );

    const SENDS: usize = 4096;
    let progress = Arc::new(AtomicUsize::new(0));
    let (done_tx, done_rx) = mpsc::channel::<(usize, Option<String>)>();
    {
        let victim = Arc::clone(&victim);
        let progress = Arc::clone(&progress);
        std::thread::spawn(move || {
            let mut err = None;
            for _ in 0..SENDS {
                match victim.send(&attacker_id, &big_peers) {
                    Ok(()) => {
                        progress.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(e) => {
                        err = Some(e.to_string());
                        break;
                    }
                }
            }
            let _ = done_tx.send((progress.load(Ordering::SeqCst), err));
        });
    }

    // Fixed behaviour: the blocked write times out
    // (WRITE_TIMEOUT) and the send fails, so the loop
    // finishes with an error well inside this window. On
    // the pre-fix code this recv timed out with the sender
    // still blocked in `write_tls`.
    let budget = WRITE_TIMEOUT + Duration::from_secs(20);
    let (done, err) = done_rx
        .recv_timeout(budget)
        .expect("send loop still blocked after the write timeout — N4 not fixed");
    eprintln!(
        "N4 fixed: send loop errored after {done}/{SENDS} sends: {err:?}"
    );
    assert!(err.is_some(), "sender must error on a non-reading peer");
    assert!(done < SENDS, "sender cannot complete all sends to a non-reading peer");
    // The failed send drops the peer.
    let deadline = Instant::now() + Duration::from_secs(10);
    while victim.is_connected(&attacker_id) {
        assert!(Instant::now() < deadline, "non-reading peer was not dropped");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn regression_large_frame_over_64kib_delivered_intact() {
    // A frame several times rustls's 64 KiB sendable-buffer
    // limit must arrive whole. Pre-fix, `TlsPeer::send`
    // queued only the first chunk and the receiver waited
    // forever for the rest of the frame.
    let (net_a, _rx_a, _addr_a, _id_a) = bind_net(0xA1);
    let (_net_b, rx_b, addr_b, id_b) = bind_net(0xB2);
    assert_eq!(net_a.dial(&addr_b).unwrap(), id_b);
    let _hello = rx_b.recv_timeout(Duration::from_secs(10)).unwrap();

    let addrs: Vec<PeerAddress> = (0..256)
        .map(|i| PeerAddress(format!("{i}.invalid:9333", )))
        .collect();
    // Pad each address to ~990 bytes so the frame is ~250 KiB.
    let addrs: Vec<PeerAddress> = addrs
        .into_iter()
        .map(|a| PeerAddress(format!("{}{}", "a".repeat(980), a.0)))
        .collect();
    let msg = WireMessage::Peers { addrs: addrs.clone() };
    let encoded_len = msg.encode().len();
    assert!(
        encoded_len > 200_000,
        "test frame must exceed the 64 KiB buffer limit several times over, got {encoded_len}"
    );
    net_a.send(&id_b, &msg).unwrap();
    let got = rx_b
        .recv_timeout(Duration::from_secs(15))
        .expect("large frame never arrived intact (truncated at 64 KiB?)");
    match got.msg {
        WireMessage::Peers { addrs: received } => {
            assert_eq!(received, addrs, "large frame must arrive byte-identical");
        }
        other => panic!("expected Peers, got {other:?}"),
    }
}

#[test]
fn regression_n2_second_hello_drops_connection() {
    // Transport half of N2: after the handshake Hello, any
    // further Hello on the connection is dropped with the
    // connection — never forwarded to the node.
    let (net_a, _rx_a, _addr_a, id_a) = bind_net(0xA1);
    let (net_b, rx_b, addr_b, id_b) = bind_net(0xB2);
    assert_eq!(net_a.dial(&addr_b).unwrap(), id_b);
    let hello = rx_b.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(hello.from, id_a);
    assert!(matches!(hello.msg, WireMessage::Hello { .. }));

    // Attacker (A) sends a second Hello claiming a third
    // peer's id, with a garbage signature — the N2 shape.
    let victim_id = PeerId([0x77; 32]);
    net_a
        .send(
            &id_b,
            &WireMessage::Hello {
                peer_id: victim_id,
                listen_addr: PeerAddress("127.0.0.1:9".to_string()),
                public_key: [0u8; 32],
                signature: [0u8; 64],
                protocol_version: PROTOCOL_VERSION,
                chain_id: DEV_CHAIN_ID,
            },
        )
        .unwrap();

    // B must drop the connection and must never deliver
    // the forged Hello to its inbox.
    let deadline = Instant::now() + Duration::from_secs(10);
    while net_b.is_connected(&id_a) {
        assert!(
            Instant::now() < deadline,
            "second Hello did not drop the connection — N2 not fixed"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // Drain whatever arrived: no Hello claiming the victim.
    while let Ok(inb) = rx_b.try_recv() {
        if let WireMessage::Hello { peer_id, .. } = inb.msg {
            assert_ne!(peer_id, victim_id, "forged Hello was forwarded");
        }
    }
}

#[test]
fn regression_n3_peer_connection_cap() {
    // At most MAX_PEERS simultaneous connections; the next
    // dial is refused with the limit named.
    let (victim, _rx_v, victim_addr, _id_v) = bind_net(0xA1);
    let mut peers = Vec::new();
    for i in 0..MAX_PEERS {
        let seed = (i % 250 + 1) as u8;
        // Distinct keys: vary two seed bytes by index.
        let mut seed_bytes = [seed; 32];
        seed_bytes[0] = (i & 0xFF) as u8;
        seed_bytes[1] = ((i >> 8) & 0xFF) as u8;
        seed_bytes[2] = 0x5A;
        let key = SigningKey::from_bytes(&seed_bytes);
        let id = PeerId::from_pubkey(&key.verifying_key().to_bytes());
        let (net, _rx, _addr) = TcpNetwork::bind(
            &PeerAddress("127.0.0.1:0".to_string()),
            id,
            &key,
            DEV_CHAIN_ID,
            None,
        )
        .unwrap();
        net.dial(&victim_addr)
            .unwrap_or_else(|e| panic!("dial {i} within cap must succeed: {e}"));
        peers.push(net);
    }
    // Registrations land on the victim's accept threads;
    // poll for the full count.
    let deadline = Instant::now() + Duration::from_secs(30);
    while victim.connected_peers().len() < MAX_PEERS {
        assert!(
            Instant::now() < deadline,
            "victim registered only {} of {MAX_PEERS} peers",
            victim.connected_peers().len()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // One more distinct peer: refused, reason named.
    let (extra, _rx_e, _addr_e, _id_e) = bind_net(0xE9);
    let err = extra.dial(&victim_addr).unwrap_err();
    assert!(
        err.to_string().contains("peer connection limit"),
        "over-cap dial must name the limit, got: {err}"
    );
    assert_eq!(victim.connected_peers().len(), MAX_PEERS);
    drop(peers);
}
