//! Signed consensus votes.
//!
//! A [`Vote`] is the unsigned vote body (see `lib.rs`); a
//! [`SignedVote`] is a vote plus its Ed25519 signature and the
//! voter's public key, mirroring [`sicash_core::SignedTransaction`]
//! (ADR-008). The signing payload is domain-separated and
//! chain-bound, so a vote cannot be replayed on another chain.
//!
//! A double-sign is two *signed* votes that conflict
//! (`votes_conflict`): the evidence is objectively verifiable by
//! anyone holding the two signed votes, with no trust in the
//! reporter (ADR-012).

use ed25519_dalek::{Signer, Verifier};
use sicash_core::encoding::{put_fixed, put_u32, put_u64, put_u8, DecodeError, Reader};
use sicash_core::{Address, Hash};

use crate::{votes_conflict, Vote, VoteType};

/// Domain separator for vote signing payloads.
pub const VOTE_SIGN_DOMAIN: &[u8] = b"sicash-vote-v1";

/// Vote signature verification failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoteSignatureError {
    /// The public key does not derive to the vote's voter address.
    SignerMismatch { expected: Address, got: Address },
    /// The public key bytes are not a valid Ed25519 point.
    InvalidPublicKey,
    /// The signature does not verify for the signing payload.
    BadSignature,
}

impl std::fmt::Display for VoteSignatureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VoteSignatureError::SignerMismatch { expected, got } => write!(
                f,
                "signer mismatch: vote voter is {expected}, but the key derives to {got}"
            ),
            VoteSignatureError::InvalidPublicKey => {
                write!(f, "public key is not a valid Ed25519 point")
            }
            VoteSignatureError::BadSignature => {
                write!(f, "signature does not verify")
            }
        }
    }
}

impl std::error::Error for VoteSignatureError {}

impl Vote {
    /// Canonical encoding:
    /// `voter(32) || height(u64 BE) || round(u32 BE)
    ///  || vote_type(u8: 0 = prevote, 1 = precommit)
    ///  || block_hash_flag(u8: 0 = nil, 1 = some) || block_hash(32, if some)`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + 8 + 4 + 1 + 1 + 32);
        put_fixed(&mut out, &self.voter.0);
        put_u64(&mut out, self.height);
        put_u32(&mut out, self.round);
        put_u8(
            &mut out,
            match self.vote_type {
                VoteType::Prevote => 0,
                VoteType::Precommit => 1,
            },
        );
        match &self.block_hash {
            Some(h) => {
                put_u8(&mut out, 1);
                put_fixed(&mut out, &h.0);
            }
            None => put_u8(&mut out, 0),
        }
        out
    }

    /// Decode one vote from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let voter = Address(r.fixed()?);
        let height = r.u64()?;
        let round = r.u32()?;
        let vote_type = match r.u8()? {
            0 => VoteType::Prevote,
            1 => VoteType::Precommit,
            _ => {
                return Err(DecodeError::InvalidValue(
                    "vote_type must be 0 (prevote) or 1 (precommit)",
                ))
            }
        };
        let block_hash = match r.u8()? {
            0 => None,
            1 => Some(Hash(r.fixed()?)),
            _ => {
                return Err(DecodeError::InvalidValue(
                    "block_hash flag must be 0 (nil) or 1 (some)",
                ))
            }
        };
        Ok(Self {
            voter,
            height,
            round,
            vote_type,
            block_hash,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let v = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(v)
    }
}

impl VoteType {
    /// Human-readable name.
    pub fn name(self) -> &'static str {
        match self {
            VoteType::Prevote => "prevote",
            VoteType::Precommit => "precommit",
        }
    }
}

/// A vote with its Ed25519 signature and the voter's public key.
///
/// Canonical encoding: `vote.encode() || signature(64) ||
/// public_key(32)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedVote {
    pub vote: Vote,
    pub signature: [u8; 64],
    pub public_key: [u8; 32],
}

impl SignedVote {
    /// The bytes that are signed: domain separator, chain id, and
    /// the canonical vote encoding.
    pub fn signing_payload(chain_id: u64, vote: &Vote) -> Vec<u8> {
        let mut out = VOTE_SIGN_DOMAIN.to_vec();
        put_u64(&mut out, chain_id);
        out.extend_from_slice(&vote.encode());
        out
    }

    /// Sign a vote with an Ed25519 signing key.
    pub fn sign(chain_id: u64, vote: Vote, signing_key: &ed25519_dalek::SigningKey) -> Self {
        let payload = Self::signing_payload(chain_id, &vote);
        let signature = signing_key.sign(&payload);
        Self {
            vote,
            signature: signature.to_bytes(),
            public_key: signing_key.verifying_key().to_bytes(),
        }
    }

    /// Verify the signature. Checks, in order:
    /// 1. The public key derives to the vote's voter address.
    /// 2. The public key is a valid Ed25519 point.
    /// 3. The signature verifies for the chain-bound payload.
    pub fn verify(&self, chain_id: u64) -> Result<(), VoteSignatureError> {
        let derived = Address::from_pubkey(&self.public_key);
        if derived != self.vote.voter {
            return Err(VoteSignatureError::SignerMismatch {
                expected: self.vote.voter,
                got: derived,
            });
        }
        let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&self.public_key)
            .map_err(|_| VoteSignatureError::InvalidPublicKey)?;
        let signature = ed25519_dalek::Signature::from_bytes(&self.signature);
        verifying_key
            .verify(&Self::signing_payload(chain_id, &self.vote), &signature)
            .map_err(|_| VoteSignatureError::BadSignature)
    }

    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.vote.encode();
        put_fixed(&mut out, &self.signature);
        put_fixed(&mut out, &self.public_key);
        out
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let vote = Vote::decode_from(&mut r)?;
        let signature = r.fixed()?;
        let public_key = r.fixed()?;
        let sv = Self {
            vote,
            signature,
            public_key,
        };
        r.finish()?;
        Ok(sv)
    }
}

/// Double-sign evidence verification failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvidenceError {
    /// One of the two signatures does not verify.
    BadSignature(VoteSignatureError),
    /// The two votes do not conflict (same voter, height, round,
    /// and type, but the same block hash — or different voters).
    NotConflicting,
}

impl std::fmt::Display for EvidenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EvidenceError::BadSignature(e) => write!(f, "evidence signature invalid: {e}"),
            EvidenceError::NotConflicting => {
                write!(f, "the two votes do not conflict")
            }
        }
    }
}

impl std::error::Error for EvidenceError {}

/// Verify double-sign evidence (ADR-012): both signed votes must
/// verify for `chain_id`, and the two votes must conflict. Returns
/// the equivocating voter's address on success. Anyone holding the
/// two signed votes can run this check — no trust in the reporter.
pub fn verify_double_sign_evidence(
    chain_id: u64,
    first: &SignedVote,
    second: &SignedVote,
) -> Result<Address, EvidenceError> {
    first
        .verify(chain_id)
        .map_err(EvidenceError::BadSignature)?;
    second
        .verify(chain_id)
        .map_err(EvidenceError::BadSignature)?;
    if !votes_conflict(&first.vote, &second.vote) {
        return Err(EvidenceError::NotConflicting);
    }
    Ok(first.vote.voter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_core::DEV_CHAIN_ID;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn vote_for(seed: u8, height: u64, round: u32, hash: Option<Hash>) -> Vote {
        let k = key(seed);
        Vote {
            voter: Address::from_pubkey(&k.verifying_key().to_bytes()),
            height,
            round,
            vote_type: VoteType::Precommit,
            block_hash: hash,
        }
    }

    #[test]
    fn vote_encode_decode_roundtrip() {
        let v = vote_for(0x11, 42, 3, Some(Hash([0xAB; 32])));
        let bytes = v.encode();
        assert_eq!(Vote::decode(&bytes).unwrap(), v);
        let nil = Vote {
            block_hash: None,
            ..v.clone()
        };
        let nil_bytes = nil.encode();
        assert!(nil_bytes.len() < bytes.len());
        assert_eq!(Vote::decode(&nil_bytes).unwrap(), nil);
        // Bad vote_type / bad flag are rejected.
        let mut bad = bytes.clone();
        bad[32 + 8 + 4] = 7;
        assert!(matches!(
            Vote::decode(&bad),
            Err(DecodeError::InvalidValue(_))
        ));
        let mut bad = bytes.clone();
        bad[32 + 8 + 4 + 1] = 2;
        assert!(matches!(
            Vote::decode(&bad),
            Err(DecodeError::InvalidValue(_))
        ));
        // Trailing bytes rejected.
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(Vote::decode(&bad), Err(DecodeError::TrailingBytes));
    }

    #[test]
    fn signed_vote_verify_valid() {
        let k = key(0x11);
        let v = vote_for(0x11, 5, 0, Some(Hash([0x11; 32])));
        let sv = SignedVote::sign(DEV_CHAIN_ID, v, &k);
        assert!(sv.verify(DEV_CHAIN_ID).is_ok());
        // Encode/decode roundtrip preserves the signature.
        let bytes = sv.encode();
        assert_eq!(SignedVote::decode(&bytes).unwrap(), sv);
    }

    #[test]
    fn signed_vote_rejects_tampered_and_wrong_chain() {
        let k = key(0x11);
        let v = vote_for(0x11, 5, 0, Some(Hash([0x11; 32])));
        let mut sv = SignedVote::sign(DEV_CHAIN_ID, v, &k);
        // Tamper with the voted hash after signing.
        sv.vote.block_hash = Some(Hash([0x22; 32]));
        assert_eq!(
            sv.verify(DEV_CHAIN_ID),
            Err(VoteSignatureError::BadSignature)
        );
        // A vote signed for another chain does not verify here.
        let v = vote_for(0x11, 5, 0, Some(Hash([0x11; 32])));
        let sv = SignedVote::sign(DEV_CHAIN_ID + 1, v, &k);
        assert_eq!(
            sv.verify(DEV_CHAIN_ID),
            Err(VoteSignatureError::BadSignature)
        );
    }

    #[test]
    fn signed_vote_rejects_wrong_key() {
        let other = key(0x22);
        let v = vote_for(0x11, 5, 0, Some(Hash([0x11; 32])));
        // Sign with a different key: the key no longer derives to
        // the voter.
        let sv = SignedVote::sign(DEV_CHAIN_ID, v, &other);
        assert!(matches!(
            sv.verify(DEV_CHAIN_ID),
            Err(VoteSignatureError::SignerMismatch { .. })
        ));
    }

    #[test]
    fn double_sign_evidence_verifies() {
        let k = key(0x11);
        let a = SignedVote::sign(
            DEV_CHAIN_ID,
            vote_for(0x11, 9, 1, Some(Hash([0x11; 32]))),
            &k,
        );
        let b = SignedVote::sign(
            DEV_CHAIN_ID,
            vote_for(0x11, 9, 1, Some(Hash([0x22; 32]))),
            &k,
        );
        let voter = verify_double_sign_evidence(DEV_CHAIN_ID, &a, &b).unwrap();
        assert_eq!(voter, Address::from_pubkey(&k.verifying_key().to_bytes()));
    }

    #[test]
    fn double_sign_evidence_rejects_non_conflicts() {
        let k = key(0x11);
        // Same vote twice: not a conflict.
        let a = SignedVote::sign(
            DEV_CHAIN_ID,
            vote_for(0x11, 9, 1, Some(Hash([0x11; 32]))),
            &k,
        );
        assert_eq!(
            verify_double_sign_evidence(DEV_CHAIN_ID, &a, &a),
            Err(EvidenceError::NotConflicting)
        );
        // Different voter: not a conflict.
        let k2 = key(0x22);
        let b = SignedVote::sign(
            DEV_CHAIN_ID,
            vote_for(0x22, 9, 1, Some(Hash([0x22; 32]))),
            &k2,
        );
        assert_eq!(
            verify_double_sign_evidence(DEV_CHAIN_ID, &a, &b),
            Err(EvidenceError::NotConflicting)
        );
        // One signature bad: rejected before the conflict check.
        let mut bad = a.clone();
        bad.vote.block_hash = Some(Hash([0x33; 32]));
        assert!(matches!(
            verify_double_sign_evidence(DEV_CHAIN_ID, &a, &bad),
            Err(EvidenceError::BadSignature(_))
        ));
    }
}
