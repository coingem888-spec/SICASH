//! Block timestamp rules (Q-12, ADR-010).
//!
//! Two layers, kept strictly separate (see the Q-12 draft folded
//! into ADR-010):
//!
//! **Layer 1 — consensus rule (deterministic).** A proposed block's
//! timestamp must be strictly greater than the median-time-past
//! (MTP) of the previous 11 finalized block headers (Bitcoin-style;
//! fewer than 11 ancestors means the median of however many exist;
//! the genesis block is exempt). Pure chain data: deterministic and
//! reproducible by any node from headers alone, with no clock
//! involved. It bounds backdating — a proposer cannot stamp a block
//! in the past beyond the median of recent history — while
//! tolerating one honest proposer with a slightly slow clock, which
//! a "timestamp > parent timestamp" rule would not.
//!
//! **Layer 2 — local future-drift policy (NOT a consensus
//! rule).** A node refuses a *live proposal* whose timestamp is
//! more than [`MAX_FUTURE_DRIFT_SECS`] ahead of its own local
//! clock: the engine rejects it at proposal admission (C9), so
//! it is never accepted, prevoted, or recorded as a tie-break
//! candidate, and the prevote decision applies the same bound
//! to a retained fallback block. This is admission policy, not
//! block validity: a block with a far-future timestamp can
//! still finalize if two-thirds prevote it (e.g. their clocks
//! agree it is not far-future), and a node that receives the
//! finalized block still validates and adopts it — finality
//! does not depend on any one node's clock.
//!
//! The timestamp is used for nothing else in Phase 2: not for
//! epoch advancement, unbonding, slashing windows, or proposer
//! selection. All of those stay height/epoch-based.

/// How many ancestor headers the median-time-past window covers.
pub const MTP_WINDOW: usize = 11;

/// Local prevote policy: refuse to prevote a proposal stamped more
/// than this many seconds ahead of the node's local clock.
pub const MAX_FUTURE_DRIFT_SECS: u64 = 120;

/// Timestamp validation failures (Layer 1, consensus rule).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimestampError {
    /// The candidate timestamp is not strictly greater than the
    /// median-time-past of its ancestors.
    TooOld {
        median_time_past: u64,
        candidate: u64,
    },
}

impl std::fmt::Display for TimestampError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TimestampError::TooOld {
                median_time_past,
                candidate,
            } => write!(
                f,
                "block timestamp {candidate} is not after the median-time-past {median_time_past}"
            ),
        }
    }
}

impl std::error::Error for TimestampError {}

/// Median-time-past: the lower median of `timestamps` (the element
/// at index `(n - 1) / 2` of the sorted list). `None` when the list
/// is empty (no ancestors — the genesis block).
///
/// The lower median is used instead of the average of the two
/// middle elements so the result is always one of the input
/// timestamps and the rule stays integer-only and deterministic.
pub fn median_time_past(timestamps: &[u64]) -> Option<u64> {
    if timestamps.is_empty() {
        return None;
    }
    let mut sorted = timestamps.to_vec();
    sorted.sort_unstable();
    Some(sorted[(sorted.len() - 1) / 2])
}

/// Layer 1 check: a candidate block timestamp must be strictly
/// greater than the median-time-past of its ancestors
/// (`ancestor_timestamps`: the timestamps of the previous
/// [`MTP_WINDOW`] finalized blocks, oldest first — only the last
/// 11 are used). An empty ancestor list (genesis) is exempt.
///
/// Property: under this rule the MTP sequence of a chain is
/// non-decreasing (see the test `mtp_never_decreases_on_a_chain`),
/// so chain time cannot drift backwards.
pub fn validate_timestamp(
    candidate: u64,
    ancestor_timestamps: &[u64],
) -> Result<(), TimestampError> {
    let window = if ancestor_timestamps.len() > MTP_WINDOW {
        &ancestor_timestamps[ancestor_timestamps.len() - MTP_WINDOW..]
    } else {
        ancestor_timestamps
    };
    match median_time_past(window) {
        None => Ok(()), // Genesis: no ancestors, exempt.
        Some(mtp) => {
            if candidate > mtp {
                Ok(())
            } else {
                Err(TimestampError::TooOld {
                    median_time_past: mtp,
                    candidate,
                })
            }
        }
    }
}

/// Layer 2 policy: true when `candidate` is more than
/// [`MAX_FUTURE_DRIFT_SECS`] ahead of the node's local clock
/// `now`. The engine refuses such a block at live proposal
/// admission and never prevotes it (C9); a *finalized*
/// far-future block still validates on the adopt/sync path.
pub fn is_too_far_in_future(candidate: u64, now: u64) -> bool {
    candidate > now.saturating_add(MAX_FUTURE_DRIFT_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mtp_lower_median() {
        assert_eq!(median_time_past(&[]), None);
        assert_eq!(median_time_past(&[100]), Some(100));
        assert_eq!(median_time_past(&[100, 200]), Some(100));
        assert_eq!(median_time_past(&[200, 100]), Some(100));
        assert_eq!(median_time_past(&[10, 20, 30]), Some(20));
        // 11 elements: the 6th smallest.
        let mut ts: Vec<u64> = (0..11).map(|i| 1000 + i * 10).collect();
        ts.reverse();
        assert_eq!(median_time_past(&ts), Some(1050));
    }

    #[test]
    fn timestamp_must_exceed_mtp() {
        // 11 ancestors stamped 1000..1100 step 10: MTP is 1050.
        let ancestors: Vec<u64> = (0..11).map(|i| 1000 + i * 10).collect();
        assert_eq!(
            validate_timestamp(1050, &ancestors),
            Err(TimestampError::TooOld {
                median_time_past: 1050,
                candidate: 1050
            })
        );
        assert_eq!(
            validate_timestamp(1049, &ancestors),
            Err(TimestampError::TooOld {
                median_time_past: 1050,
                candidate: 1049
            })
        );
        // The boundary: MTP + 1 is accepted.
        assert!(validate_timestamp(1051, &ancestors).is_ok());
    }

    #[test]
    fn timestamp_genesis_exempt_and_short_windows() {
        // No ancestors: any timestamp is accepted.
        assert!(validate_timestamp(0, &[]).is_ok());
        assert!(validate_timestamp(1_800_000_000, &[]).is_ok());
        // One ancestor: the candidate must exceed it.
        assert!(validate_timestamp(1001, &[1000]).is_ok());
        assert!(validate_timestamp(1000, &[1000]).is_err());
        // Only the last 11 ancestors are used: an ancient ancestor
        // outside the window cannot drag the median down.
        let mut ancestors: Vec<u64> = vec![1; 5];
        ancestors.extend((0..11).map(|i| 2000 + i * 10));
        // Window is the last 11 (2000..2100): MTP 2050.
        assert!(validate_timestamp(2051, &ancestors).is_ok());
        assert!(validate_timestamp(2050, &ancestors).is_err());
    }

    #[test]
    fn future_drift_policy_boundary() {
        let now = 1_800_000_000;
        assert!(!is_too_far_in_future(now + 120, now));
        assert!(is_too_far_in_future(now + 121, now));
        assert!(!is_too_far_in_future(now, now));
        assert!(!is_too_far_in_future(now - 1000, now));
    }

    #[test]
    fn mtp_never_decreases_on_a_chain() {
        // A 100-block simulated chain with varied timestamps that
        // all satisfy the MTP rule: the MTP sequence must be
        // non-decreasing, so chain time cannot drift backwards.
        // Timestamps come from a seeded deterministic generator
        // (SplitMix64), not from any clock.
        let mut rng_state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_rand = move || {
            rng_state = rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = rng_state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut chain: Vec<u64> = Vec::new();
        let mut prev_mtp: Option<u64> = None;
        for _ in 0..100 {
            // Proposer stamps somewhere between MTP+1 and MTP+30.
            let base = prev_mtp.unwrap_or(1_800_000_000);
            let candidate = base + 1 + (next_rand() % 30);
            validate_timestamp(candidate, &chain).expect("candidate must satisfy MTP");
            chain.push(candidate);
            let mtp = median_time_past(&chain[chain.len().saturating_sub(MTP_WINDOW)..]);
            if let Some(prev) = prev_mtp {
                assert!(
                    mtp.unwrap() >= prev,
                    "MTP decreased: {prev} -> {}",
                    mtp.unwrap()
                );
            }
            prev_mtp = mtp;
        }
        assert_eq!(chain.len(), 100);
    }
}
