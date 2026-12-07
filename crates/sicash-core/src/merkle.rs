//! Binary Merkle tree over transaction hashes.
//!
//! Implements PROTOCOL_SPEC.md §4 (ADR-007). Construction:
//! - Leaf: `SHA-256(0x00 || tx_hash)` where `tx_hash` is the hash of
//!   the full signed transaction encoding. The `0x00` domain byte
//!   separates leaves from internal nodes, so a leaf can never be
//!   confused with an internal node (second-preimage protection).
//! - Internal node: `SHA-256(0x01 || left || right)`.
//! - An odd leaf at any level is duplicated (Bitcoin-style), so every
//!   level is even until the root.
//! - The empty tree root is SHA-256 of the empty input — the same
//!   value as the Phase 0 empty-block transaction root, so empty
//!   blocks hash identically before and after this change.
//!
//! Inclusion proofs are sibling lists: each entry is the sibling hash
//! plus whether that sibling sits on the left of the path node.
//! Verification recomputes the root from the leaf; it does not trust
//! any value in the proof itself.

use crate::encoding::{put_fixed, put_u32, put_u64, put_u8, DecodeError, Reader};
use crate::hash::sha256_multi;
use crate::types::Hash;

/// Hash of one leaf: `SHA-256(0x00 || leaf)`.
fn leaf_hash(leaf: &Hash) -> Hash {
    Hash(sha256_multi(&[&[0x00], &leaf.0]))
}

/// Hash of one internal node: `SHA-256(0x01 || left || right)`.
fn node_hash(left: &Hash, right: &Hash) -> Hash {
    Hash(sha256_multi(&[&[0x01], &left.0, &right.0]))
}

/// Merkle root of `leaves` (each a 32-byte hash, typically a signed
/// transaction hash). Deterministic; independent of nothing but the
/// ordered leaf list.
pub fn merkle_root(leaves: &[Hash]) -> Hash {
    if leaves.is_empty() {
        return Hash::of(b"");
    }
    let mut level: Vec<Hash> = leaves.iter().map(leaf_hash).collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity((level.len() + 1) / 2);
        for pair in level.chunks(2) {
            let left = pair[0];
            // Odd leaf is duplicated.
            let right = if pair.len() == 2 { pair[1] } else { pair[0] };
            next.push(node_hash(&left, &right));
        }
        level = next;
    }
    level[0]
}

/// A Merkle inclusion proof for one leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerkleProof {
    /// Index of the proven leaf in the original leaf list.
    pub leaf_index: usize,
    /// One entry per tree level, bottom-up: the sibling hash, and
    /// whether that sibling sits on the LEFT of the path node.
    pub siblings: Vec<(Hash, bool)>,
}

/// Maximum siblings in a decoded proof. A proof deeper than this
/// would need a tree of more than 2^64 leaves; anything above the
/// bound is malformed input, not a real proof.
pub const MAX_MERKLE_PROOF_SIBLINGS: usize = 64;

impl MerkleProof {
    /// Canonical encoding: `leaf_index(u64 BE) || count(u32 BE) ||
    /// per sibling: hash(32) || is_left(u8)`.
    ///
    /// Added in Phase 8: bridge transactions carry an inclusion
    /// proof (ADR-040), so the proof needs a canonical form.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 4 + self.siblings.len() * 33);
        put_u64(&mut out, self.leaf_index as u64);
        put_u32(&mut out, self.siblings.len() as u32);
        for (sibling, is_left) in &self.siblings {
            put_fixed(&mut out, &sibling.0);
            put_u8(&mut out, if *is_left { 1 } else { 0 });
        }
        out
    }

    /// Decode one proof from the reader's current position.
    pub fn decode_from(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let leaf_index = r.u64()? as usize;
        let count = r.u32()? as usize;
        if count > MAX_MERKLE_PROOF_SIBLINGS {
            return Err(DecodeError::InvalidValue(
                "merkle proof has too many siblings",
            ));
        }
        let mut siblings = Vec::with_capacity(count);
        for _ in 0..count {
            let sibling = Hash(r.fixed()?);
            let is_left = match r.u8()? {
                0 => false,
                1 => true,
                _ => {
                    return Err(DecodeError::InvalidValue(
                        "merkle proof sibling side flag must be 0 or 1",
                    ))
                }
            };
            siblings.push((sibling, is_left));
        }
        Ok(Self {
            leaf_index,
            siblings,
        })
    }

    /// Decode a canonical encoding. Rejects trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let proof = Self::decode_from(&mut r)?;
        r.finish()?;
        Ok(proof)
    }
}

/// Build an inclusion proof for the leaf at `index`.
/// Returns `None` when the tree is empty or the index is out of range.
pub fn merkle_proof(leaves: &[Hash], index: usize) -> Option<MerkleProof> {
    if leaves.is_empty() || index >= leaves.len() {
        return None;
    }
    let mut level: Vec<Hash> = leaves.iter().map(leaf_hash).collect();
    let mut idx = index;
    let mut siblings = Vec::new();
    while level.len() > 1 {
        let sibling_idx = if idx % 2 == 0 { idx + 1 } else { idx - 1 };
        // The odd leaf's sibling is itself (duplication rule).
        let sibling = if sibling_idx < level.len() {
            level[sibling_idx]
        } else {
            level[idx]
        };
        siblings.push((sibling, idx % 2 == 1));
        let mut next = Vec::with_capacity((level.len() + 1) / 2);
        for pair in level.chunks(2) {
            let left = pair[0];
            let right = if pair.len() == 2 { pair[1] } else { pair[0] };
            next.push(node_hash(&left, &right));
        }
        level = next;
        idx /= 2;
    }
    Some(MerkleProof {
        leaf_index: index,
        siblings,
    })
}

/// Verify an inclusion proof: recompute the root from `leaf` and the
/// proof and compare it with `root`. Returns `false` for any
/// mismatch — wrong leaf, wrong index side, tampered sibling, or a
/// proof for a different tree.
pub fn verify_merkle_proof(root: &Hash, leaf: &Hash, proof: &MerkleProof) -> bool {
    let mut current = leaf_hash(leaf);
    for (sibling, sibling_is_left) in &proof.siblings {
        current = if *sibling_is_left {
            node_hash(sibling, &current)
        } else {
            node_hash(&current, sibling)
        };
    }
    current == *root
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(b: u8) -> Hash {
        Hash([b; 32])
    }

    #[test]
    fn empty_tree_root_is_empty_hash() {
        assert_eq!(merkle_root(&[]), Hash::of(b""));
    }

    #[test]
    fn single_leaf_root_is_leaf_hash() {
        let leaf = h(0x42);
        assert_eq!(merkle_root(&[leaf]), leaf_hash(&leaf));
        // And it is NOT the raw leaf: the domain byte matters.
        assert_ne!(merkle_root(&[leaf]), leaf);
    }

    #[test]
    fn two_leaf_root_is_node_hash_of_leaf_hashes() {
        let a = h(0x01);
        let b = h(0x02);
        assert_eq!(
            merkle_root(&[a, b]),
            node_hash(&leaf_hash(&a), &leaf_hash(&b))
        );
    }

    #[test]
    fn root_depends_on_order_and_content() {
        let a = h(0x01);
        let b = h(0x02);
        let c = h(0x03);
        assert_ne!(merkle_root(&[a, b]), merkle_root(&[b, a]));
        assert_ne!(merkle_root(&[a, b]), merkle_root(&[a, c]));
        assert_ne!(merkle_root(&[a, b]), merkle_root(&[a]));
    }

    #[test]
    fn odd_leaf_is_duplicated() {
        // Three leaves: level 1 is [n(a,b), n(c,c)].
        let (a, b, c) = (h(0x01), h(0x02), h(0x03));
        let expected = node_hash(
            &node_hash(&leaf_hash(&a), &leaf_hash(&b)),
            &node_hash(&leaf_hash(&c), &leaf_hash(&c)),
        );
        assert_eq!(merkle_root(&[a, b, c]), expected);
        // Five leaves: the duplication happens at every level that
        // is odd, not just the leaf level.
        let leaves: Vec<Hash> = (1u8..=5).map(h).collect();
        let root5 = merkle_root(&leaves);
        assert_ne!(root5, merkle_root(&leaves[..4]));
        // Determinism: same input, same root.
        assert_eq!(merkle_root(&leaves), root5);
    }

    #[test]
    fn proof_roundtrip_for_every_leaf() {
        let leaves: Vec<Hash> = (1u8..=7).map(h).collect();
        let root = merkle_root(&leaves);
        for (i, leaf) in leaves.iter().enumerate() {
            let proof = merkle_proof(&leaves, i).unwrap();
            assert_eq!(proof.leaf_index, i);
            assert!(verify_merkle_proof(&root, leaf, &proof));
        }
        // Single-leaf tree: the proof is empty and still verifies.
        let root1 = merkle_root(&[leaves[0]]);
        let proof1 = merkle_proof(&[leaves[0]], 0).unwrap();
        assert!(proof1.siblings.is_empty());
        assert!(verify_merkle_proof(&root1, &leaves[0], &proof1));
    }

    #[test]
    fn proof_rejects_tampering() {
        let leaves: Vec<Hash> = (1u8..=5).map(h).collect();
        let root = merkle_root(&leaves);
        let proof = merkle_proof(&leaves, 2).unwrap();
        // Wrong leaf.
        assert!(!verify_merkle_proof(&root, &h(0xFF), &proof));
        // Tampered sibling.
        let mut bad = proof.clone();
        bad.siblings[0].0 = h(0xEE);
        assert!(!verify_merkle_proof(&root, &leaves[2], &bad));
        // Flipped side flag.
        let mut flipped = proof.clone();
        flipped.siblings[0].1 = !flipped.siblings[0].1;
        assert!(!verify_merkle_proof(&root, &leaves[2], &flipped));
        // Proof for a different tree.
        let other_root = merkle_root(&leaves[..4]);
        assert!(!verify_merkle_proof(&other_root, &leaves[2], &proof));
    }

    #[test]
    fn proof_rejects_bad_index() {
        let leaves: Vec<Hash> = (1u8..=3).map(h).collect();
        assert!(merkle_proof(&leaves, 3).is_none());
        assert!(merkle_proof(&[], 0).is_none());
    }

    #[test]
    fn proof_encode_decode_roundtrip() {
        let leaves: Vec<Hash> = (1u8..=5).map(h).collect();
        let proof = merkle_proof(&leaves, 2).unwrap();
        let decoded = MerkleProof::decode(&proof.encode()).unwrap();
        assert_eq!(decoded, proof);
        // The empty proof (single-leaf tree) roundtrips too.
        let single = merkle_proof(&leaves[..1], 0).unwrap();
        assert!(single.siblings.is_empty());
        assert_eq!(MerkleProof::decode(&single.encode()).unwrap(), single);
    }

    #[test]
    fn proof_decode_rejects_garbage() {
        // Trailing bytes.
        let leaves: Vec<Hash> = (1u8..=3).map(h).collect();
        let proof = merkle_proof(&leaves, 1).unwrap();
        let mut bytes = proof.encode();
        bytes.push(0x00);
        assert!(MerkleProof::decode(&bytes).is_err());
        // Bad side flag (2).
        let mut bad = proof.encode();
        let last = bad.len() - 1;
        bad[last] = 2;
        assert!(MerkleProof::decode(&bad).is_err());
        // Sibling count above the bound.
        let mut huge = Vec::new();
        huge.extend_from_slice(&0u64.to_be_bytes());
        huge.extend_from_slice(&(MAX_MERKLE_PROOF_SIBLINGS as u32 + 1).to_be_bytes());
        assert!(MerkleProof::decode(&huge).is_err());
    }
}
