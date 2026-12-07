//! Mining difficulty: adjustment over the observed solution rate,
//! plus a floor so trivial tasks cannot earn points at zero cost.
//!
//! Implements the Boss's decision (master plan §1.1, ADR-025/
//! ADR-026): difficulty scales with participation, measured by the
//! OBSERVED SOLUTION RATE — as Bitcoin keys difficulty to block
//! time. It is never keyed to raw node or agent counts: idle nodes
//! change nothing, because they solve nothing (Q-10; validated by
//! the economics simulator, `sicash-economics`).
//!
//! **What the sensor measures (revised in Phase 5, see ADR-025):**
//! the solution rate of PROTOCOL-GENERATED hash puzzles only —
//! the variable this difficulty actually controls. Demand-driven
//! VCR tasks (KnownAnswer, Benchmark, ...) earn points but do NOT
//! move the puzzle difficulty: their difficulty is embedded in
//! their own committed answers, not in this target, so counting
//! them would let exogenous demand peg the difficulty at the cap
//! and kill the puzzle baseline (demonstrated by the economics
//! simulator's large-network scenario: demand 100/epoch against a
//! target of 10 drove the target to the cap in the first design).
//! The state machine counts a solution only when a `HashPuzzle`
//! claim verifies (`State::apply_vcr_op`).
//!
//! Representation: the difficulty is a 32-byte big-endian target.
//! A hash-puzzle solution counts when `SHA-256(...) < target`.
//! A smaller target is harder. The adjustment runs at each epoch
//! boundary (`State::advance_epoch`): the target is multiplied by
//! `target_solutions / actual_solutions`, clamped to a factor of
//! 4 in either direction per epoch (Bitcoin-style damping), and
//! clamped into `[DIFFICULTY_CAP_TARGET, DIFFICULTY_FLOOR_TARGET]`.
//! When no solutions were observed in an epoch the target loosens
//! by the maximum factor — the network was idle, so problems were
//! too hard for the demand that existed.
//!
//! The floor (`DIFFICULTY_FLOOR_TARGET`, 8 leading zero bits,
//! ~256 hashes expected) is the loosest target the protocol ever
//! accepts for a `HashPuzzle` task: a task created with a larger
//! target is rejected at `TaskCreate`. Difficulty only ever
//! tightens from the floor as solutions arrive; it never loosens
//! past it. The cap (128 bits) bounds how hard problems can get
//! in a runaway feedback loop.
//!
//! All arithmetic is integer-only (u64/u128 limbs, std only).
//! The parameters below are B5 simulation values, not mainnet
//! values: they need Boss approval before any issuance (B5).

/// Minimum difficulty, in leading-zero bits: a hash-puzzle target
/// may never be looser than this. 8 bits means ~2^8 = 256 hashes
/// expected per solution — cheap, but not zero-cost.
pub const DIFFICULTY_FLOOR_BITS: u32 = 8;

/// Maximum difficulty, in leading-zero bits: the target never
/// tightens past this, so a runaway feedback loop cannot make
/// problems unsolvable.
pub const DIFFICULTY_CAP_BITS: u32 = 128;

/// Target number of verified solutions per epoch. The adjustment
/// compares the observed count against this.
pub const TARGET_SOLUTIONS_PER_EPOCH: u64 = 10;

/// Maximum adjustment factor per epoch, in either direction
/// (Bitcoin retargets by at most 4x per period; same damping here).
pub const MAX_ADJUST_FACTOR: u64 = 4;

/// The loosest target the protocol accepts: `2^(256 - 8)`.
/// A hash below this target has at least 8 leading zero bits.
pub fn floor_target() -> [u8; 32] {
    target_for_bits(DIFFICULTY_FLOOR_BITS)
}

/// The tightest target the protocol ever sets: `2^(256 - 128)`.
pub fn cap_target() -> [u8; 32] {
    target_for_bits(DIFFICULTY_CAP_BITS)
}

/// The target for a difficulty of `bits` leading zero bits:
/// `2^(256 - bits)`, as 32 big-endian bytes. `bits` must be
/// 1..=255; 0 would be the all-ones target (any hash wins) and is
/// rejected — the floor is the loosest legal difficulty.
pub fn target_for_bits(bits: u32) -> [u8; 32] {
    debug_assert!((1..=255).contains(&bits));
    let mut out = [0u8; 32];
    // 2^(256 - bits): the single set bit sits at bit index
    // (256 - bits) counting from the least significant bit.
    let bit = 256 - bits;
    out[31 - (bit / 8) as usize] = 1u8 << (bit % 8);
    out
}

/// Approximate difficulty of a target, in leading-zero bits: the
/// number of leading zero bits of `target - 1` (a hash below the
/// target has at least this many leading zero bits). Exact for
/// targets produced by `target_for_bits`.
pub fn difficulty_bits(target: &[u8; 32]) -> u32 {
    // target - 1, big-endian, with borrow.
    let mut v = *target;
    for i in (0..32).rev() {
        if v[i] > 0 {
            v[i] -= 1;
            break;
        }
        v[i] = 0xFF;
    }
    // Count leading zero bits of v.
    let mut bits = 0u32;
    for &b in &v {
        if b == 0 {
            bits += 8;
        } else {
            bits += b.leading_zeros();
            break;
        }
    }
    bits
}

/// True when `hash < target` (both big-endian): the hash-puzzle
/// winning condition for this target.
pub fn meets_difficulty(hash: &[u8; 32], target: &[u8; 32]) -> bool {
    hash.as_slice() < target.as_slice()
}

/// Adjust `target` from the observed solution count of the epoch
/// just ended: `new = target * target_solutions / actual`,
/// clamped to a factor of `MAX_ADJUST_FACTOR` per epoch and into
/// `[cap_target, floor_target]`.
///
/// - `actual == 0` (no solutions observed): loosen by the maximum
///   factor — the network was idle, so problems were too hard for
///   the demand that existed. The floor still binds.
/// - `actual > target_solutions`: tighten (more solutions than
///   wanted means problems were too easy).
/// - `actual < target_solutions`: loosen.
/// - `actual == target_solutions`: unchanged.
pub fn adjust_target(target: &[u8; 32], actual: u64, target_solutions: u64) -> [u8; 32] {
    debug_assert!(target_solutions > 0);
    let (num, den) = if actual == 0 {
        // No solutions at all: loosen by the maximum factor.
        (MAX_ADJUST_FACTOR, 1)
    } else if target_solutions > actual.saturating_mul(MAX_ADJUST_FACTOR) {
        // Would loosen by more than the cap: clamp to 4x.
        (MAX_ADJUST_FACTOR, 1)
    } else if actual > target_solutions.saturating_mul(MAX_ADJUST_FACTOR) {
        // Would tighten by more than the cap: clamp to 1/4.
        (1, MAX_ADJUST_FACTOR)
    } else {
        (target_solutions, actual)
    };
    let mut new = mul_div_u64(target, num, den);
    if new.as_slice() > floor_target().as_slice() {
        new = floor_target();
    }
    if new.as_slice() < cap_target().as_slice() {
        new = cap_target();
    }
    new
}

/// `target * num / den` on a 256-bit big-endian value, with
/// `num, den` small (<= a few tens). Implemented limb-wise with
/// u128 carries so no big-integer dependency is needed. The
/// result is truncated (floor division), like Bitcoin's retarget.
fn mul_div_u64(target: &[u8; 32], num: u64, den: u64) -> [u8; 32] {
    debug_assert!(den > 0);
    // Little-endian u64 limbs.
    let mut limbs = [0u64; 4];
    for i in 0..4 {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&target[24 - 8 * i..32 - 8 * i]);
        limbs[i] = u64::from_be_bytes(buf);
    }
    // Multiply by num.
    let mut carry: u128 = 0;
    for limb in limbs.iter_mut() {
        let v = (*limb as u128) * (num as u128) + carry;
        *limb = v as u64;
        carry = v >> 64;
    }
    // Divide by den.
    let mut rem: u128 = carry;
    for i in (0..4).rev() {
        let v = (rem << 64) | (limbs[i] as u128);
        limbs[i] = (v / (den as u128)) as u64;
        rem = v % (den as u128);
    }
    // Back to big-endian bytes. Any overflow past 256 bits is
    // dropped by the limb truncation above (carry after the
    // multiply is kept as the division remainder's high part, so
    // a multiply overflow is divided back down before truncation;
    // a result still above 2^256 is clamped by the caller).
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[24 - 8 * i..32 - 8 * i].copy_from_slice(&limbs[i].to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_and_cap_targets_have_expected_bits() {
        assert_eq!(difficulty_bits(&floor_target()), DIFFICULTY_FLOOR_BITS);
        assert_eq!(difficulty_bits(&cap_target()), DIFFICULTY_CAP_BITS);
        assert_eq!(target_for_bits(8), floor_target());
        assert_eq!(target_for_bits(128), cap_target());
        // 2^248: byte 0 is 0x01, the rest zero.
        assert_eq!(floor_target()[0], 0x01);
        assert!(floor_target()[1..].iter().all(|&b| b == 0));
    }

    #[test]
    fn meets_difficulty_is_a_strict_comparison() {
        let t = floor_target(); // [0x01, 0x00, ...]
        let mut below = t;
        below[0] = 0x00;
        assert!(meets_difficulty(&below, &t));
        assert!(!meets_difficulty(&t, &t));
        let mut above = t;
        above[0] = 0x02;
        assert!(!meets_difficulty(&above, &t));
    }

    #[test]
    fn adjust_is_a_noop_at_target_rate() {
        let t = floor_target();
        assert_eq!(
            adjust_target(&t, TARGET_SOLUTIONS_PER_EPOCH, TARGET_SOLUTIONS_PER_EPOCH),
            t
        );
    }

    #[test]
    fn adjust_tightens_when_solutions_are_fast() {
        // Twice the target rate: target halves (one more bit).
        let t = floor_target();
        let new = adjust_target(&t, 20, 10);
        assert_eq!(difficulty_bits(&new), 9);
        // The new target is exactly half the old one.
        assert_eq!(new[0], 0x00);
        assert_eq!(new[1], 0x80);
    }

    #[test]
    fn adjust_loosens_when_solutions_are_slow() {
        // Half the target rate: target doubles (one less bit).
        let start = target_for_bits(16);
        let new = adjust_target(&start, 5, 10);
        assert_eq!(difficulty_bits(&new), 15);
    }

    #[test]
    fn adjust_clamps_to_fourfold_per_epoch() {
        let t = floor_target();
        // 100x the target rate would tighten 100x; the clamp
        // allows at most 4x (two more bits).
        let new = adjust_target(&t, 1_000, 10);
        assert_eq!(difficulty_bits(&new), 10);
        // 1/100th the rate would loosen 100x; the clamp allows
        // at most 4x — but the floor binds first (already loosest).
        let new = adjust_target(&t, 1, 1_000);
        assert_eq!(new, t, "the floor binds: cannot loosen past it");
    }

    #[test]
    fn adjust_never_passes_floor_or_cap() {
        // Zero solutions from the tightest target: loosens 4x.
        let tight = cap_target();
        let new = adjust_target(&tight, 0, 10);
        assert_eq!(difficulty_bits(&new), 126);
        // Absurd solution counts tighten by at most 4x per epoch
        // — the per-epoch clamp binds, not the cap, in one step.
        let new = adjust_target(&floor_target(), u64::MAX, 10);
        assert_eq!(difficulty_bits(&new), 10);
        // The cap binds when the target is already near it: one
        // 4x tightening step from 127 bits would pass 128 bits.
        let near_cap = target_for_bits(127);
        let new = adjust_target(&near_cap, u64::MAX, 10);
        assert_eq!(new, cap_target());
    }

    #[test]
    fn adjust_zero_solutions_loosens_by_max_factor() {
        let start = target_for_bits(16);
        let new = adjust_target(&start, 0, 10);
        assert_eq!(difficulty_bits(&new), 14);
    }

    #[test]
    fn mul_div_is_exact_on_powers_of_two() {
        // 2^248 * 10 / 20 == 2^247.
        let t = floor_target();
        assert_eq!(mul_div_u64(&t, 10, 20), target_for_bits(9));
        // 2^248 * 1 / 4 == 2^246.
        assert_eq!(mul_div_u64(&t, 1, 4), target_for_bits(10));
    }
}
