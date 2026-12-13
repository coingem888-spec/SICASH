//! Node identity keys (Ed25519).
//!
//! A node's identity is an Ed25519 keypair. The 32-byte secret seed
//! is stored in the node's data directory (`node_key`, mode 0600).
//! The node id is SHA-256 of the public key; the node address is
//! derived from the public key by the protocol rule (ADR-006:
//! `SHA-256(b"sicash-address-v1" || public_key)`), so it is
//! deliberately different from the node id — one byte string can
//! never be mistaken for the other kind of identifier.
//!
//! Keys are NEVER printed to stdout in full, and the secret seed is
//! never logged. The seed file is written with mode 0600.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use ed25519_dalek::SigningKey;
use sicash_core::{from_hex, to_hex, Address, Hash};

/// An Ed25519 keypair held in memory.
pub struct Keypair {
    /// 32-byte secret seed. Handle with care; never log it.
    pub secret_seed: [u8; 32],
    /// 32-byte public key.
    pub public_key: [u8; 32],
}

/// Key file failures.
#[derive(Debug)]
pub enum KeyError {
    /// OS entropy was unavailable.
    Entropy(getrandom::Error),
    /// Filesystem failure.
    Io(std::io::Error),
    /// The key file is malformed (bad hex or wrong length).
    Malformed(String),
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyError::Entropy(e) => write!(f, "could not get OS entropy: {e}"),
            KeyError::Io(e) => write!(f, "key file I/O error: {e}"),
            KeyError::Malformed(msg) => write!(f, "malformed key file: {msg}"),
        }
    }
}

impl std::error::Error for KeyError {}

impl From<getrandom::Error> for KeyError {
    fn from(e: getrandom::Error) -> Self {
        KeyError::Entropy(e)
    }
}

impl From<std::io::Error> for KeyError {
    fn from(e: std::io::Error) -> Self {
        KeyError::Io(e)
    }
}

/// Generate a fresh keypair from OS entropy.
pub fn generate_keypair() -> Result<Keypair, KeyError> {
    let mut secret_seed = [0u8; 32];
    getrandom::fill(&mut secret_seed)?;
    let signing = SigningKey::from_bytes(&secret_seed);
    Ok(Keypair {
        secret_seed,
        public_key: signing.verifying_key().to_bytes(),
    })
}

/// Node id: SHA-256 of the public key.
pub fn node_id(public_key: &[u8; 32]) -> Hash {
    Hash::of(public_key)
}

/// Node address: the protocol address derived from the public key
/// (ADR-006). This is the single source of truth for the derivation;
/// the core owns the rule.
pub fn address_from_pubkey(public_key: &[u8; 32]) -> Address {
    Address::from_pubkey(public_key)
}

/// Write the secret seed as lowercase hex, file mode 0600.
/// Refuses to overwrite an existing file.
///
/// Audit R7: the file is created atomically with mode 0600
/// (`create_new` + `mode`), never written under the umask
/// and chmodded afterwards — the old write-then-chmod left
/// a window where another local user could read the seed,
/// and a pre-planted symlink at the path would have the
/// seed written through it (and the target chmodded).
/// `create_new` fails on any pre-existing path, symlink
/// included.
pub fn write_secret_key(path: &Path, seed: &[u8; 32]) -> Result<(), KeyError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                KeyError::Malformed(format!(
                    "refusing to overwrite existing key file {}",
                    path.display()
                ))
            } else {
                KeyError::Io(e)
            }
        })?;
    file.write_all(format!("{}\n", to_hex(seed)).as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// Write the public key as lowercase hex (world-readable).
/// Created with `create_new` for the same reason as the
/// secret key: no overwrite, no write-through-symlink.
pub fn write_public_key(path: &Path, public_key: &[u8; 32]) -> Result<(), KeyError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                KeyError::Malformed(format!(
                    "refusing to overwrite existing key file {}",
                    path.display()
                ))
            } else {
                KeyError::Io(e)
            }
        })?;
    file.write_all(format!("{}\n", to_hex(public_key)).as_bytes())?;
    file.sync_all()?;
    Ok(())
}

/// Read a secret seed back from its hex file. Validates
/// length and file mode: a key file readable by group or
/// other (mode & 0o077 != 0) is refused (audit R7) — the
/// seed may already have been exposed, and silently using
/// it would hide that. The operator fixes the mode (and
/// rotates the key if exposure is plausible) explicitly.
pub fn read_secret_key(path: &Path) -> Result<[u8; 32], KeyError> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(KeyError::Malformed(format!(
            "key file {} is not a regular file",
            path.display()
        )));
    }
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(KeyError::Malformed(format!(
            "key file {} has mode {mode:03o}; secret keys must be 0600 (run: chmod 600 {})",
            path.display(),
            path.display()
        )));
    }
    let text = fs::read_to_string(path)?;
    let bytes = from_hex(text.trim())
        .map_err(|e| KeyError::Malformed(format!("bad hex in {}: {e}", path.display())))?;
    if bytes.len() != 32 {
        return Err(KeyError::Malformed(format!(
            "key file {} must hold 32 bytes, found {}",
            path.display(),
            bytes.len()
        )));
    }
    Ok(bytes.try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypair_generation_is_random_and_consistent() {
        let a = generate_keypair().unwrap();
        let b = generate_keypair().unwrap();
        assert_ne!(a.secret_seed, b.secret_seed);
        assert_ne!(a.public_key, b.public_key);
        // The public key is deterministically derived from the seed.
        let again = SigningKey::from_bytes(&a.secret_seed);
        assert_eq!(again.verifying_key().to_bytes(), a.public_key);
    }

    #[test]
    fn node_id_and_address_derive_from_pubkey() {
        let kp = generate_keypair().unwrap();
        assert_eq!(node_id(&kp.public_key), Hash::of(&kp.public_key));
        // ADR-006: the address is the domain-separated derivation,
        // deliberately different from the node id.
        assert_eq!(
            address_from_pubkey(&kp.public_key),
            Address::from_pubkey(&kp.public_key)
        );
        assert_ne!(
            address_from_pubkey(&kp.public_key).0,
            node_id(&kp.public_key).0
        );
    }

    #[test]
    fn secret_key_file_roundtrip_with_strict_mode() {
        let dir = std::env::temp_dir().join(format!("sicash-test-keys-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("node_key");
        let kp = generate_keypair().unwrap();
        write_secret_key(&path, &kp.secret_seed).unwrap();
        // Second write must refuse.
        assert!(write_secret_key(&path, &kp.secret_seed).is_err());
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(read_secret_key(&path).unwrap(), kp.secret_seed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_key_read_refuses_loose_mode_and_write_refuses_symlink() {
        // Audit R7: a group/other-readable key file is
        // refused on read, and a pre-planted symlink is
        // refused on write (the seed must never be written
        // through it).
        let dir = std::env::temp_dir().join(format!("sicash-test-keys-r7-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let kp = generate_keypair().unwrap();
        let path = dir.join("node_key");
        write_secret_key(&path, &kp.secret_seed).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let err = read_secret_key(&path).unwrap_err();
        assert!(err.to_string().contains("0600"), "{err}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_secret_key(&path).unwrap(), kp.secret_seed);
        // Symlink at the target path: write must refuse and
        // leave the link target untouched.
        let target = dir.join("elsewhere");
        fs::write(&target, "original").unwrap();
        let link = dir.join("agent_key");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(write_secret_key(&link, &kp.secret_seed).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
        let _ = fs::remove_dir_all(&dir);
    }
}
