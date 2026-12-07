//! Hashing and hex helpers.
//!
//! The only hash function in Phase 0 is SHA-256 (see PROTOCOL_SPEC.md
//! §3). Hex encoding is lowercase, no `0x` prefix.

use sha2::{Digest, Sha256};

/// SHA-256 of a single input.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// SHA-256 over several inputs concatenated in order.
pub fn sha256_multi(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in parts {
        h.update(part);
    }
    h.finalize().into()
}

/// Lowercase hex encoding, no `0x` prefix.
pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Errors from hex decoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HexError {
    /// Odd number of hex characters.
    OddLength,
    /// A character is not a hex digit.
    InvalidChar(char),
}

impl std::fmt::Display for HexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HexError::OddLength => write!(f, "hex string has odd length"),
            HexError::InvalidChar(c) => write!(f, "invalid hex character '{c}'"),
        }
    }
}

impl std::error::Error for HexError {}

fn hex_val(c: u8) -> Result<u8, HexError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(HexError::InvalidChar(c as char)),
    }
}

/// Decode a lowercase or uppercase hex string (no `0x` prefix allowed).
pub fn from_hex(s: &str) -> Result<Vec<u8>, HexError> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 {
        return Err(HexError::OddLength);
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks_exact(2) {
        out.push((hex_val(pair[0])? << 4) | hex_val(pair[1])?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vector() {
        // NIST vector: SHA-256("abc").
        assert_eq!(
            to_hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            to_hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn sha256_multi_matches_concat() {
        assert_eq!(sha256_multi(&[b"ab", b"c"]), sha256(b"abc"));
        assert_eq!(sha256_multi(&[]), sha256(b""));
    }

    #[test]
    fn hex_roundtrip() {
        let bytes = [0x00u8, 0xAB, 0xFF, 0x10];
        assert_eq!(to_hex(&bytes), "00abff10");
        assert_eq!(from_hex("00abff10").unwrap(), bytes);
        assert_eq!(from_hex("00ABFF10").unwrap(), bytes);
        assert_eq!(from_hex(""), Ok(Vec::new()));
        assert_eq!(from_hex("0"), Err(HexError::OddLength));
        assert_eq!(from_hex("zz"), Err(HexError::InvalidChar('z')));
        assert_eq!(from_hex("0x00"), Err(HexError::InvalidChar('x')));
    }
}
