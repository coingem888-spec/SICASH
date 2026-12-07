//! Signing, separated from the agent that asks for signatures
//! (Phase 6, ADR-034; master plan §2.6 and §4 Phase 6).
//!
//! The rule is: **the agent loop never holds key bytes.** It
//! holds a `Signer` handle and asks it to sign a payload; the
//! handle returns a signature. Two implementations exist:
//!
//! - [`LocalSigner`]: the key is loaded from a file into the
//!   node's process memory. This is the testnet default: simple,
//!   and the key file is mode 0600. It does NOT isolate the key
//!   from a compromised node process — that is what the external
//!   signer is for, and the difference is stated in the docs,
//!   not hidden.
//! - [`UnixSocketSigner`]: the client side of an external signer.
//!   The key lives in a separate process
//!   (`sicash-node signer`), which listens on a Unix socket and
//!   signs payloads on request. The agent loop and the node never
//!   see the key bytes at all. This is the mode that satisfies
//!   test T16 (a compromised task agent cannot obtain wallet /
//!   validator keys): the worst a compromised agent can do is ask
//!   the signer to sign transactions — which is exactly the
//!   authority the operator granted it, bounded by its
//!   permissions — and it cannot exfiltrate the key.
//!
//! The wire protocol between client and server is deliberately
//! tiny: request = `u32` big-endian length + payload (at most
//! 64 KiB); response = `u32` big-endian length + 64-byte
//! signature. The server signs whatever payload it is given —
//! the trust boundary is the socket file itself (mode 0600,
//! same-user only) and the fact that only the local operator can
//! connect to it. An external signer that signs arbitrary
//! payloads is only safe because the only client is the local
//! node/agent the operator runs; it must never be exposed on a
//! network socket.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use ed25519_dalek::Signer as _;
use ed25519_dalek::SigningKey;

use crate::keys::KeyError;

/// Maximum signing payload: a signed-transaction payload is a
/// few KiB at most (memo 256 + evidence 1024 + fixed fields).
pub const MAX_SIGN_PAYLOAD_BYTES: usize = 64 * 1024;

/// Signing failures.
#[derive(Debug)]
pub enum SignerError {
    /// The key file could not be read.
    Key(KeyError),
    /// Transport failure talking to the external signer.
    Io(std::io::Error),
    /// The external signer answered with something that is not
    /// a 64-byte signature.
    Protocol(String),
}

impl std::fmt::Display for SignerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignerError::Key(e) => write!(f, "signer key: {e}"),
            SignerError::Io(e) => write!(f, "signer I/O: {e}"),
            SignerError::Protocol(m) => write!(f, "signer protocol: {m}"),
        }
    }
}

impl std::error::Error for SignerError {}

impl From<KeyError> for SignerError {
    fn from(e: KeyError) -> Self {
        SignerError::Key(e)
    }
}

impl From<std::io::Error> for SignerError {
    fn from(e: std::io::Error) -> Self {
        SignerError::Io(e)
    }
}

/// Something that can sign a payload and report its public key.
/// The caller never sees key bytes through this trait.
pub trait Signer: Send {
    /// Sign `payload`, returning the 64-byte Ed25519 signature.
    fn sign(&self, payload: &[u8]) -> Result<[u8; 64], SignerError>;
    /// The public key this signer signs with.
    fn public_key(&self) -> [u8; 32];
}

/// A signer that holds the key in this process's memory.
pub struct LocalSigner {
    signing: SigningKey,
}

impl LocalSigner {
    /// Load the key from a secret-key file (hex, 32 bytes).
    pub fn load(path: &Path) -> Result<Self, SignerError> {
        let seed = crate::keys::read_secret_key(path)?;
        Ok(Self {
            signing: SigningKey::from_bytes(&seed),
        })
    }

    /// Build from a seed directly (tests only).
    #[cfg(test)]
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(&seed),
        }
    }
}

impl Signer for LocalSigner {
    fn sign(&self, payload: &[u8]) -> Result<[u8; 64], SignerError> {
        if payload.len() > MAX_SIGN_PAYLOAD_BYTES {
            return Err(SignerError::Protocol(format!(
                "payload {} bytes exceeds the {MAX_SIGN_PAYLOAD_BYTES} limit",
                payload.len()
            )));
        }
        Ok(self.signing.sign(payload).to_bytes())
    }

    fn public_key(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }
}

/// Client side of an external signer: connects to the signer's
/// Unix socket per request, sends the payload, reads the
/// signature back.
pub struct UnixSocketSigner {
    socket_path: PathBuf,
}

impl UnixSocketSigner {
    /// Point at a signer socket. No connection is made yet.
    pub fn new(socket_path: PathBuf) -> Self {
        Self { socket_path }
    }

    /// Check the signer is reachable: connect and close without
    /// sending anything. Used at startup so a missing signer
    /// fails loudly instead of on the first signing attempt.
    pub fn ping(&self) -> Result<(), SignerError> {
        let _stream = UnixStream::connect(&self.socket_path)?;
        Ok(())
    }

    /// Ask the external signer to sign `payload`.
    pub fn sign(&self, payload: &[u8]) -> Result<[u8; 64], SignerError> {
        if payload.len() > MAX_SIGN_PAYLOAD_BYTES {
            return Err(SignerError::Protocol(format!(
                "payload {} bytes exceeds the {MAX_SIGN_PAYLOAD_BYTES} limit",
                payload.len()
            )));
        }
        let mut stream = UnixStream::connect(&self.socket_path)?;
        stream.write_all(&(payload.len() as u32).to_be_bytes())?;
        stream.write_all(payload)?;
        stream.flush()?;
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf)?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len != 64 {
            return Err(SignerError::Protocol(format!(
                "signer returned {len} bytes, expected a 64-byte signature"
            )));
        }
        let mut sig = [0u8; 64];
        stream.read_exact(&mut sig)?;
        Ok(sig)
    }
}

/// A Unix-socket signer bundled with the public key it signs
/// with (read from the `.pub` file at startup). The key bytes
/// themselves are never in this process.
pub struct KeyedUnixSocketSigner {
    inner: UnixSocketSigner,
    public_key: [u8; 32],
}

impl KeyedUnixSocketSigner {
    /// Build from a socket path and the signer's public key
    /// (32 bytes, from the `.pub` file).
    pub fn new(socket_path: PathBuf, public_key: [u8; 32]) -> Self {
        Self {
            inner: UnixSocketSigner::new(socket_path),
            public_key,
        }
    }

    /// Check the signer is reachable (see
    /// [`UnixSocketSigner::ping`]).
    pub fn ping(&self) -> Result<(), SignerError> {
        self.inner.ping()
    }
}

impl Signer for KeyedUnixSocketSigner {
    fn sign(&self, payload: &[u8]) -> Result<[u8; 64], SignerError> {
        self.inner.sign(payload)
    }

    fn public_key(&self) -> [u8; 32] {
        self.public_key
    }
}

/// Run the external signer server: load the key from `key_path`
/// and serve signing requests on the Unix socket at
/// `socket_path` until the process is killed. One thread per
/// connection; the key never leaves this process.
///
/// Fails if the socket path already exists (refusing to replace
/// a possibly live server's socket) or the key cannot be read.
pub fn run_signer_server(key_path: &Path, socket_path: &Path) -> Result<(), SignerError> {
    if socket_path.exists() {
        return Err(SignerError::Protocol(format!(
            "socket {} already exists; refusing to replace it (remove it first if no signer is running)",
            socket_path.display()
        )));
    }
    let seed = crate::keys::read_secret_key(key_path)?;
    let signing = SigningKey::from_bytes(&seed);
    let listener = UnixListener::bind(socket_path)?;
    // The socket is the trust boundary: only the owner may
    // connect to it.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    eprintln!(
        "signer listening on {} (key file: {})",
        socket_path.display(),
        key_path.display()
    );
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let signing = signing.clone();
                std::thread::Builder::new()
                    .name("sicash-signer-conn".to_string())
                    .spawn(move || {
                        if let Err(e) = serve_one_connection(stream, &signing) {
                            eprintln!("signer connection error: {e}");
                        }
                    })
                    .map_err(SignerError::Io)?;
            }
            Err(e) => {
                eprintln!("signer accept error: {e}");
            }
        }
    }
    Ok(())
}

fn serve_one_connection(mut stream: UnixStream, signing: &SigningKey) -> Result<(), SignerError> {
    let mut len_buf = [0u8; 4];
    // EOF with no bytes is a ping (connect + close): ignore it
    // silently instead of logging an error.
    match stream.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
        Err(e) => return Err(SignerError::Io(e)),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_SIGN_PAYLOAD_BYTES {
        return Err(SignerError::Protocol(format!(
            "signing request {len} bytes exceeds the {MAX_SIGN_PAYLOAD_BYTES} limit"
        )));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    let sig = signing.sign(&payload).to_bytes();
    stream.write_all(&64u32.to_be_bytes())?;
    stream.write_all(&sig)?;
    stream.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::Verifier;

    fn tmpdir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sicash-test-signer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn local_signer_signs_and_verifies() {
        let signer = LocalSigner::from_seed([0x42; 32]);
        let payload = b"sicash-tx-v1-test-payload";
        let sig = signer.sign(payload).unwrap();
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&signer.public_key()).unwrap();
        assert!(vk
            .verify(payload, &ed25519_dalek::Signature::from_bytes(&sig))
            .is_ok());
        // A different payload does not verify with this signature.
        assert!(vk
            .verify(b"other", &ed25519_dalek::Signature::from_bytes(&sig))
            .is_err());
    }

    #[test]
    fn local_signer_rejects_oversize_payload() {
        let signer = LocalSigner::from_seed([0x42; 32]);
        let big = vec![0u8; MAX_SIGN_PAYLOAD_BYTES + 1];
        assert!(signer.sign(&big).is_err());
    }

    #[test]
    fn unix_socket_signer_roundtrip() {
        let dir = tmpdir("roundtrip");
        let key_path = dir.join("agent_key");
        let kp = crate::keys::generate_keypair().unwrap();
        crate::keys::write_secret_key(&key_path, &kp.secret_seed).unwrap();
        let socket_path = dir.join("signer.sock");
        // Start the server in a background thread.
        let server_key = key_path.clone();
        let server_sock = socket_path.clone();
        let handle = std::thread::Builder::new()
            .name("sicash-test-signer-server".to_string())
            .spawn(move || run_signer_server(&server_key, &server_sock))
            .unwrap();
        // Wait for the server to accept connections. Polling only
        // for the socket file is not enough: the file appears at
        // bind, but under parallel load the server thread may not
        // be accepting yet, and a connect in that window is
        // refused (flaky failure seen 2026-11-28 in a full-suite
        // run: ConnectionRefused). Retry the connect itself.
        let signer = KeyedUnixSocketSigner::new(socket_path.clone(), kp.public_key);
        let mut last_err = None;
        for _ in 0..50 {
            match signer.ping() {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => last_err = Some(e),
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if let Some(e) = last_err {
            panic!("signer socket never became reachable: {e}");
        }
        let payload = b"sign-me-please";
        let sig = signer.sign(payload).unwrap();
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&kp.public_key).unwrap();
        assert!(vk
            .verify(payload, &ed25519_dalek::Signature::from_bytes(&sig))
            .is_ok());
        assert_eq!(signer.public_key(), kp.public_key);
        // The server thread runs forever (it only ends when the
        // process dies); detach it — the test process exits and
        // the socket file is cleaned with the temp dir.
        drop(handle);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signer_server_refuses_existing_socket() {
        let dir = tmpdir("exists");
        let key_path = dir.join("agent_key");
        let kp = crate::keys::generate_keypair().unwrap();
        crate::keys::write_secret_key(&key_path, &kp.secret_seed).unwrap();
        let socket_path = dir.join("signer.sock");
        std::fs::write(&socket_path, b"stale").unwrap();
        assert!(run_signer_server(&key_path, &socket_path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
