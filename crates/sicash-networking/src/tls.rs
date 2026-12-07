//! TLS transport encryption (Phase 10, Q-17, ADR-049).
//!
//! The P2P transport is mutual TLS over the same `std::net::TcpStream`
//! sockets as Phase 3 (ADR-017): no async runtime, no new framing.
//! The only change is that every byte of the length-prefixed wire
//! protocol now travels inside a TLS session.
//!
//! Identity and binding (the load-bearing rule):
//! - The TLS certificate is a **self-signed Ed25519 certificate whose
//!   key is the node's own signing key** — the same key that signs
//!   Hellos (ADR-043) and derives the PeerId (ADR-016). There is no
//!   separate TLS keypair and no certificate file: the certificate is
//!   re-generated in memory at `bind` time from the node key, so it
//!   can never drift out of sync with the identity. Rotation is the
//!   same as identity rotation: a new node key is a new PeerId.
//! - There is **no certificate authority and no trust store**. Each
//!   side's verifier accepts a peer certificate only if it is a
//!   well-formed, self-signed Ed25519 certificate (its signature
//!   verifies over its own TBS bytes under its own public key).
//!   That alone authenticates nothing — a self-signed cert is a
//!   claim, not a proof — so the handshake then **binds the TLS
//!   certificate to the signed Hello**: the public key in the peer's
//!   certificate must equal the public key in its Hello, and the
//!   Hello signature must verify under that key. An attacker can
//!   present any self-signed cert it likes, but the TLS handshake
//!   proves possession of the cert's private key
//!   (`CertificateVerify`), and the Hello proves possession of the
//!   claimed PeerId's key; the two proofs only line up for the true
//!   holder of the PeerId. A mismatch on either side ends the
//!   handshake with no connection.
//! - **No plaintext fallback.** A peer that does not speak TLS
//!   cannot complete the TLS handshake and is dropped. Old
//!   plain-TCP nodes cannot connect to a TLS node and vice versa —
//!   a deliberate wire break (ADR-049).
//!
//! Verification deliberately uses `ed25519-dalek` (already a direct
//! dependency), not a second X.509 stack: the certificate checks
//! need only two Ed25519 verifications (self-signature, handshake
//! signature) over bytes extracted by the minimal DER reader below.
//! The DER reader parses exactly the fixed shape rcgen emits for an
//! Ed25519 self-signed certificate; anything else is rejected.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ed25519_dalek::{Signature, SigningKey, Verifier, VerifyingKey};
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ED25519};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, Error as RustlsError,
    IoState, ServerConfig, ServerConnection, SignatureScheme,
};

use crate::PeerId;

/// How long the read side of a TLS connection may block inside one
/// `read_tls` call. The reader thread holds the connection lock
/// during the call, so this bounds how long a `send` can wait for
/// the lock (worst-case send latency ≈ this value). 100 ms is
/// negligible against gossip intervals and keeps idle wakeups at
/// ~10/s per connection.
pub const TLS_READ_TIMEOUT: Duration = Duration::from_millis(100);

/// A self-signed certificate plus its private key, both derived
/// from one node signing key. The key is stored as PKCS#8 DER
/// bytes (`PrivateKeyDer` itself is not `Clone`); configs rebuild
/// it with `PrivateKeyDer::Pkcs8` on demand.
#[derive(Clone, Debug)]
pub struct CertifiedKey {
    pub cert: CertificateDer<'static>,
    pub key: Vec<u8>,
}

/// PKCS#8 DER for an Ed25519 private key from its 32-byte seed:
///
/// ```text
/// 30 2E 02 01 00 30 05 06 03 2B 65 70 04 22 04 20 || seed
/// ```
/// (SEQUENCE { INTEGER 0, SEQUENCE { OID 1.3.101.112 },
/// OCTET STRING { OCTET STRING seed } }.) Fixed prefix, so the
/// encoding is constructed, not parsed — and the round-trip is
/// checked by `certified_key_for` (rcgen's public key must equal
/// the node key).
pub fn ed25519_pkcs8_der(seed: &[u8; 32]) -> Vec<u8> {
    const PREFIX: &[u8] = &[
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let mut out = Vec::with_capacity(PREFIX.len() + 32);
    out.extend_from_slice(PREFIX);
    out.extend_from_slice(seed);
    out
}

/// Build the node's self-signed TLS certificate from its signing
/// key. The certificate's subject public key is the node key, so
/// the certificate *is* the PeerId in X.509 form; the CommonName
/// carries the PeerId hex for human debugging only and is never
/// trusted for identity.
///
/// Validity uses rcgen's defaults (1975–4096): the certificate is
/// re-generated at every start and never persisted, so expiry
/// cannot bite, and no clock check is needed in the verifier.
pub fn certified_key_for(
    signing_key: &SigningKey,
    peer_id: &PeerId,
) -> Result<CertifiedKey, String> {
    let pkcs8 = PrivatePkcs8KeyDer::from(ed25519_pkcs8_der(&signing_key.to_bytes()));
    let key_pair = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, &PKCS_ED25519)
        .map_err(|e| format!("TLS key from node key: {e:?}"))?;
    if key_pair.public_key_raw() != signing_key.verifying_key().to_bytes() {
        return Err("rcgen keypair does not match node key".to_string());
    }
    let mut params =
        CertificateParams::new(vec![]).map_err(|e| format!("TLS cert params: {e:?}"))?;
    params.distinguished_name.push(
        DnType::CommonName,
        format!("sicash-peer-{}", peer_id.to_hex()),
    );
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("TLS self-signed cert: {e:?}"))?;
    Ok(CertifiedKey {
        cert: cert.der().clone(),
        key: key_pair.serialized_der().to_vec(),
    })
}

/// The stored PKCS#8 DER bytes as a `PrivateKeyDer`.
fn private_key(certified: &CertifiedKey) -> PrivateKeyDer<'static> {
    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certified.key.clone()))
}

/// Server (listener) TLS config: require a client certificate,
/// verified by [`PeerClientCertVerifier`].
pub fn server_config(certified: &CertifiedKey) -> Result<Arc<ServerConfig>, String> {
    ServerConfig::builder()
        .with_client_cert_verifier(Arc::new(PeerClientCertVerifier))
        .with_single_cert(vec![certified.cert.clone()], private_key(certified))
        .map(Arc::new)
        .map_err(|e| format!("TLS server config: {e}"))
}

/// Client (dialer) TLS config: verify the server certificate with
/// [`PeerServerCertVerifier`], and present our own certificate.
pub fn client_config(certified: &CertifiedKey) -> Result<Arc<ClientConfig>, String> {
    ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PeerServerCertVerifier))
        .with_client_auth_cert(vec![certified.cert.clone()], private_key(certified))
        .map(Arc::new)
        .map_err(|e| format!("TLS client config: {e}"))
}

// ---------------------------------------------------------------------
// Minimal DER reader (fixed shape only)
// ---------------------------------------------------------------------

/// Read one DER TLV at `off`. Returns (tag, content range, total
/// range). Only definite-form lengths are accepted.
fn read_tlv(der: &[u8], off: usize) -> Result<(u8, Range<usize>, Range<usize>), String> {
    let start = off;
    if off >= der.len() {
        return Err("unexpected end of certificate".to_string());
    }
    let tag = der[off];
    let mut pos = off + 1;
    if pos >= der.len() {
        return Err("truncated DER length".to_string());
    }
    let len_byte = der[pos];
    pos += 1;
    let content_len = if len_byte & 0x80 == 0 {
        len_byte as usize
    } else {
        let n = (len_byte & 0x7f) as usize;
        if n == 0 || n > 4 || pos + n > der.len() {
            return Err("bad DER length".to_string());
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | der[pos + i] as usize;
        }
        pos += n;
        len
    };
    if pos + content_len > der.len() {
        return Err("DER value overruns certificate".to_string());
    }
    Ok((tag, pos..pos + content_len, start..pos + content_len))
}

/// The immediate children of a SEQUENCE's content range.
fn children(
    der: &[u8],
    content: Range<usize>,
) -> Result<Vec<(u8, Range<usize>, Range<usize>)>, String> {
    let mut out = Vec::new();
    let mut pos = content.start;
    while pos < content.end {
        let (tag, content_range, total_range) = read_tlv(der, pos)?;
        if total_range.end > content.end {
            return Err("DER child overruns parent".to_string());
        }
        let end = total_range.end;
        out.push((tag, content_range, total_range));
        pos = end;
    }
    if pos != content.end {
        return Err("DER children do not fill parent".to_string());
    }
    Ok(out)
}

/// The Ed25519 OID (1.3.101.112) as DER content bytes.
const ED25519_OID: &[u8] = &[0x2b, 0x65, 0x70];

/// Check that an AlgorithmIdentifier SEQUENCE's first child is the
/// Ed25519 OID.
fn check_ed25519_alg(der: &[u8], alg_content: &Range<usize>) -> Result<(), String> {
    let kids = children(der, alg_content.clone())?;
    let Some((tag, oid_content, _)) = kids.first() else {
        return Err("empty signature algorithm".to_string());
    };
    if *tag != 0x06 || &der[oid_content.clone()] != ED25519_OID {
        return Err("certificate algorithm is not Ed25519".to_string());
    }
    Ok(())
}

/// Extract the Ed25519 public key (32 bytes) from a certificate's
/// subjectPublicKeyInfo. The certificate must have the shape rcgen
/// emits: `Certificate { tbsCertificate, signatureAlgorithm,
/// signatureValue }`, `tbsCertificate` starting with an optional
/// `[0] version`, then serial, signature, issuer, validity,
/// subject, subjectPublicKeyInfo.
pub fn extract_ed25519_pubkey(cert_der: &[u8]) -> Result<[u8; 32], String> {
    let (tag, top_content, _) = read_tlv(cert_der, 0)?;
    if tag != 0x30 {
        return Err("certificate is not a SEQUENCE".to_string());
    }
    let kids = children(cert_der, top_content)?;
    let tbs = kids
        .first()
        .filter(|(t, _, _)| *t == 0x30)
        .ok_or("certificate has no tbsCertificate")?;
    let tbs_kids = children(cert_der, tbs.1.clone())?;
    let mut idx = 0;
    if tbs_kids.first().map(|(t, _, _)| *t) == Some(0xa0) {
        idx = 1; // Explicit [0] version.
    }
    // serial, signature, issuer, validity, subject, then SPKI.
    let spki_pos = idx + 5;
    let Some((spki_tag, spki_content, _)) = tbs_kids.get(spki_pos) else {
        return Err("certificate has no subjectPublicKeyInfo".to_string());
    };
    if *spki_tag != 0x30 {
        return Err("subjectPublicKeyInfo is not a SEQUENCE".to_string());
    }
    let spki_kids = children(cert_der, spki_content.clone())?;
    if spki_kids.len() != 2 {
        return Err("subjectPublicKeyInfo is not (algorithm, key)".to_string());
    }
    check_ed25519_alg(cert_der, &spki_kids[0].1)?;
    let (key_tag, key_content, _) = &spki_kids[1];
    if *key_tag != 0x03 {
        return Err("subject public key is not a BIT STRING".to_string());
    }
    let bits = &cert_der[key_content.clone()];
    if bits.len() != 33 || bits[0] != 0 {
        return Err("Ed25519 public key is not 32 bytes".to_string());
    }
    Ok(bits[1..33].try_into().unwrap())
}

/// Verify that a certificate is self-signed with Ed25519 and
/// return its public key: the outer signatureAlgorithm must be
/// Ed25519, and the signatureValue must verify over the raw TBS
/// bytes under the public key in the certificate. A forged cert
/// that copies a victim's public key fails here — the forger
/// cannot sign the TBS bytes without the victim's private key —
/// and a cert whose key was tampered with fails the same way.
pub fn verify_cert_self_signed(cert_der: &[u8]) -> Result<[u8; 32], String> {
    let (tag, top_content, _) = read_tlv(cert_der, 0)?;
    if tag != 0x30 {
        return Err("certificate is not a SEQUENCE".to_string());
    }
    let kids = children(cert_der, top_content)?;
    if kids.len() != 3 {
        return Err("certificate is not (tbs, algorithm, signature)".to_string());
    }
    let (_, _, tbs_total) = &kids[0];
    let (alg_tag, alg_content, _) = &kids[1];
    if *alg_tag != 0x30 {
        return Err("signature algorithm is not a SEQUENCE".to_string());
    }
    check_ed25519_alg(cert_der, alg_content)?;
    let (sig_tag, sig_content, _) = &kids[2];
    if *sig_tag != 0x03 {
        return Err("certificate signature is not a BIT STRING".to_string());
    }
    let sig_bytes = &cert_der[sig_content.clone()];
    if sig_bytes.len() != 65 || sig_bytes[0] != 0 {
        return Err("certificate signature is not 64 bytes".to_string());
    }
    let pubkey = extract_ed25519_pubkey(cert_der)?;
    let key = VerifyingKey::from_bytes(&pubkey)
        .map_err(|e| format!("certificate public key is not a valid Ed25519 point: {e}"))?;
    let sig = Signature::from_bytes(sig_bytes[1..65].try_into().unwrap());
    key.verify(&cert_der[tbs_total.clone()], &sig)
        .map_err(|_| "certificate self-signature does not verify".to_string())?;
    Ok(pubkey)
}

/// True when `cert_der` is a well-formed self-signed Ed25519
/// certificate whose public key equals `expected`. False on any
/// parse or verification failure — never panics on peer input.
pub fn cert_pubkey_matches(cert_der: &[u8], expected: &[u8; 32]) -> bool {
    match verify_cert_self_signed(cert_der) {
        Ok(pubkey) => &pubkey == expected,
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------
// Certificate verifiers (mTLS with self-signed peer certs)
// ---------------------------------------------------------------------

/// Shared certificate check for both directions: exactly one
/// certificate, no intermediates, and it must be a well-formed
/// self-signed Ed25519 certificate. The server name is ignored —
/// there is no DNS identity here; the PeerId binding happens at
/// the Hello layer (see the module docs). Expiry is not checked:
/// certificates are re-generated at every start and never
/// persisted, so a stale certificate cannot occur.
fn verify_peer_cert(
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> Result<(), RustlsError> {
    if !intermediates.is_empty() {
        return Err(RustlsError::InvalidCertificate(
            rustls::CertificateError::BadEncoding,
        ));
    }
    verify_cert_self_signed(end_entity)
        .map_err(|_| RustlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
    Ok(())
}

/// Shared handshake-signature check: the signature must be
/// Ed25519 under the public key in the presented certificate.
fn verify_handshake_signature(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, RustlsError> {
    if dss.scheme != SignatureScheme::ED25519 {
        return Err(RustlsError::InvalidCertificate(
            rustls::CertificateError::BadSignature,
        ));
    }
    let pubkey = extract_ed25519_pubkey(cert)
        .map_err(|_| RustlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
    let sig_bytes: &[u8; 64] = dss
        .signature()
        .try_into()
        .map_err(|_| RustlsError::InvalidCertificate(rustls::CertificateError::BadSignature))?;
    let key = VerifyingKey::from_bytes(&pubkey)
        .map_err(|_| RustlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
    key.verify(message, &Signature::from_bytes(sig_bytes))
        .map_err(|_| RustlsError::InvalidCertificate(rustls::CertificateError::BadSignature))?;
    Ok(HandshakeSignatureValid::assertion())
}

/// Verifier for the dialer side: the listener's certificate.
#[derive(Debug)]
pub struct PeerServerCertVerifier;

impl ServerCertVerifier for PeerServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        verify_peer_cert(end_entity, intermediates)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_handshake_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_handshake_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// Verifier for the listener side: the dialer's certificate.
/// Client authentication is mandatory — a peer that presents no
/// certificate never completes the handshake.
#[derive(Debug)]
pub struct PeerClientCertVerifier;

impl ClientCertVerifier for PeerClientCertVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, RustlsError> {
        verify_peer_cert(end_entity, intermediates)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_handshake_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_handshake_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

// ---------------------------------------------------------------------
// Connection wrapper + handshake pump
// ---------------------------------------------------------------------

/// One side of a TLS connection. The two variants share the
/// `ConnectionCommon` API through `Deref`, but the enum keeps the
/// transport code free of generics.
pub enum TlsConnection {
    Client(ClientConnection),
    Server(ServerConnection),
}

impl TlsConnection {
    pub fn read_tls(&mut self, rd: &mut dyn Read) -> std::io::Result<usize> {
        match self {
            TlsConnection::Client(c) => c.read_tls(rd),
            TlsConnection::Server(s) => s.read_tls(rd),
        }
    }

    pub fn write_tls(&mut self, wr: &mut dyn Write) -> std::io::Result<usize> {
        match self {
            TlsConnection::Client(c) => c.write_tls(wr),
            TlsConnection::Server(s) => s.write_tls(wr),
        }
    }

    pub fn process_new_packets(&mut self) -> Result<IoState, RustlsError> {
        match self {
            TlsConnection::Client(c) => c.process_new_packets(),
            TlsConnection::Server(s) => s.process_new_packets(),
        }
    }

    /// Read decrypted plaintext already buffered in the
    /// connection. Returns `Err(WouldBlock)` when no plaintext is
    /// buffered (it never blocks on the socket) and `Ok(0)` on a
    /// clean `close_notify`.
    pub fn read_plaintext(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            TlsConnection::Client(c) => c.reader().read(buf),
            TlsConnection::Server(s) => s.reader().read(buf),
        }
    }

    /// Queue plaintext for encryption. Bytes leave the socket
    /// only when `write_tls` runs.
    pub fn write_plaintext(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            TlsConnection::Client(c) => c.writer().write(buf),
            TlsConnection::Server(s) => s.writer().write(buf),
        }
    }

    pub fn is_handshaking(&self) -> bool {
        match self {
            TlsConnection::Client(c) => c.is_handshaking(),
            TlsConnection::Server(s) => s.is_handshaking(),
        }
    }

    pub fn wants_write(&self) -> bool {
        match self {
            TlsConnection::Client(c) => c.wants_write(),
            TlsConnection::Server(s) => s.wants_write(),
        }
    }

    /// The peer's end-entity certificate, if it presented one.
    pub fn peer_certificate_der(&self) -> Option<CertificateDer<'static>> {
        let certs = match self {
            TlsConnection::Client(c) => c.peer_certificates(),
            TlsConnection::Server(s) => s.peer_certificates(),
        }?;
        certs.first().cloned()
    }
}

/// Drive a TLS handshake to completion on an already-connected
/// socket. `read_sock` must have a read timeout set (the caller
/// uses `HELLO_TIMEOUT`); the deadline bounds the whole exchange.
/// Returns an error on close, timeout, or any rustls failure —
/// the caller drops the socket.
pub fn complete_handshake(
    conn: &mut TlsConnection,
    read_sock: &mut TcpStream,
    write_sock: &mut TcpStream,
    deadline: Instant,
) -> Result<(), String> {
    while conn.is_handshaking() {
        if conn.wants_write() {
            conn.write_tls(write_sock)
                .map_err(|e| format!("TLS handshake write: {e}"))?;
        }
        if !conn.is_handshaking() {
            break;
        }
        match conn.read_tls(read_sock) {
            Ok(0) => return Err("connection closed during TLS handshake".to_string()),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err("TLS handshake timed out".to_string());
                }
                continue;
            }
            Err(e) => return Err(format!("TLS handshake read: {e}")),
        }
        conn.process_new_packets()
            .map_err(|e| format!("TLS handshake: {e}"))?;
        if Instant::now() >= deadline {
            return Err("TLS handshake timed out".to_string());
        }
    }
    // Flush any final flight (e.g. the server's session ticket).
    while conn.wants_write() {
        conn.write_tls(write_sock)
            .map_err(|e| format!("TLS handshake write: {e}"))?;
    }
    Ok(())
}
