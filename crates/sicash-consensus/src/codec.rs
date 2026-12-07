//! Canonical wire encoding for consensus types that travel between
//! nodes (Phase 3).
//!
//! `Proposal`, `DoubleSignEvidence`, and `FinalizedBlock` have no
//! canonical encoding in Phases 0–2 (they only moved through the
//! in-process simulation queue). Phase 3 needs them on the wire,
//! so this module defines their encodings under the same rules as
//! ADR-004 (big-endian fixed-width integers, u32 length prefixes
//! for nested values, fixed field order, no floats, no maps).
//! Decoders reject trailing bytes and over-long lengths.
//!
//! Encodings:
//! - `DoubleSignEvidence`: `first_len(u32) || first ||
//!   second_len(u32) || second` (each a `SignedVote` encoding).
//! - `Proposal`: `height(u64) || round(u32) || proposer(32) ||
//!   block_len(u32) || block || evidence_count(u32) ||
//!   [evidence_len(u32) || evidence]...`.
//! - `FinalizedBlock`: `block_len(u32) || block ||
//!   precommit_count(u32) || [precommit_len(u32) || precommit]...
//!   || evidence_count(u32) || [evidence_len(u32) || evidence]...`.

use sicash_core::encoding::{put_bytes, put_u32, put_u64, DecodeError, Reader};
use sicash_core::Block;

use crate::engine::FinalizedBlock;
use crate::vote::SignedVote;
use crate::{DoubleSignEvidence, Proposal};

/// Maximum nested values in one encoded structure (a sanity bound
/// against absurd counts; real values are far smaller).
const MAX_ITEMS: usize = 1_000_000;

impl DoubleSignEvidence {
    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let first = self.first.encode();
        let second = self.second.encode();
        let mut out = Vec::with_capacity(8 + first.len() + second.len());
        put_bytes(&mut out, &first);
        put_bytes(&mut out, &second);
        out
    }

    /// Decode one evidence from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let first = SignedVote::decode(&r.bytes(usize::MAX)?)?;
        let second = SignedVote::decode(&r.bytes(usize::MAX)?)?;
        Ok(Self { first, second })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let ev = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(ev)
    }
}

impl Proposal {
    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let block = self.block.encode();
        let mut out = Vec::with_capacity(8 + 4 + 32 + 4 + block.len());
        put_u64(&mut out, self.height);
        put_u32(&mut out, self.round);
        out.extend_from_slice(&self.proposer.0);
        put_bytes(&mut out, &block);
        put_u32(&mut out, self.evidence.len() as u32);
        for ev in &self.evidence {
            put_bytes(&mut out, &ev.encode());
        }
        out
    }

    /// Decode one proposal from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        use sicash_core::Address;
        let height = r.u64()?;
        let round = r.u32()?;
        let proposer = Address(r.fixed()?);
        let block = Block::decode(&r.bytes(usize::MAX)?)?;
        let evidence_count = r.u32()? as usize;
        if evidence_count > MAX_ITEMS {
            return Err(DecodeError::InvalidValue(
                "proposal evidence count exceeds limit",
            ));
        }
        let mut evidence = Vec::with_capacity(evidence_count);
        for _ in 0..evidence_count {
            evidence.push(DoubleSignEvidence::decode(&r.bytes(usize::MAX)?)?);
        }
        Ok(Self {
            height,
            round,
            proposer,
            block,
            evidence,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let p = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(p)
    }
}

impl FinalizedBlock {
    /// Canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let block = self.block.encode();
        let mut out = Vec::with_capacity(4 + block.len());
        put_bytes(&mut out, &block);
        put_u32(&mut out, self.precommits.len() as u32);
        for sv in &self.precommits {
            put_bytes(&mut out, &sv.encode());
        }
        put_u32(&mut out, self.evidence.len() as u32);
        for ev in &self.evidence {
            put_bytes(&mut out, &ev.encode());
        }
        out
    }

    /// Decode one finalized block from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let block = Block::decode(&r.bytes(usize::MAX)?)?;
        let precommit_count = r.u32()? as usize;
        if precommit_count > MAX_ITEMS {
            return Err(DecodeError::InvalidValue(
                "finalized precommit count exceeds limit",
            ));
        }
        let mut precommits = Vec::with_capacity(precommit_count);
        for _ in 0..precommit_count {
            precommits.push(SignedVote::decode(&r.bytes(usize::MAX)?)?);
        }
        let evidence_count = r.u32()? as usize;
        if evidence_count > MAX_ITEMS {
            return Err(DecodeError::InvalidValue(
                "finalized evidence count exceeds limit",
            ));
        }
        let mut evidence = Vec::with_capacity(evidence_count);
        for _ in 0..evidence_count {
            evidence.push(DoubleSignEvidence::decode(&r.bytes(usize::MAX)?)?);
        }
        Ok(Self {
            block,
            precommits,
            evidence,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let fin = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(fin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use sicash_core::{Address, Amount, Block, BlockHeader, Genesis, Hash, State, DEV_CHAIN_ID};

    use crate::validator_set::ValidatorSet;
    use crate::{Vote, VoteType};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn addr_of(seed: u8) -> Address {
        Address::from_pubkey(&key(seed).verifying_key().to_bytes())
    }

    fn state_with_two_validators() -> (State, Vec<SigningKey>) {
        let mut genesis = Genesis::empty(DEV_CHAIN_ID);
        let mut keys = Vec::new();
        for seed in [0x11u8, 0x22] {
            let k = key(seed);
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            genesis.initial_balances.insert(addr, Amount(10_000));
            keys.push(k);
        }
        let mut state = genesis.into_state();
        for k in &keys {
            let pk = k.verifying_key().to_bytes();
            let addr = Address::from_pubkey(&pk);
            state.bond(&addr, &pk, Amount(100)).unwrap();
        }
        (state, keys)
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
                // pubkey (zero here — codec roundtrips only, the
                // block is never applied).
                proposer_pubkey: [0u8; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        }
    }

    fn signed_vote(seed: u8, height: u64, round: u32, hash: Option<Hash>) -> SignedVote {
        let k = key(seed);
        let vote = Vote {
            voter: addr_of(seed),
            height,
            round,
            vote_type: VoteType::Precommit,
            block_hash: hash,
        };
        SignedVote::sign(DEV_CHAIN_ID, vote, &k)
    }

    #[test]
    fn evidence_encode_decode_roundtrip() {
        let a = signed_vote(0x11, 9, 1, Some(Hash([0x11; 32])));
        let b = signed_vote(0x11, 9, 1, Some(Hash([0x22; 32])));
        let ev = DoubleSignEvidence {
            first: a,
            second: b,
        };
        let bytes = ev.encode();
        assert_eq!(DoubleSignEvidence::decode(&bytes).unwrap(), ev);
        // Trailing bytes rejected.
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(
            DoubleSignEvidence::decode(&bad),
            Err(DecodeError::TrailingBytes)
        );
    }

    #[test]
    fn proposal_encode_decode_roundtrip() {
        let (state, keys) = state_with_two_validators();
        let _ = keys;
        let block = empty_block(0, addr_of(0x11), &state);
        let ev = DoubleSignEvidence {
            first: signed_vote(0x11, 0, 0, Some(Hash([0x11; 32]))),
            second: signed_vote(0x11, 0, 0, Some(Hash([0x22; 32]))),
        };
        let prop = Proposal {
            height: 0,
            round: 0,
            proposer: addr_of(0x11),
            block,
            evidence: vec![ev],
        };
        let bytes = prop.encode();
        assert_eq!(Proposal::decode(&bytes).unwrap(), prop);
        // Trailing bytes rejected.
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(Proposal::decode(&bad), Err(DecodeError::TrailingBytes));
    }

    #[test]
    fn proposal_encode_decode_no_evidence() {
        let (state, _) = state_with_two_validators();
        let prop = Proposal {
            height: 3,
            round: 2,
            proposer: addr_of(0x22),
            block: empty_block(3, addr_of(0x22), &state),
            evidence: vec![],
        };
        let bytes = prop.encode();
        assert_eq!(Proposal::decode(&bytes).unwrap(), prop);
    }

    #[test]
    fn finalized_block_encode_decode_roundtrip() {
        let (state, _) = state_with_two_validators();
        let block = empty_block(0, addr_of(0x11), &state);
        let fin = FinalizedBlock {
            block,
            precommits: vec![
                signed_vote(0x11, 0, 0, Some(Hash([0xAA; 32]))),
                signed_vote(0x22, 0, 0, Some(Hash([0xAA; 32]))),
            ],
            evidence: vec![],
        };
        let bytes = fin.encode();
        assert_eq!(FinalizedBlock::decode(&bytes).unwrap(), fin);
        // Trailing bytes rejected.
        let mut bad = bytes.clone();
        bad.push(0);
        assert_eq!(
            FinalizedBlock::decode(&bad),
            Err(DecodeError::TrailingBytes)
        );
    }

    #[test]
    fn validator_set_from_state_admits_bonded_only() {
        let (state, _) = state_with_two_validators();
        let set = ValidatorSet::from_state(&state);
        assert_eq!(set.validators.len(), 2);
        assert_eq!(set.total_power(), 200);
    }
}
