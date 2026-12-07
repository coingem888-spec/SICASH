//! Per-validator consensus-participation accounting (Q-09, Phase D).
//!
//! The Q-09 definition counts only what is verifiable from finalized
//! chain data, and this module is the mechanical half of it: a pure
//! tally over finalized blocks. It introduces no new tracking, no new
//! wire format, and no reward rule — it reads what the engine and
//! the chain log already hold.
//!
//! What is counted, per validator address:
//! - `blocks_proposed`: finalized blocks whose header names the
//!   validator as proposer (`BlockHeader::proposer`).
//! - `precommits_signed`: finalized blocks whose finality proof
//!   contains the validator's precommit for that block.
//!
//! What is deliberately NOT counted here:
//! - Prevotes. A prevote is not in the finality proof
//!   (`FinalizedBlock` carries precommits only), and the engine's
//!   local vote tables are cleared at `advance_height`, so prevote
//!   participation is not attributable after the fact. Counting it
//!   would need live, self-reported observation — see the Q-09 ADR.
//! - Relay and storage. Neither is attributable from chain data
//!   (see the Q-09 ADR); this module does not pretend otherwise.
//!
//! The tally is defensive, not trusting: a precommit counts only
//! when it is a precommit for this block's height and hash, and a
//! voter counts at most once per height even if the proof lists
//! the vote twice. The tally does NOT verify signatures — a
//! `FinalizedBlock` is only adopted after `verify_finality_proof`,
//! so by the time it reaches this tally its precommits are already
//! verified; re-verifying here would double the cost for no gain.
//! Callers must only feed it finalized blocks (adopted or locally
//! finalized), never unfinalized proposals.

use std::collections::{BTreeMap, BTreeSet};

use sicash_core::{Address, Hash};

use crate::{engine::FinalizedBlock, VoteType};

/// Consensus participation of one validator over a window of
/// finalized blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Participation {
    /// Finalized blocks this validator proposed (header proposer).
    pub blocks_proposed: u64,
    /// Finalized blocks whose finality proof holds this
    /// validator's precommit for the block.
    pub precommits_signed: u64,
}

impl Participation {
    /// Precommit rate in per-mille (0..=1000) over the heights the
    /// validator was in the set: `signed * 1000 / heights_in_set`.
    /// Returns `None` when `heights_in_set` is 0 (the validator
    /// was never in the set over the window — no rate exists).
    /// Caps at 1000: a tally can never exceed the heights counted.
    pub fn precommit_rate_per_mille(signed: u64, heights_in_set: u64) -> Option<u64> {
        if heights_in_set == 0 {
            return None;
        }
        Some((signed.saturating_mul(1000) / heights_in_set).min(1000))
    }
}

/// Tally consensus participation over finalized blocks.
///
/// Returns the per-address counts plus the number of finalized
/// heights tallied. A validator absent from the map participated
/// in none of the tallied heights (no proposal, no precommit).
/// `heights` is the denominator a caller needs alongside
/// `heights_in_set` per validator (from `validator_set_for_height`)
/// to turn `precommits_signed` into a rate.
pub fn tally_participation(
    finalized: &[FinalizedBlock],
) -> (BTreeMap<Address, Participation>, u64) {
    let mut map: BTreeMap<Address, Participation> = BTreeMap::new();
    let mut heights: u64 = 0;
    for fb in finalized {
        heights += 1;
        let block_hash: Hash = fb.block.hash();
        let height = fb.block.header.height;
        map.entry(fb.block.header.proposer)
            .or_default()
            .blocks_proposed += 1;
        let mut counted: BTreeSet<Address> = BTreeSet::new();
        for sv in &fb.precommits {
            let v = &sv.vote;
            if v.vote_type != VoteType::Precommit {
                continue;
            }
            if v.height != height || v.block_hash != Some(block_hash) {
                continue;
            }
            if !counted.insert(v.voter) {
                continue;
            }
            map.entry(v.voter).or_default().precommits_signed += 1;
        }
    }
    (map, heights)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{Block, BlockHeader};

    fn addr(b: u8) -> Address {
        Address([b; 32])
    }

    fn block(height: u64, proposer: Address) -> Block {
        Block {
            header: BlockHeader {
                protocol_version: sicash_core::PROTOCOL_VERSION,
                chain_id: 0,
                height,
                prev_hash: Hash([0; 32]),
                tx_root: Block::compute_tx_root(&[]),
                state_root: Hash([0; 32]),
                timestamp: 0,
                proposer,
                proposer_pubkey: [0; 32],
                nonce: 0,
                target: [0xFF; 32],
            },
            transactions: vec![],
        }
    }

    fn vote(
        voter: Address,
        height: u64,
        vote_type: VoteType,
        block_hash: Option<Hash>,
    ) -> crate::SignedVote {
        crate::SignedVote {
            vote: crate::Vote {
                voter,
                height,
                round: 0,
                vote_type,
                block_hash,
            },
            signature: [0; 64],
            public_key: [0; 32],
        }
    }

    #[test]
    fn tally_counts_proposals_and_precommits() {
        let b0 = block(0, addr(1));
        let h0 = b0.hash();
        let b1 = block(1, addr(2));
        let h1 = b1.hash();
        let finalized = vec![
            FinalizedBlock {
                block: b0,
                precommits: vec![
                    vote(addr(1), 0, VoteType::Precommit, Some(h0)),
                    vote(addr(2), 0, VoteType::Precommit, Some(h0)),
                ],
                evidence: vec![],
            },
            FinalizedBlock {
                block: b1,
                precommits: vec![
                    vote(addr(2), 1, VoteType::Precommit, Some(h1)),
                    vote(addr(3), 1, VoteType::Precommit, Some(h1)),
                ],
                evidence: vec![],
            },
        ];
        let (map, heights) = tally_participation(&finalized);
        assert_eq!(heights, 2);
        assert_eq!(
            map[&addr(1)],
            Participation {
                blocks_proposed: 1,
                precommits_signed: 1,
            }
        );
        assert_eq!(
            map[&addr(2)],
            Participation {
                blocks_proposed: 1,
                precommits_signed: 2,
            }
        );
        assert_eq!(
            map[&addr(3)],
            Participation {
                blocks_proposed: 0,
                precommits_signed: 1,
            }
        );
        assert!(!map.contains_key(&addr(9)));
    }

    #[test]
    fn tally_ignores_non_matching_and_duplicate_precommits() {
        let b0 = block(5, addr(1));
        let h0 = b0.hash();
        let finalized = vec![FinalizedBlock {
            block: b0,
            precommits: vec![
                vote(addr(2), 5, VoteType::Precommit, Some(h0)),
                // Duplicate voter: counted once.
                vote(addr(2), 5, VoteType::Precommit, Some(h0)),
                // Nil precommit: no block hash, not for this block.
                vote(addr(3), 5, VoteType::Precommit, None),
                // Prevote in the list: wrong type.
                vote(addr(4), 5, VoteType::Prevote, Some(h0)),
                // Wrong height.
                vote(addr(5), 6, VoteType::Precommit, Some(h0)),
                // Wrong hash.
                vote(addr(6), 5, VoteType::Precommit, Some(Hash([7; 32]))),
            ],
            evidence: vec![],
        }];
        let (map, heights) = tally_participation(&finalized);
        assert_eq!(heights, 1);
        assert_eq!(map[&addr(2)].precommits_signed, 1);
        for a in [3u8, 4, 5, 6] {
            assert!(
                !map.contains_key(&addr(a)),
                "validator {a} must not be counted"
            );
        }
        // The proposer still counts even with no valid precommits.
        assert_eq!(map[&addr(1)].blocks_proposed, 1);
    }

    #[test]
    fn precommit_rate_per_mille_values() {
        assert_eq!(Participation::precommit_rate_per_mille(0, 0), None);
        assert_eq!(Participation::precommit_rate_per_mille(5, 0), None);
        assert_eq!(Participation::precommit_rate_per_mille(7, 10), Some(700));
        assert_eq!(Participation::precommit_rate_per_mille(10, 10), Some(1000));
        // Cannot exceed 1000 even if the tally is inconsistent.
        assert_eq!(Participation::precommit_rate_per_mille(12, 10), Some(1000));
    }

    #[test]
    fn tally_empty_window() {
        let (map, heights) = tally_participation(&[]);
        assert!(map.is_empty());
        assert_eq!(heights, 0);
    }
}
