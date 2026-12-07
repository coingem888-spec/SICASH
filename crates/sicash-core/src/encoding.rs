//! Canonical deterministic encoding.
//!
//! Implements PROTOCOL_SPEC.md §2. Rules:
//! - Fixed-width integers are big-endian.
//! - Variable-length byte arrays are prefixed with a u32 length.
//! - Fixed-length byte arrays are written raw, no prefix.
//! - Field order is fixed by the spec; there are no optional fields.
//! - No floats, no maps, no HashMap iteration anywhere in encoding.
//!
//! Every `encode` has a matching `decode` that rejects trailing bytes.

use std::fmt;

/// Errors from canonical decoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The input ended before the value was fully read.
    UnexpectedEnd,
    /// Bytes remain after the value was fully read.
    TrailingBytes,
    /// A declared length exceeds the remaining input (or a sane bound).
    LengthTooLarge { declared: usize, remaining: usize },
    /// A value is structurally valid but violates a semantic bound
    /// (e.g. a memo longer than `MAX_MEMO_LEN`).
    InvalidValue(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::UnexpectedEnd => write!(f, "unexpected end of input"),
            DecodeError::TrailingBytes => write!(f, "trailing bytes after value"),
            DecodeError::LengthTooLarge {
                declared,
                remaining,
            } => write!(
                f,
                "declared length {declared} exceeds remaining input {remaining}"
            ),
            DecodeError::InvalidValue(msg) => write!(f, "invalid value: {msg}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Append a single byte.
pub fn put_u8(out: &mut Vec<u8>, v: u8) {
    out.push(v);
}

/// Append a big-endian u32.
pub fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// Append a big-endian u64.
pub fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// Append a big-endian u128.
pub fn put_u128(out: &mut Vec<u8>, v: u128) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// Append a length-prefixed byte slice (u32 length, then raw bytes).
pub fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

/// Append a fixed-length byte slice with no prefix.
pub fn put_fixed(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(b);
}

/// Sequential reader over a canonical encoding.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// Create a reader over the full input.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Require that all input has been consumed.
    pub fn finish(&self) -> Result<(), DecodeError> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes)
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.remaining() < n {
            return Err(DecodeError::UnexpectedEnd);
        }
        let out = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// Read one byte.
    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    /// Read a big-endian u32.
    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// Read a big-endian u64.
    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    /// Read a big-endian u128.
    pub fn u128(&mut self) -> Result<u128, DecodeError> {
        Ok(u128::from_be_bytes(self.take(16)?.try_into().unwrap()))
    }

    /// Read a fixed-length byte array.
    pub fn fixed<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        Ok(self.take(N)?.try_into().unwrap())
    }

    /// Read a length-prefixed byte vector, enforcing `max_len`.
    pub fn bytes(&mut self, max_len: usize) -> Result<Vec<u8>, DecodeError> {
        let len = self.u32()? as usize;
        if len > max_len || len > self.remaining() {
            return Err(DecodeError::LengthTooLarge {
                declared: len,
                remaining: self.remaining(),
            });
        }
        Ok(self.take(len)?.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ints_roundtrip_big_endian() {
        let mut out = Vec::new();
        put_u8(&mut out, 0xAB);
        put_u32(&mut out, 0x0102_0304);
        put_u64(&mut out, 0x0102_0304_0506_0708);
        put_u128(&mut out, 0x0102_0304_0506_0708_090A_0B0C_0D0E_0F10);
        // Big-endian: first bytes are the most significant.
        assert_eq!(&out[0..1], &[0xAB]);
        assert_eq!(&out[1..5], &[0x01, 0x02, 0x03, 0x04]);

        let mut r = Reader::new(&out);
        assert_eq!(r.u8().unwrap(), 0xAB);
        assert_eq!(r.u32().unwrap(), 0x0102_0304);
        assert_eq!(r.u64().unwrap(), 0x0102_0304_0506_0708);
        assert_eq!(r.u128().unwrap(), 0x0102_0304_0506_0708_090A_0B0C_0D0E_0F10);
        assert!(r.finish().is_ok());
    }

    #[test]
    fn bytes_roundtrip_and_bounds() {
        let mut out = Vec::new();
        put_bytes(&mut out, b"hello");
        let mut r = Reader::new(&out);
        assert_eq!(r.bytes(16).unwrap(), b"hello");
        assert!(r.finish().is_ok());

        // Declared length beyond the bound is rejected.
        let mut r = Reader::new(&out);
        assert_eq!(
            r.bytes(3),
            Err(DecodeError::LengthTooLarge {
                declared: 5,
                remaining: 5
            })
        );
    }

    #[test]
    fn truncated_input_rejected() {
        let mut r = Reader::new(&[0x01, 0x02]);
        assert_eq!(r.u32(), Err(DecodeError::UnexpectedEnd));
    }

    #[test]
    fn trailing_bytes_rejected() {
        let mut r = Reader::new(&[0x01, 0x02]);
        assert_eq!(r.u8().unwrap(), 0x01);
        assert_eq!(r.finish(), Err(DecodeError::TrailingBytes));
    }
}
